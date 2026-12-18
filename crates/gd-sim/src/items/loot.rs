//! Loot generation (Game.dll):
//! - `LootLoader::Load(table, location, 6, difficulty)`: up to six
//!   `loot<Slot>Item<n>` (string array indexed by difficulty) weighted by
//!   `chanceToEquip<Slot>Item<n>`; `LootLoader::GetLootName` draws
//!   `r % (total + 1)` and takes the first entry with `r <= cumulative`.
//! - `LootMasterTable::GetLootName` (`lootName/lootWeight` 1..100,
//!   cumulative, `r % total`, first `r < cum`, recursion depth 5), each entry a
//!   `LevelTable` (`levels`/`records`, last `level >= levels[i]`, `LevelTable::GetRecord`).
//! - `LootItemTable_DynWeight` (`Load` / `GetLootName` / `ComputeWeights`): entries
//!   until the first gap, item level from each record's `itemLevel`, valid range
//!   from `min/maxItemLevelEquation` (`(int)(max(x,1)+0.5)`), fallback to the
//!   single highest level below the minimum, `forceHighestLevel`,
//!   `disableLevelLimits`, bell-curve weights around `targetLevelEquation`
//!   (`w = w * (int)bellSlope[|lvl-target|] / 100`, unchanged past the end of
//!   the array; no bell array → total stays 0 → no drop), `r % total`.
//! - `LootItemTableRandomizer_Dyn` (`LoadFromDatabase` / `GetLootName`): affix tables
//!   `prefix|suffix|rarePrefix|rareSuffixTableName<n>` (1..18, stop at first
//!   missing) filtered by `TableLevelMin/Max` around the target level, the ten
//!   `bothPrefixSuffix`.. weights (+% weight modifiers), one draw selects the
//!   combination, then per affix `r % total` over tables and
//!   `LootRandomizerTable_Dynamic` (`randomizerName/Weight/LevelMin/LevelMax`
//!   1..150, [`DYNAMIC_RANDOMIZER_ENTRIES`], `r % (total + 1)`, `r <= cum`).
//! - A plain `LootRandomizerTable` (no level limits: a relic's completion
//!   bonus, `LootItemTableRandomizer`, the Tinker) reads only entries 1..70
//!   ([`RANDOMIZER_ENTRIES`]); stock affix tables list up to 100.
//! - Monster drops: `Character::LoadLoot` /
//!   `Character::CreateItemFromLootTable` and
//!   `ControllerMonster::GetDropMiscItems`: per slot
//!   `(float)(int)r * 4.6519563e-8 + 0.1 <= chanceToEquip<Slot>`, then the slot's
//!   LootLoader; the item seed is the next draw after the name.
//!   The worn slots follow `Character::LoadLoot`'s order; a two-handed left-hand weapon
//!   (`Weapon::IsTwoHanded`, `Weapon::IsTwoHandedMeleeWeapon`) leaves the right hand unrolled.
//!
//! PORT: a table's, randomizer's, monster's or container's fields (a dynamic table's entries' `itemLevel` included)
//! are read once into [`Baked`] ([`BAKED`]): a roll reads arrays and interned names, not field keys.
use super::resolve::{Classification, ResolvedItem};
use crate::prelude::*;
use anvil_platform::collections::ArrayVec;
use gd_formats::arz::{RawValue, Record, Side};
use gd_formats::save::item::Item;
use gd_formats::sym::Sym;
use gd_formats::vfs::Database;
use gd_rules::Rng;
use gd_rules::expr::Expr;

/// Entries `LootRandomizerTable::Load` reads (`randomizerName/Weight1..70`; a weight > 0
/// with a non-empty name joins). Behind `LootRandomizerTable::ManualLoad` (relic bonus,
/// `LootItemTableRandomizer`, the Tinker): entries 71 and up never roll there.
pub(crate) const RANDOMIZER_ENTRIES: usize = 70;

/// Entries `LootRandomizerTable_Dynamic::Load` reads (`randomizerName/Weight/LevelMin/LevelMax`
/// 1..150), behind the affix picks of `LootItemTableRandomizer_Dyn` and
/// `GameEngine::GetAscendedItemName`.
pub(crate) const DYNAMIC_RANDOMIZER_ENTRIES: usize = 150;

#[derive(Clone, Copy, PartialEq)]
pub struct LootParams {
    pub parent_level: u32,
    pub player_level: u32,
    /// 0 Normal, 1 Elite, 2 Ultimate (`gameDifficulty`, string array index).
    pub difficulty: u32,
    /// `RandomizerWeightModifiers`: +% on none, both, prefixOnly, suffixOnly,
    /// broken, rareBoth, rarePrefixOnly, rareSuffixOnly, rarePrefixNormalSuffix,
    /// normalPrefixRareSuffix.
    pub weight_mods: [i32; 10],
    /// The Ascendant `doubleRareWeightModifier`.
    pub double_rare: f32,
    /// The Ascendant `equippedItemDropModifier`.
    pub equipped_drop: f32,
    /// Ultimate Veteran: containers take `lootTable[3]`.
    pub ultimate_veteran: bool,
    /// `LootBase::SetNoBrokenItems`: the randomizers' `brokenOnly` weight is set to 0
    /// after the modifiers; `LootMasterTable::GetLootName` passes it to the child table.
    pub no_broken: bool,
}

impl LootParams {
    pub fn new(parent_level: u32, player_level: u32, difficulty: u32) -> Self {
        Self {
            parent_level,
            player_level,
            difficulty,
            weight_mods: [0; 10],
            double_rare: 0.0,
            equipped_drop: 0.0,
            ultimate_veteran: false,
            no_broken: false,
        }
    }

    pub fn at_level(level: u32) -> Self {
        Self::new(level, level, 0)
    }

    pub fn with_session(self, mode: gd_rules::mode::Mode, a: &crate::ascendant::Ascendant) -> Self {
        Self {
            double_rare: a.double_rare,
            equipped_drop: a.equipped_drop,
            ultimate_veteran: mode.ultimate_veteran(),
            ..self
        }
    }
}

/// The names are the tables' own text (`'static`); only a plain item rolled by a caller's non-static
/// name owns its text.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct LootRoll {
    pub base: anvil_platform::borrow::Cow<'static, str>,
    pub prefix: &'static str,
    pub suffix: &'static str,
    pub seed: u32,
}

impl LootRoll {
    pub fn to_item(&self) -> Item {
        Item {
            base_name: self.base.as_ref().into(),
            prefix_name: self.prefix.into(),
            suffix_name: self.suffix.into(),
            seed: self.seed,
            stack_count: 1,
            ..Default::default()
        }
    }
}

/// The names one roll picks.
#[derive(Default)]
struct Names {
    base: &'static str,
    prefix: &'static str,
    suffix: &'static str,
}

/// A record named by a table: its text as written (what a roll returns) and its interned id (its lookup).
#[derive(Clone, Copy)]
struct Name {
    text: &'static str,
    sym: Sym,
}

impl Name {
    fn new(text: &'static str) -> Self {
        Self {
            text,
            sym: Sym::new(text),
        }
    }
}

/// A loot record's fields read once ([`BAKED`]), the variant its role needs.
enum Baked {
    /// `LootMasterTable`: `lootName/lootWeight` 1..100 with weight > 0 and a name, with the running weight sums.
    Master(Vec<(Name, u32)>),
    /// `LevelTable`: `levels` truncated, `records`.
    Level(Vec<i32>, Vec<Name>),
    Dyn(Box<DynBake>),
    /// `LootRandomizerTable_Dynamic`: the entries with weight > 0 and a name.
    Randomizer(Vec<RzEntry>),
    Monster(Box<MonsterBake>),
    Fixed(Box<FixedBake>),
    /// `LootItemTable_FixedWeight`.
    FixedWeight(Box<FixedWeightBake>),
    /// Any other record (a plain item): its own name is the roll.
    Plain,
}

static BAKED: Side<Baked> = Side::new();

/// Loot records are database records, which have a slot.
fn baked(rec: &Record, make: impl FnOnce() -> Baked) -> &Baked {
    BAKED.get(rec, make).unwrap()
}

struct RzEntry {
    name: &'static str,
    weight: u32,
    lo: i32,
    hi: i32,
}

/// An affix table a `LootItemTable_DynWeight` lists with its level limits.
struct AffixTable {
    name: Name,
    weight: u32,
    lo: i32,
    hi: i32,
}

struct DynBake {
    /// `lootName/lootWeight` 1..100, until the first gap.
    entries: Vec<(Name, u32)>,
    /// Each entry's `itemLevel` (0 for a missing record).
    levels: Vec<u32>,
    /// `min/maxItemLevelEquation`, `targetLevelEquation`: the variables are [`level_vars`].
    min_eq: Option<Expr>,
    max_eq: Option<Expr>,
    target_eq: Option<Expr>,
    disable_limits: bool,
    force_highest: bool,
    bell: Vec<f32>,
    rz: RandomizerBake,
}

/// `LootItemTableRandomizer_Dyn::LoadFromDatabase`'s lists, before the level filter.
struct RandomizerBake {
    /// `prefix`, `suffix`, `rarePrefix`, `rareSuffix` ([`PREFIX`]..[`RARE_SUFFIX`]).
    lists: [Vec<AffixTable>; 4],
    broken: Option<Name>,
    /// The weights in stored order: both, none, prefixOnly, suffixOnly, broken, rareBoth,
    /// rarePrefixOnly, rareSuffixOnly, rarePrefixNormalSuffix, normalPrefixRareSuffix.
    w: [u32; 10],
}

const PREFIX: usize = 0;
const SUFFIX: usize = 1;
const RARE_PREFIX: usize = 2;
const RARE_SUFFIX: usize = 3;

/// The variables of a level equation, as slots of [`level_vars`].
fn level_slot(n: &str) -> Option<u8> {
    Some(match n {
        "minPlayerLevel" => 0,
        "maxPlayerLevel" => 1,
        "numberOfPlayers" => 2,
        "gameDifficulty" => 3,
        "parentLevel" => 4,
        "averagePlayerLevel" => 5,
        _ => return None,
    })
}

fn level_vars(p: &LootParams) -> [f32; 6] {
    [
        1.0,
        1.0,
        1.0,
        p.difficulty as f32,
        p.parent_level as f32,
        p.player_level as f32,
    ]
}

/// The formatted key in the reused `buf`.
pub(super) fn key(buf: &mut String, pieces: impl FnOnce(&mut String)) -> &str {
    buf.clear();
    pieces(buf);
    buf
}

fn level_eq(rec: &Record, key: &str) -> Option<Expr> {
    Expr::parse_with(rec.str(key)?, &level_slot).ok()
}

fn round_level(x: f32) -> u32 {
    (x.max(1.0) + 0.5) as i32 as u32
}

fn bake_randomizer(rec: &Record) -> RandomizerBake {
    let mut buf = String::with_capacity(32);
    let mut list = |kind: &str| -> Vec<AffixTable> {
        let mut v = Vec::new();
        for i in 1..=18 {
            let w = rec
                .i32(key(&mut buf, |b| fmt!(b, kind, "TableWeight", i)))
                .unwrap_or(0);
            if w <= 0 {
                break;
            }
            let name = rec
                .str(key(&mut buf, |b| fmt!(b, kind, "TableName", i)))
                .unwrap_or("");
            if name.is_empty() {
                break;
            }
            v.push(AffixTable {
                name: Name::new(name),
                weight: w as u32,
                lo: rec
                    .i32(key(&mut buf, |b| fmt!(b, kind, "TableLevelMin", i)))
                    .unwrap_or(0),
                hi: rec
                    .i32(key(&mut buf, |b| fmt!(b, kind, "TableLevelMax", i)))
                    .unwrap_or(0),
            });
        }
        v
    };
    let lists = [
        list("prefix"),
        list("suffix"),
        list("rarePrefix"),
        list("rareSuffix"),
    ];
    let w = [
        "bothPrefixSuffix",
        "noPrefixNoSuffix",
        "prefixOnly",
        "suffixOnly",
        "brokenOnly",
        "rareBothPrefixSuffix",
        "rarePrefixOnly",
        "rareSuffixOnly",
        "rarePrefixNormalSuffix",
        "normalPrefixRareSuffix",
    ]
    .map(|k| rec.i32(k).unwrap_or(0).max(0) as u32);
    RandomizerBake {
        lists,
        broken: Some(rec.str("brokenTableName1").unwrap_or(""))
            .filter(|s| !s.is_empty())
            .map(Name::new),
        w,
    }
}

fn bake_table(db: &Database, rec: &Record) -> Baked {
    let mut buf = String::with_capacity(32);
    match rec.class {
        "LootItemTable_FixedWeight" => Baked::FixedWeight(Box::new(bake_fixed_weight(db, rec))),
        "LootMasterTable" => {
            let mut sum = 0u32;
            let mut v = Vec::new();
            for i in 1..=100 {
                let w = rec
                    .i32(key(&mut buf, |b| fmt!(b, "lootWeight", i)))
                    .unwrap_or(0);
                let n = rec
                    .str(key(&mut buf, |b| fmt!(b, "lootName", i)))
                    .unwrap_or("");
                if w > 0 && !n.is_empty() {
                    sum = sum.wrapping_add(w as u32);
                    v.push((Name::new(n), sum));
                }
            }
            Baked::Master(v)
        }
        "LevelTable" => Baked::Level(
            rec.f32s_iter("levels").map(|l| l as i32).collect(),
            rec.strs_iter("records").map(Name::new).collect(),
        ),
        "LootItemTable_DynWeight" => {
            let mut entries = Vec::new();
            for i in 1..=100 {
                let name = rec
                    .str(key(&mut buf, |b| fmt!(b, "lootName", i)))
                    .unwrap_or("");
                let w = rec
                    .i32(key(&mut buf, |b| fmt!(b, "lootWeight", i)))
                    .unwrap_or(0);
                if name.is_empty() || w == 0 {
                    break;
                }
                entries.push((Name::new(name), w as u32));
            }
            let levels = entries
                .iter()
                .map(|(n, _): &(Name, u32)| {
                    db.get_sym(n.sym)
                        .map_or(0, |r| r.i32("itemLevel").unwrap_or(0)) as u32
                })
                .collect();
            Baked::Dyn(Box::new(DynBake {
                entries,
                levels,
                min_eq: level_eq(rec, "minItemLevelEquation"),
                max_eq: level_eq(rec, "maxItemLevelEquation"),
                target_eq: level_eq(rec, "targetLevelEquation"),
                disable_limits: rec.bool("disableLevelLimits"),
                force_highest: rec.bool("forceHighestLevel"),
                bell: rec.f32s("bellSlope"),
                rz: bake_randomizer(rec),
            }))
        }
        _ => Baked::Plain,
    }
}

/// A `LootRandomizerTable` a fixed-weight record's randomizer can pick: its entries with a weight above 0 and a name.
struct FxTable {
    entries: Vec<(&'static str, u32)>,
    total: u32,
}

/// One of the `prefix` / `suffix` / `broken` randomizer lists of a fixed-weight record.
struct FxKind {
    /// (index into `tables`, running weight sum) of the `{kind}RandomizerName{i}` with a weight above 0.
    cums: Vec<(u32, u32)>,
    tables: Vec<FxTable>,
    chance: f32,
}

/// `LootItemTable_FixedWeight`'s fields ([`fixed_weight`]).
struct FixedWeightBake {
    /// `lootName/lootWeight` 1..30 with weight > 0 and a name, with the running sums.
    names: Vec<(&'static str, u32)>,
    /// bothPrefixSuffix, noPrefixNoSuffix, prefixOnly, suffixOnly, brokenOnly.
    w: [u32; 5],
    /// prefix, suffix, broken.
    kinds: [FxKind; 3],
}

fn bake_fixed_weight(db: &Database, rec: &Record) -> FixedWeightBake {
    let mut buf = String::with_capacity(48);
    let mut sum = 0u32;
    let mut names = Vec::new();
    for i in 1..=30 {
        let w = rec
            .i32(key(&mut buf, |b| fmt!(b, "lootWeight", i)))
            .unwrap_or(0);
        let n = rec
            .str(key(&mut buf, |b| fmt!(b, "lootName", i)))
            .unwrap_or("");
        if w > 0 && !n.is_empty() {
            sum = sum.wrapping_add(w as u32);
            names.push((n, sum));
        }
    }
    let mut kind = |kind: &str| -> FxKind {
        let mut sum = 0u32;
        let mut cums = Vec::new();
        let mut tables = Vec::new();
        for i in 1..=15 {
            let w = rec
                .i32(key(&mut buf, |b| fmt!(b, kind, "RandomizerWeight", i)))
                .unwrap_or(0);
            let n = rec
                .str(key(&mut buf, |b| fmt!(b, kind, "RandomizerName", i)))
                .unwrap_or("");
            if w > 0 && !n.is_empty() {
                sum = sum.wrapping_add(w as u32);
                cums.push((tables.len() as u32, sum));
                // A missing / non-`LootRandomizerTable` record still rolls once.
                let table = db.get(n).filter(|r| r.class == "LootRandomizerTable");
                let mut entries = Vec::new();
                let mut total = 0u32;
                for i in 1..=RANDOMIZER_ENTRIES {
                    let Some(table) = table else { break };
                    let w = table
                        .i32(key(&mut buf, |b| fmt!(b, "randomizerWeight", i)))
                        .unwrap_or(0);
                    let n = table
                        .str(key(&mut buf, |b| fmt!(b, "randomizerName", i)))
                        .unwrap_or("");
                    if w > 0 && !n.is_empty() {
                        entries.push((n, w as u32));
                        total = total.wrapping_add(w as u32);
                    }
                }
                tables.push(FxTable { entries, total });
            }
        }
        let chance = rec
            .f32(key(&mut buf, |b| fmt!(b, kind, "RandomizerChance")))
            .unwrap_or(0.0);
        FxKind {
            cums,
            tables,
            chance,
        }
    };
    let kinds = [kind("prefix"), kind("suffix"), kind("broken")];
    let w = [
        "bothPrefixSuffix",
        "noPrefixNoSuffix",
        "prefixOnly",
        "suffixOnly",
        "brokenOnly",
    ]
    .map(|k| rec.i32(k).unwrap_or(0).max(0) as u32);
    FixedWeightBake { names, w, kinds }
}

/// `r % total` (total 0 → 1), first entry with `r < cum`; `list` holds running sums.
fn pick_lt<T: Copy>(list: &[(T, u32)], rng: &mut Rng) -> Option<T> {
    let total = list.last()?.1.max(1);
    let r = rng.next() % total;
    list.iter().find(|(_, c)| r < *c).map(|(n, _)| *n)
}

/// `r % (total + 1)`, first entry with `r <= cum` over the entries' weights.
fn pick_le<T: Copy>(list: impl Iterator<Item = (T, u32)>, total: u32, rng: &mut Rng) -> Option<T> {
    let m = total.wrapping_add(1);
    let r = rng.next() % if m == 0 { 1 } else { m };
    let mut cum = 0u32;
    for (n, w) in list {
        cum = cum.wrapping_add(w);
        if r <= cum {
            return Some(n);
        }
    }
    None
}

/// `LootRandomizerTable_Dynamic::Load` + `GetRandomizerName` on the table record (a missing one still draws).
fn randomizer_pick_in(rec: Option<&Record>, level: u32, rng: &mut Rng) -> &'static str {
    let Some(rec) = rec else {
        rng.next();
        return "";
    };
    let Baked::Randomizer(entries) = baked(rec, || {
        let mut buf = String::with_capacity(32);
        let mut v = Vec::new();
        for i in 1..=DYNAMIC_RANDOMIZER_ENTRIES {
            let w = rec
                .i32(key(&mut buf, |b| fmt!(b, "randomizerWeight", i)))
                .unwrap_or(0);
            if w <= 0 {
                continue;
            }
            let name = rec
                .str(key(&mut buf, |b| fmt!(b, "randomizerName", i)))
                .unwrap_or("");
            if name.is_empty() {
                continue;
            }
            v.push(RzEntry {
                name,
                weight: w as u32,
                lo: rec
                    .i32(key(&mut buf, |b| fmt!(b, "randomizerLevelMin", i)))
                    .unwrap_or(0),
                hi: rec
                    .i32(key(&mut buf, |b| fmt!(b, "randomizerLevelMax", i)))
                    .unwrap_or(0),
            });
        }
        Baked::Randomizer(v)
    }) else {
        rng.next();
        return "";
    };
    let l = level as i32;
    let eligible = || {
        entries
            .iter()
            .filter(move |e| l >= e.lo && l <= e.hi)
            .map(|e| (e.name, e.weight))
    };
    let total = eligible().fold(0u32, |t, (_, w)| t.wrapping_add(w));
    pick_le(eligible(), total, rng).unwrap_or("")
}

pub(crate) fn randomizer_pick(
    db: &Database,
    table: &str,
    level: u32,
    rng: &mut Rng,
) -> &'static str {
    randomizer_pick_in(db.get(table), level, rng)
}

/// A `LootItemTableRandomizer_Dyn` at an item level.
struct Rz<'a> {
    bake: &'a RandomizerBake,
    level: u32,
    w: [u32; 10],
}

impl<'a> Rz<'a> {
    fn new(bake: &'a RandomizerBake, level: u32) -> Self {
        Self {
            bake,
            level,
            w: bake.w,
        }
    }

    /// `SetWeightModifiers`: modifiers are indexed (none, both, ...) while the
    /// weights are stored (both, none, ...).
    fn modify(&mut self, m: &[i32; 10]) {
        let mi = [1, 0, 2, 3, 4, 5, 6, 7, 8, 9];
        for (i, w) in self.w.iter_mut().enumerate() {
            *w = w.wrapping_add((w.wrapping_mul(m[mi[i]] as u32)) / 100);
        }
    }

    /// A table of `list` within the item level by weight (nothing, no draw, when none is), then one affix of it.
    fn table(&self, db: &Database, list: usize, rng: &mut Rng) -> &'static str {
        let l = self.level as i32;
        let eligible = || {
            self.bake.lists[list]
                .iter()
                .filter(move |t| l >= t.lo && l <= t.hi)
        };
        let mut total = 0u32;
        let mut any = false;
        for t in eligible() {
            total = total.wrapping_add(t.weight);
            any = true;
        }
        if !any {
            return "";
        }
        let r = rng.next() % total.max(1);
        let mut cum = 0u32;
        let found = eligible().find(|t| {
            cum = cum.wrapping_add(t.weight);
            r < cum
        });
        match found {
            Some(t) => randomizer_pick_in(db.get_sym(t.name.sym), self.level, rng),
            None => "",
        }
    }

    fn names(&self, db: &Database, rng: &mut Rng, out: &mut Names) {
        let w = &self.w;
        let sum: u32 = w.iter().fold(0u32, |a, b| a.wrapping_add(*b));
        let r = rng.next() % sum.max(1);
        if sum == 0 {
            return;
        }
        let order = [0usize, 2, 3, 4, 5, 6, 7, 8, 9];
        let mut cum = 0u32;
        for k in order {
            cum = cum.wrapping_add(w[k]);
            if r < cum {
                if w[k] == 0 {
                    return;
                }
                match k {
                    0 => {
                        out.prefix = self.table(db, PREFIX, rng);
                        out.suffix = self.table(db, SUFFIX, rng);
                    }
                    2 => out.prefix = self.table(db, PREFIX, rng),
                    3 => out.suffix = self.table(db, SUFFIX, rng),
                    4 => {
                        if let Some(b) = self.bake.broken {
                            out.prefix = randomizer_pick_in(db.get_sym(b.sym), self.level, rng);
                        }
                    }
                    5 => {
                        out.prefix = self.table(db, RARE_PREFIX, rng);
                        out.suffix = self.table(db, RARE_SUFFIX, rng);
                    }
                    6 => out.prefix = self.table(db, RARE_PREFIX, rng),
                    7 => out.suffix = self.table(db, RARE_SUFFIX, rng),
                    8 => {
                        out.prefix = self.table(db, RARE_PREFIX, rng);
                        out.suffix = self.table(db, SUFFIX, rng);
                    }
                    _ => {
                        out.prefix = self.table(db, PREFIX, rng);
                        out.suffix = self.table(db, RARE_SUFFIX, rng);
                    }
                }
                return;
            }
        }
    }
}

/// One affix from a `LootItemTable_DynWeight` record's prefix / suffix (or
/// rare) tables at `level`, altar overrides off (`UIEnchanterRerollTab::Reroll`).
pub(crate) fn affix_from_table(
    db: &Database,
    table: &str,
    level: u32,
    prefix: bool,
    rare: bool,
    rng: &mut Rng,
) -> &'static str {
    let Some(rec) = db.get(table) else {
        return "";
    };
    let Baked::Dyn(d) = baked(rec, || bake_table(db, rec)) else {
        return "";
    };
    let list = match (prefix, rare) {
        (true, false) => PREFIX,
        (true, true) => RARE_PREFIX,
        (false, false) => SUFFIX,
        (false, true) => RARE_SUFFIX,
    };
    Rz::new(&d.rz, level).table(db, list, rng)
}

fn dyn_weight(db: &Database, d: &DynBake, p: &LootParams, rng: &mut Rng, out: &mut Names) {
    const MAX: usize = 100;
    let vars = level_vars(p);
    let (Some(min_e), Some(max_e)) = (&d.min_eq, &d.max_eq) else {
        return;
    };
    let (min_e, max_e) = (min_e.eval_slots(&vars), max_e.eval_slots(&vars));
    let n = d.entries.len();
    if n == 0 {
        return;
    }
    // Each entry's item level, weight and whether it can drop.
    let mut level = [0u32; MAX];
    let mut weight = [0u32; MAX];
    let mut valid = [false; MAX];
    level[..n].copy_from_slice(&d.levels);
    for (w, (_, e)) in weight.iter_mut().zip(d.entries.iter()) {
        *w = *e;
    }
    let (lo, hi) = (round_level(min_e), round_level(max_e));
    if d.disable_limits {
        valid[..n].fill(true);
    } else {
        let mut any = false;
        for i in 0..n {
            if level[i] >= lo && level[i] <= hi {
                valid[i] = true;
                any = true;
            }
        }
        if !any {
            let mut best: Option<usize> = None;
            let mut best_lvl = 0;
            for (i, &l) in level[..n].iter().enumerate() {
                if l < lo && l > best_lvl {
                    best_lvl = l;
                    best = Some(i);
                }
            }
            if let Some(i) = best {
                valid[i] = true;
            }
        }
        if n > 1 && d.force_highest {
            let top = (0..n)
                .filter(|&i| valid[i])
                .map(|i| level[i])
                .max()
                .unwrap_or(0);
            for i in 0..n {
                valid[i] = valid[i] && level[i] == top;
            }
        }
    }
    let target = round_level(d.target_eq.as_ref().map_or(0.0, |e| e.eval_slots(&vars)));
    let mut total = 0u32;
    if !d.bell.is_empty() {
        for i in (0..n).filter(|&i| valid[i]) {
            let dist = ((level[i] as i32 - target as i32) as f32).abs() as i32;
            if (dist as usize) < d.bell.len() {
                weight[i] = weight[i].wrapping_mul(d.bell[dist as usize] as i32 as u32) / 100;
            }
            total = total.wrapping_add(weight[i]);
        }
    }
    if total == 0 {
        return;
    }
    let r = rng.next() % total;
    let mut cum = 0u32;
    let Some(i) = (0..n).filter(|&i| valid[i]).find(|&i| {
        cum = cum.wrapping_add(weight[i]);
        r < cum
    }) else {
        return;
    };
    out.base = d.entries[i].0.text;
    let mut rz = Rz::new(&d.rz, target);
    rz.modify(&p.weight_mods);
    // The altar flag (on except at the reroll panel): rareBothPrefixSuffix
    // × (1 + the Ascendant `doubleRareWeightModifier`), `SetWeightModifiers`.
    let double_rare = p.double_rare;
    if double_rare != 0.0 {
        rz.w[5] = ((double_rare + 1.0) * rz.w[5] as f32) as i32 as u32;
    }
    if p.no_broken {
        rz.w[4] = 0;
    }
    rz.names(db, rng, out);
}

fn fixed_weight(f: &FixedWeightBake, p: &LootParams, rng: &mut Rng, out: &mut Names) {
    let Some(n) = pick_lt(&f.names, rng) else {
        return;
    };
    out.base = n;
    fixed_randomizer_names(f, p, rng, out);
}

/// `LootItemTableRandomizer` (non-dynamic), loaded from the same record by
/// `LootItemTable_FixedWeight::GetLootName`: up to 15 `prefix`/`suffix`/`broken`
/// `RandomizerName{i}` / `RandomizerWeight{i}` (no level limits) with a
/// `…RandomizerChance` gate (`r / 2^31 <= chance`), and the five weights
/// both / none / prefixOnly / suffixOnly / brokenOnly with the weight
/// modifiers applied inline. The picked `LootRandomizerTable` is rolled
/// without a level filter. No stock record uses this class.
fn fixed_randomizer_names(f: &FixedWeightBake, p: &LootParams, rng: &mut Rng, out: &mut Names) {
    let pick = |k: &FxKind, rng: &mut Rng| -> &'static str {
        if k.cums.is_empty() {
            return "";
        }
        if (rng.next() as i32) as f32 * 4.656_613e-10 > k.chance {
            return "";
        }
        let Some(t) = pick_lt(&k.cums, rng) else {
            return "";
        };
        let table = &k.tables[t as usize];
        if table.entries.is_empty() {
            rng.next();
            return "";
        }
        pick_le(table.entries.iter().copied(), table.total, rng).unwrap_or("")
    };
    let m = &p.weight_mods;
    let modded = |w: u32, mi: usize| w.wrapping_add(w.wrapping_mul(m[mi] as u32) / 100);
    let (both, none, pre, suf, broken) = (
        modded(f.w[0], 1),
        modded(f.w[1], 0),
        modded(f.w[2], 2),
        modded(f.w[3], 3),
        if p.no_broken { 0 } else { modded(f.w[4], 4) },
    );
    let total = [both, none, pre, suf, broken]
        .iter()
        .fold(0u32, |a, b| a.wrapping_add(*b));
    let r = rng.next() % if total == 0 { 1 } else { total };
    let [prefix, suffix, broke] = &f.kinds;
    if r < both {
        out.prefix = pick(prefix, rng);
        out.suffix = pick(suffix, rng);
    } else if r < both.wrapping_add(pre) {
        out.prefix = pick(prefix, rng);
    } else if r < both.wrapping_add(pre).wrapping_add(suf) {
        out.suffix = pick(suffix, rng);
    } else if r < both
        .wrapping_add(pre)
        .wrapping_add(suf)
        .wrapping_add(broken)
    {
        out.prefix = pick(broke, rng);
    }
}

fn loot_name(
    db: &Database,
    name: &'static str,
    rec: &Record,
    p: &LootParams,
    rng: &mut Rng,
    depth: &mut i32,
    out: &mut Names,
) {
    match baked(rec, || bake_table(db, rec)) {
        Baked::Master(list) => {
            if *depth <= 0 || list.is_empty() {
                return;
            }
            *depth -= 1;
            let Some(entry) = pick_lt(list, rng) else {
                return;
            };
            if let Some(r) = db.get_sym(entry.sym) {
                loot_name(db, entry.text, r, p, rng, depth, out);
            }
        }
        Baked::Level(levels, records) => {
            let level = p.parent_level as i32;
            let mut idx = None;
            for (i, l) in levels.iter().enumerate() {
                if level < *l {
                    break;
                }
                idx = Some(i);
            }
            if let Some(r) = idx.and_then(|i| records.get(i))
                && let Some(rec) = db.get_sym(r.sym)
            {
                loot_name(db, r.text, rec, p, rng, depth, out);
            }
        }
        Baked::Dyn(d) => dyn_weight(db, d, p, rng, out),
        Baked::FixedWeight(f) => fixed_weight(f, p, rng, out),
        _ => out.base = name,
    }
}

/// Rolls one item from any loot table (or plain item record), then draws its
/// seed (the next value of the same stream, as the drop code does).
pub fn roll_table(db: &Database, table: &str, p: &LootParams, rng: &mut Rng) -> Option<LootRoll> {
    let names = roll_table_names(db, table, p, rng, &mut 5);
    if names.base.is_empty() {
        return None;
    }
    Some(LootRoll {
        seed: rng.next(),
        ..names
    })
}

/// The names one roll of `table` picks (seed 0, base empty for nothing).
/// `depth` is the `LootMasterTable` recursion budget (5 per item), which a
/// caller re-rolling the same item shares between its tries.
pub(crate) fn roll_table_names(
    db: &Database,
    table: &str,
    p: &LootParams,
    rng: &mut Rng,
    depth: &mut i32,
) -> LootRoll {
    let mut out = Names::default();
    let mut plain = None;
    if let Some(rec) = db.get(table) {
        if let Baked::Plain = baked(rec, || bake_table(db, rec)) {
            plain = Some(table.to_owned());
        } else {
            loot_name(db, "", rec, p, rng, depth, &mut out);
        }
    }
    LootRoll {
        base: plain.map_or(anvil_platform::borrow::Cow::Borrowed(out.base), Into::into),
        prefix: out.prefix,
        suffix: out.suffix,
        seed: 0,
    }
}

/// `ScriptableAction_GiveRandomItem::GenerateItem`: one roll of a fresh table
/// object. Only a `LootItemTable_DynWeight` or `LootMasterTable` record produces an
/// item. No rarity weight modifiers (never `SetRandomizerWeightModifiers`); the altar
/// flag stays on; only a `LootMasterTable` gets `SetNoBrokenItems(1, 1)`. The item
/// seed is the draw after the names.
pub fn story_random_item(
    db: &Database,
    table: &str,
    p: &LootParams,
    rng: &mut Rng,
) -> Option<LootRoll> {
    let no_broken = match db.get(table)?.class {
        "LootItemTable_DynWeight" => false,
        "LootMasterTable" => true,
        _ => return None,
    };
    let p = LootParams {
        weight_mods: [0; 10],
        no_broken,
        equipped_drop: 0.0,
        ..*p
    };
    roll_table(db, table, &p, rng)
}

pub fn roll_loot(db: &Database, table: &str, level: u32, rng: &mut Rng) -> Option<LootRoll> {
    roll_table(db, table, &LootParams::at_level(level), rng)
}

/// Monster equipment locations (`LootLoader::Load`'s location argument, string
/// tables `aLootheaditem1` / `aChancetoequiph_1`).
pub(crate) const SLOT_NAMES: [&str; 16] = [
    "Head",
    "Neck",
    "Chest",
    "Legs",
    "Feet",
    "Hands",
    "LeftHand",
    "RightHand",
    "Finger1",
    "Finger2",
    "Misc1",
    "Misc2",
    "Misc3",
    "Waist",
    "Shoulders",
    "Medal",
];

/// `Character::LoadLoot` slot order.
pub(crate) const EQUIP_ORDER: [usize; 13] = [0, 1, 15, 2, 3, 4, 5, 13, 14, 6, 7, 8, 9];

/// A monster loot slot's weight and its item names by difficulty.
type SlotItem = (u32, Vec<&'static str>);

/// A monster record's loot fields ([`BAKED`]).
struct MonsterBake {
    classification: Class,
    /// `chanceToEquip<slot>` by [`SLOT_NAMES`] index.
    chance: [f32; SLOT_NAMES.len()],
    /// By slot: the `chanceToEquip<slot>Item<n>` weights above 0 with their `loot<slot>Item<n>` names by difficulty.
    items: [Vec<SlotItem>; SLOT_NAMES.len()],
}

/// `None` when `rec` was baked in another role first (a loot table naming a monster record, from mod data).
fn monster_bake(rec: &Record) -> Option<&MonsterBake> {
    let Baked::Monster(m) = baked(rec, || {
        let mut buf = String::with_capacity(48);
        Baked::Monster(Box::new(MonsterBake {
            classification: Class::parse(rec.str("monsterClassification").unwrap_or("")),
            chance: SLOT_NAMES.map(|s| {
                rec.f32(key(&mut buf, |b| fmt!(b, "chanceToEquip", s)))
                    .unwrap_or(0.0)
            }),
            items: SLOT_NAMES.map(|slot| {
                let mut v = Vec::new();
                for i in 1..=6 {
                    let w = rec
                        .i32(key(&mut buf, |b| fmt!(b, "chanceToEquip", slot, "Item", i)))
                        .unwrap_or(0);
                    if w > 0 {
                        let names = rec
                            .get(key(&mut buf, |b| fmt!(b, "loot", slot, "Item", i)))
                            .unwrap_or(&[])
                            .iter()
                            .map(|v| match v {
                                RawValue::Str(s) => *s,
                                _ => "",
                            });
                        v.push((w as u32, names.collect()));
                    }
                }
                v
            }),
        }))
    }) else {
        return None;
    };
    Some(m)
}

/// `LootLoader::Load(table, location, 6, difficulty)` + `GetLootName`.
pub fn loot_loader(
    db: &Database,
    rec: &Record,
    location: usize,
    p: &LootParams,
    rng: &mut Rng,
) -> Option<LootRoll> {
    let items = &monster_bake(rec)?.items[location];
    let name = |names: &[&'static str]| {
        names
            .get((p.difficulty as usize).min(names.len().wrapping_sub(1)))
            .copied()
            .unwrap_or("")
    };
    let listed = || {
        items
            .iter()
            .map(|(w, names)| (name(names), *w))
            .filter(|(n, _)| !n.is_empty())
    };
    let total = listed().fold(0u32, |t, (_, w)| t.wrapping_add(w));
    let name = pick_le(listed(), total, rng)?;
    roll_table(db, name, p, rng)
}

const WEIGHT_KINDS: [&str; 10] = [
    "noPrefixNoSuffix",
    "bothPrefixSuffix",
    "prefixOnly",
    "suffixOnly",
    "brokenOnly",
    "rareBothPrefixSuffix",
    "rarePrefixOnly",
    "rareSuffixOnly",
    "rarePrefixNormalSuffix",
    "normalPrefixRareSuffix",
];

/// `ResolveMonsterClassificationEnum` / `ResolveChestClassificationEnum` (unknown = Common).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Common,
    Champion,
    Hero,
    Boss,
    Quest,
    SuperBoss,
}

impl Class {
    fn parse(s: &str) -> Self {
        match s {
            "Champion" => Class::Champion,
            "Hero" => Class::Hero,
            "Boss" => Class::Boss,
            "Quest" => Class::Quest,
            "SuperBoss" => Class::SuperBoss,
            _ => Class::Common,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WeightSource {
    Monster(Class),
    Chest(Class),
}

/// `[chest][difficulty][class]` of a record's `<kind>[Elite|Ultimate]Modifier<Class>[Chest]` fields (the class
/// keys Common, Champion, Hero, Boss), truncated to int, in [`WEIGHT_KINDS`] order.
type WeightTable = [[[[i32; 10]; 4]; 3]; 2];

/// The record `gameengine.dbr`'s `randomizerWeightsRecord` names. A mod may replace that record without replacing
/// `gameengine.dbr`, so only the name is cached per engine record; the tables are cached per weights record.
static ENGINE_WEIGHTS_NAME: Side<Sym> = Side::new();
/// A weights record's (the engine's, or a challenge area's own) table.
static WEIGHTS: Side<Box<WeightTable>> = Side::new();

fn weight_table(rec: &Record) -> Box<WeightTable> {
    let mut buf = String::with_capacity(48);
    let mut t = Box::new([[[[0; 10]; 4]; 3]; 2]);
    for (chest, chest_key) in ["", "Chest"].into_iter().enumerate() {
        for (diff, diff_key) in ["", "Elite", "Ultimate"].into_iter().enumerate() {
            for (class, class_key) in ["Common", "Champion", "Hero", "Boss"]
                .into_iter()
                .enumerate()
            {
                t[chest][diff][class] = WEIGHT_KINDS.map(|k| {
                    rec.f32(key(&mut buf, |b| {
                        fmt!(b, k, diff_key, "Modifier", class_key, chest_key)
                    }))
                    .unwrap_or(0.0) as i32
                });
            }
        }
    }
    t
}

impl WeightSource {
    /// The `[chest][class]` index into a [`WeightTable`]. A Quest takes the Boss keys; a SuperBoss has none in the
    /// engine's record (`area`: a challenge area's takes the Boss keys).
    fn index(self, area: bool) -> Option<(usize, usize)> {
        Some(match self {
            WeightSource::Monster(c) => (
                0,
                match c {
                    Class::Common => 0,
                    Class::Champion => 1,
                    Class::Hero => 2,
                    Class::Boss | Class::Quest => 3,
                    Class::SuperBoss if area => 3,
                    Class::SuperBoss => return None,
                },
            ),
            WeightSource::Chest(c) => (
                1,
                match c {
                    Class::Champion => 1,
                    Class::Hero => 2,
                    Class::Boss => 3,
                    _ => 0,
                },
            ),
        })
    }
}

/// The `RandomizerWeightModifiers` for a loot source on `difficulty`, from
/// `gameengine.dbr` `randomizerWeightsRecord` (`GameEngine::LoadFromDatabase`): for
/// difficulty 0 / 1 / 2 (else none) the fields `<kind>[Elite|Ultimate]Modifier<Class>[Chest]`,
/// truncated to int, in `LootParams::weight_mods` order. Monsters: Common, Champion,
/// Hero, Boss, and Quest with the Boss keys; SuperBoss has no entry (no
/// modifiers). Chests: Common, Champion, Hero, Boss.
pub(crate) fn weight_mods(db: &Database, difficulty: u32, source: WeightSource) -> [i32; 10] {
    let (Some((chest, class)), true) = (source.index(false), difficulty <= 2) else {
        return [0; 10];
    };
    let Some(engine) = db.get("records/game/gameengine.dbr") else {
        return [0; 10];
    };
    let name = *ENGINE_WEIGHTS_NAME
        .get(engine, || {
            Sym::new(engine.str("randomizerWeightsRecord").unwrap_or(""))
        })
        .unwrap();
    let Some(rec) = db.get_sym(name) else {
        return [0; 10];
    };
    let table = WEIGHTS.get(rec, || weight_table(rec)).unwrap();
    table[chest][difficulty as usize][class]
}

/// A challenge area's own `RandomizerWeightModifiers` for a loot source (`ChallengeArea::Load`):
/// the area record's `<kind>[Elite|Ultimate]Modifier<Class>[Chest]` (missing fields are 0),
/// replacing the engine's unconditionally. Quest and SuperBoss take the Boss keys.
/// `None` for difficulty > 2 or a missing record (the engine's stay).
pub(crate) fn challenge_weight_mods(
    db: &Database,
    area: &str,
    difficulty: u32,
    source: WeightSource,
) -> Option<[i32; 10]> {
    if difficulty > 2 {
        return None;
    }
    let rec = db.get(area)?;
    let (chest, class) = source.index(true)?;
    let table = WEIGHTS.get(rec, || weight_table(rec)).unwrap();
    Some(table[chest][difficulty as usize][class])
}

/// The weight modifiers of a source standing in `area` (a `ChallengeArea` record) or outside one.
pub(crate) fn weight_mods_in(
    db: &Database,
    difficulty: u32,
    source: WeightSource,
    area: Option<&str>,
) -> [i32; 10] {
    area.and_then(|a| challenge_weight_mods(db, a, difficulty, source))
        .unwrap_or_else(|| weight_mods(db, difficulty, source))
}

/// A challenge area's extra monster drop `ChallengeArea::GetMiscDropItem` (before the misc
/// slots, same stream): the classification clamped to Common / Champion / Hero picks
/// `dropChanceCommon` / `Champion` / `Hero`; one [`chance_roll`] always, and on a
/// hit with a non-empty `dropItem` that record with the next draw as its seed.
pub(crate) fn challenge_misc_drop(
    db: &Database,
    area: &str,
    classification: Class,
    rng: &mut Rng,
) -> Option<LootRoll> {
    let rec = db.get(area)?;
    let key = match classification {
        Class::Champion => "dropChanceChampion",
        Class::Hero | Class::Boss | Class::Quest | Class::SuperBoss => "dropChanceHero",
        Class::Common => "dropChanceCommon",
    };
    if !chance_roll(rec.f32(key).unwrap_or(0.0), rng) {
        return None;
    }
    let item = rec.str("dropItem").unwrap_or("");
    (!item.is_empty()).then(|| LootRoll {
        base: item.into(),
        prefix: "",
        suffix: "",
        seed: rng.next(),
    })
}

/// `(float)(int)r * 4.6519563e-8 + 0.1 <= chance` (a roll in [0.1, 100)).
pub fn chance_roll(chance: f32, rng: &mut Rng) -> bool {
    (rng.next() as i32 as f32 * 4.651_956_3e-8) + 0.1 <= chance
}

pub fn monster_worn(
    db: &Database,
    monster: Sym,
    p: &LootParams,
    rng: &mut Rng,
) -> ArrayVec<LootRoll, { EQUIP_ORDER.len() }> {
    monster_slots(db, monster, p, rng, &EQUIP_ORDER, None)
}

/// The misc drop slots (`GetDropMiscItems`), rolled on death, for a monster in the challenge
/// area `area`: the area's extra drop ([`challenge_misc_drop`]) first, then the slots with
/// the area's weights.
pub fn monster_misc_in(
    db: &Database,
    monster: Sym,
    p: &LootParams,
    area: Option<&str>,
    rng: &mut Rng,
) -> ArrayVec<LootRoll, 4> {
    monster_slots(db, monster, p, rng, &[10, 11, 12], area)
}

/// At most one roll per slot, plus the challenge area's extra drop: the caller's `N` covers both.
fn monster_slots<const N: usize>(
    db: &Database,
    monster: Sym,
    p: &LootParams,
    rng: &mut Rng,
    slots: &[usize],
    area: Option<&str>,
) -> ArrayVec<LootRoll, N> {
    debug_assert!(slots.len() + usize::from(area.is_some()) <= N);
    let Some(rec) = db.get_sym(monster) else {
        return ArrayVec::new();
    };
    let Some(bake) = monster_bake(rec) else {
        return ArrayVec::new();
    };
    let class = bake.classification;
    // The classification's weight modifiers, Broken allowed. Only the misc slots
    // take the challenge area's (`Monster::Load` runs before `InitialUpdate` finds the area).
    let p = &LootParams {
        weight_mods: weight_mods_in(db, p.difficulty, WeightSource::Monster(class), area),
        no_broken: false,
        ..*p
    };
    let mut out = ArrayVec::new();
    if let Some(a) = area
        && let Some(r) = challenge_misc_drop(db, a, class, rng)
    {
        out.push(r);
    }
    // Worn slots: × (1 + the Ascendant `equippedItemDropModifier`); misc slots are unscaled.
    let worn_mod = 1.0 + p.equipped_drop;
    // `Character::LoadLoot`: a left-hand weapon that takes both hands (`Weapon::IsTwoHanded`, `Weapon::IsTwoHandedMeleeWeapon`:
    // two-handed melee, two-handed ranged, staff) leaves the right-hand slot unrolled.
    let mut both_hands = false;
    for &loc in slots {
        if loc == 7 && both_hands {
            continue;
        }
        let mut chance = bake.chance[loc];
        if !(10..=12).contains(&loc) {
            chance *= worn_mod;
        }
        if chance_roll(chance, rng)
            && let Some(r) = loot_loader(db, rec, loc, p, rng)
        {
            if loc == 6 {
                use crate::equip::WeaponType as W;
                both_hands = db
                    .get(&r.base)
                    .and_then(|b| W::from_class(b.class))
                    .is_some_and(|w| {
                        matches!(
                            w,
                            W::Ranged2h | W::Staff | W::Axe2h | W::Sword2h | W::Mace2h | W::Spear2h
                        )
                    });
            }
            out.push(r);
        }
    }
    out
}

/// Containers (`LootContainer::LoadLootTable`): `lootTable[min(difficulty, n - 1)]` (index 3
/// on Ultimate Veteran) at [`container_level`]. The table is read as a `fixeditemloot.tpl`
/// record ([`fixed_item_loot_known`]); another table class yields no items. Each item rolls
/// with the container's `lootClassification` chest weight modifiers ([`weight_mods`]) and no
/// Broken items (`LootContainer::GenerateFixedItem`). Gold is not rolled here. In the challenge area
/// `area` the chest weights replace the engine's ([`weight_mods_in`]); the blueprints the player
/// knows (`known`) and the session's dropped Epics / Legendaries (`dropped`) re-roll.
pub fn container_drops_in(
    db: &Database,
    container: &str,
    p: &LootParams,
    area: Option<&str>,
    known: &[&str],
    dropped: &mut DroppedEpics,
    rng: &mut Rng,
) -> Vec<LootRoll> {
    let Some(rec) = db.get(container) else {
        return Vec::new();
    };
    let chest = CHESTS
        .get(rec, || ChestBake {
            class: Class::parse(rec.str("lootClassification").unwrap_or("")),
            tables: rec.strs_iter("lootTable").collect(),
        })
        .unwrap();
    let p = &LootParams {
        weight_mods: weight_mods_in(db, p.difficulty, WeightSource::Chest(chest.class), area),
        no_broken: true,
        ..*p
    };
    let d = if p.ultimate_veteran {
        3
    } else {
        p.difficulty as usize
    };
    let Some(&t) = chest
        .tables
        .get(d.min(chest.tables.len().saturating_sub(1)))
    else {
        return Vec::new();
    };
    let Some(table) = db.get(t) else {
        return Vec::new();
    };
    fixed_item_loot_known(db, table, p, known, dropped, rng)
}

/// A container record's loot fields ([`CHESTS`]).
struct ChestBake {
    class: Class,
    /// `lootTable` by difficulty.
    tables: Vec<&'static str>,
}

static CHESTS: Side<ChestBake> = Side::new();

/// A container's item level (`LootContainer::GetItemLevel`): player level +
/// `levelOffset[difficulty]` + the area's offset (sector layer 9), clamped
/// to the record's `[minLevel, maxLevel]`; when that gives 0 (no maxLevel),
/// the level of the proxy that placed it, else the player level + offsets
/// clamped to the area's limits (an area max of 0 gives level 0). `limits` =
/// (min, max, offset) for the difficulty. PORT: without area data (`None`) the
/// level is the player level + offset, at least 1.
pub fn container_level(
    rec: &Record,
    player_level: i32,
    difficulty: usize,
    limits: Option<(u32, u32, i32)>,
    proxy_level: i32,
) -> u32 {
    let offset = rec.f32s_iter("levelOffset").nth(difficulty);
    let base = player_level + offset.map_or(0, |v| v as i32) + limits.map_or(0, |l| l.2);
    let (lo, hi) = (
        rec.i32("minLevel").unwrap_or(0),
        rec.i32("maxLevel").unwrap_or(0),
    );
    let mut level = base.max(lo).min(hi);
    if level == 0 {
        level = proxy_level;
    }
    if level == 0 {
        level = match limits {
            Some((lo, hi, _)) => return base.max(lo as i32).min(hi as i32).max(0) as u32,
            None => base,
        };
    }
    level.max(1) as u32
}

/// A fixed-loot slot's names with their weights, and the weights' sum.
type NameList = (Vec<(&'static str, u32)>, u32);

/// A fixed-loot table's fields ([`BAKED`]).
struct FixedBake {
    /// `numSpawnMinEquation` and `numSpawnMaxEquation` when both are set (each `None` when it does not parse): the
    /// variables are [`count_slot`].
    count: Option<(Option<Expr>, Option<Expr>)>,
    /// `numberWeights` as unsigned integers.
    number_weights: Vec<u32>,
    /// By slot `n` - 1: its `loot<n>Chance` per item index.
    chances: [Vec<f32>; 6],
    /// By slot `n` - 1: the `loot<n>Name<k>` with a `loot<n>Weight<k>` above 0, and the weights' sum.
    names: [NameList; 6],
}

fn count_slot(n: &str) -> Option<u8> {
    let is = |k: &str| n.eq_ignore_ascii_case(k);
    Some(match () {
        _ if is("numberOfPlayers") => 0,
        _ if is("averagePlayerLevel") || is("minPlayerLevel") || is("maxPlayerLevel") => 1,
        _ if is("gameDifficulty") => 2,
        _ if is("proxyLevel") => 3,
        _ => return None,
    })
}

/// `None` when `table` was baked in another role first (a chest's `lootTable` naming a non-fixed table, from mod
/// data).
fn fixed_bake(table: &Record) -> Option<&FixedBake> {
    let Baked::Fixed(f) = baked(table, || {
        let mut buf = String::with_capacity(32);
        let eq = |k: &str| Expr::parse_with(table.str(k)?, &count_slot).ok();
        let count = match (
            table.str("numSpawnMinEquation"),
            table.str("numSpawnMaxEquation"),
        ) {
            (Some(_), Some(_)) => Some((eq("numSpawnMinEquation"), eq("numSpawnMaxEquation"))),
            _ => None,
        };
        Baked::Fixed(Box::new(FixedBake {
            count,
            number_weights: table
                .f32s_iter("numberWeights")
                .map(|w| w.max(0.0) as u32)
                .collect(),
            chances: core::array::from_fn(|n| {
                let n = n + 1;
                table
                    .f32s_iter(key(&mut buf, |b| fmt!(b, "loot", n, "Chance")))
                    .collect()
            }),
            names: core::array::from_fn(|n| {
                let n = n + 1;
                let mut sum = 0u32;
                let mut v = Vec::new();
                for k in 1..=6 {
                    let w = table
                        .i32(key(&mut buf, |b| fmt!(b, "loot", n, "Weight", k)))
                        .unwrap_or(0);
                    let Some(name) = table.str(key(&mut buf, |b| fmt!(b, "loot", n, "Name", k)))
                    else {
                        continue;
                    };
                    if w > 0 {
                        v.push((name, w as u32));
                        sum = sum.wrapping_add(w as u32);
                    }
                }
                (v, sum)
            }),
        }))
    }) else {
        return None;
    };
    Some(f)
}

/// `fixeditemloot.tpl` tables (`LootContainer::GenerateFixedLoot`): the item count is
/// `IGenerate(min, max)` of `numSpawnMin/MaxEquation` (`numberOfPlayers` = 1,
/// `averagePlayerLevel`, `gameDifficulty`), or else a pick over
/// `numberWeights` (index = count). Item `i` (`LootContainer::GenerateFixedItem`) picks a slot
/// `loot1..6` by its `lootNChance[i]` (cumulative, `FGenerate(0, Σ)`), then
/// `lootNName1..6` by `lootNWeight1..6` like a monster loot slot. Epic /
/// Legendary items already dropped this session and known blueprints
/// (`known`, the learned recipe records, and `dropped`, which gains the kept
/// ones) are re-rolled.
pub(crate) fn fixed_item_loot_known(
    db: &Database,
    table: &Record,
    p: &LootParams,
    known: &[&str],
    dropped: &mut DroppedEpics,
    rng: &mut Rng,
) -> Vec<LootRoll> {
    let count = fixed_count(table, p, rng);
    let mut out = Vec::new();
    for i in 0..count.max(0) as usize {
        // `LootContainer::GenerateFixedLoot`: an Epic / Legendary already dropped
        // from a container this session (`GameEngine::HasDroppedEpicOrLegendaryItem`)
        // or a known blueprint (`GameEngine::IsItemInFormulas`) is rolled again, up to
        // 10 more times; the 11th roll is kept. A kept Epic / Legendary joins the set
        // (`RegisterEpicOrLegendaryItem`).
        let mut tries = 0;
        while let Some(r) = fixed_item_once(db, table, p, i, rng) {
            tries += 1;
            let sym = Sym::new(&r.base);
            let seen = dropped.0.contains(&sym);
            if tries > 10 || (!seen && !known.iter().any(|k| k.eq_ignore_ascii_case(&r.base))) {
                if db.get(&r.base).is_some_and(|b| {
                    matches!(
                        b.str("itemClassification").unwrap_or(""),
                        "Epic" | "Legendary"
                    )
                }) {
                    dropped.0.insert(sym);
                }
                out.push(r);
                break;
            }
        }
    }
    out
}

/// How many items a fixed table drops (`LootContainer::GetFixedItemCount`): uniform in
/// the `numSpawn{Min,Max}Equation` range, else an index into `numberWeights`.
fn fixed_count(table: &Record, p: &LootParams, rng: &mut Rng) -> i32 {
    let Some(f) = fixed_bake(table) else {
        return 0;
    };
    match &f.count {
        Some((a, b)) => {
            let vars = [
                1.0,
                p.player_level as f32,
                p.difficulty as f32,
                p.parent_level as f32,
            ];
            let ev = |e: &Option<Expr>| {
                e.as_ref()
                    .map_or(0, |e| e.eval_slots(&vars).max(0.0) as i32)
            };
            let (a, b) = (ev(a), ev(b));
            let (lo, hi) = (a.min(b), a.max(b));
            // `LootContainer::GetFixedItemCount`: int arithmetic, wrapping.
            let span = hi.wrapping_sub(lo).wrapping_add(1) as u32;
            lo.wrapping_add((rng.next() % span) as i32)
        }
        None => {
            // `LootContainer::GetFixedItemCount`: the weight sum and running total wrap.
            let total = f
                .number_weights
                .iter()
                .fold(0u32, |s, w| s.wrapping_add(*w));
            let m = total.wrapping_add(1);
            // A sum wrapping to u32::MAX would divide by zero.
            let r = rng.next() % if m == 0 { 1 } else { m };
            let mut cum = 0u32;
            f.number_weights
                .iter()
                .position(|w| {
                    cum = cum.wrapping_add(*w);
                    cum >= r
                })
                .unwrap_or(0) as i32
        }
    }
}

/// Epic / Legendary items containers dropped this play session (lower-case
/// records; `GameEngine.droppedEpics`). A new play session starts empty
/// (`GameEngine::ExitPlayingMode` / `ClearDroppedEpicsAndLegendaries`).
#[derive(Clone, Default)]
pub struct DroppedEpics(pub gd_formats::sym::SymSet);

/// One item of a fixed-loot table (`LootContainer::GenerateFixedItem`); `None` when it yields nothing.
fn fixed_item_once(
    db: &Database,
    table: &Record,
    p: &LootParams,
    i: usize,
    rng: &mut Rng,
) -> Option<LootRoll> {
    let f = fixed_bake(table)?;
    let chance = |n: usize| f.chances[n].get(i).copied().filter(|c| *c > 0.0);
    let total: f32 = (0..6).filter_map(chance).sum();
    if (0..6).all(|n| chance(n).is_none()) {
        return None;
    }
    let roll = rng.unit() * total;
    let mut cum = 0.0;
    let n = (0..6).find(|&n| {
        cum += chance(n).unwrap_or(0.0);
        chance(n).is_some() && roll <= cum
    })?;
    let (list, wsum) = &f.names[n];
    let name = pick_le(list.iter().copied(), *wsum, rng)?;
    roll_table(db, name, p, rng)
}

/// The item's classification: the highest of base and affixes (`Item::SetItemClassification`).
pub fn rarity(r: &ResolvedItem) -> Classification {
    let rank = |c: Classification| match c {
        Classification::Common => 0,
        Classification::Magical => 1,
        Classification::Rare => 2,
        Classification::Epic => 3,
        Classification::Legendary => 4,
        _ => 5,
    };
    [
        Some(r.classification),
        r.prefix_classification,
        r.suffix_classification,
    ]
    .into_iter()
    .flatten()
    .max_by_key(|c| rank(*c))
    .unwrap_or(Classification::Common)
}

/// The sound a thrown item makes where it lands (`Item::PlayDropSoundWorld`): landing on the
/// water surface (`in_water`, `PhysicsSurface` 7) plays the record's `dropSoundWater`
/// (`Item::Load`'s default `records/sounds/ui/spak_itemdropwaterplunksm.dbr`), for any item
/// class. On land, equipment plays the classification's `*ItemDropSound` from `gameiteminfo.dbr`
/// (`GameEngine::GetItemDropSoundName`, loaded by `ItemEquipment::InitializeItem`:
/// the larger of base / prefix / suffix, or 16 = rare prefix + rare suffix, 17 when the base is
/// rare too), else the record's `dropSound3D`.
pub fn drop_sound(idb: &Database, item: &Item, in_water: bool) -> Option<&'static str> {
    let base = idb.get(&item.base_name);
    if in_water {
        return Some(
            base.as_ref()
                .and_then(|b| b.str("dropSoundWater"))
                .filter(|p| !p.is_empty())
                .unwrap_or("records/sounds/ui/spak_itemdropwaterplunksm.dbr"),
        );
    }
    if let Some(r) = super::resolve(idb, item)
        && super::resolve::is_equipment_class(r.class)
    {
        let key = if r.prefix_classification == Some(Classification::Rare)
            && r.suffix_classification == Some(Classification::Rare)
        {
            16 + (r.base_classification == Classification::Rare) as u32
        } else {
            rarity(&r) as u32
        };
        let field = match key {
            0 => "commonItemDropSound",
            1 => "magicalItemDropSound",
            2 => "rareItemDropSound",
            3 => "epicItemDropSound",
            4 => "legendaryItemDropSound",
            5 => "brokenItemDropSound",
            16 => "doubleRareItemDropSound",
            _ => "monsterDoubleRareItemDropSound",
        };
        let info = idb.get("records/game/gameiteminfo.dbr");
        if let Some(pak) = info
            .as_ref()
            .and_then(|i| i.str(field))
            .filter(|p| !p.is_empty())
        {
            return Some(pak);
        }
    }
    base?.str("dropSound3D").filter(|p| !p.is_empty())
}

/// A gold pickup with the character's `characterIncreasedGold` %
/// (`Character::TakeBonus`: gold + floor(gold × % + 0.5)).
pub fn gold_with_bonus(gold: u32, bonus_pct: f32) -> u32 {
    if bonus_pct == 0.0 {
        return gold;
    }
    let extra = ((bonus_pct * 0.01) * gold as f32 + 0.5).floor() as i64;
    (gold as i64 + extra).clamp(0, u32::MAX as i64) as u32
}

/// The auto-pickup radius of a ground item of `class` (None = gold), 0 when
/// it is not picked up automatically (`Player::UpdateSelf`): `max(GetAutoPickupRadius,
/// autoLootRadius × 10)`, at most 10 m. Gold, `OneShot_Skill` and potions: always, 4 m
/// (potions only when the bags have room); `OneShot_Food` 1 m; `ItemRelic` / `QuestItem`:
/// only when the option is above 0, 4 m with room. Items the main player dropped and the
/// pick-up delay are the caller's.
pub fn auto_pickup_radius(class: Option<&str>, loot_radius: f32) -> f32 {
    let base: f32 = match class {
        None => 4.0,
        Some(
            "OneShot_Potion"
            | "OneShot_Scroll"
            | "OneShot_PotionHealth"
            | "OneShot_PotionMana"
            | "OneShot_Skill",
        ) => 4.0,
        Some("OneShot_Food") => 1.0,
        Some("ItemRelic" | "QuestItem") if loot_radius > 0.0 => 4.0,
        _ => return 0.0,
    };
    base.max(loot_radius * 10.0).min(10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case]
    fn pickers() {
        // r % (total+1) with <= : weight-1 first entry wins r in {0,1}.
        let w = [("a", 1u32), ("b", 3)];
        let mut hits = [0; 2];
        let mut rng = Rng(7);
        for _ in 0..5000 {
            match pick_le(w.iter().copied(), 4, &mut rng) {
                Some("a") => hits[0] += 1,
                _ => hits[1] += 1,
            }
        }
        assert!((1800..2200).contains(&hits[0]));
    }
}
