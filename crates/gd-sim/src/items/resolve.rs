//! Item instance → attribute values, exactly as `ItemEquipment::InitializeItem`
//! (Game.dll) builds them from the base / prefix / suffix /
//! modifier records and the saved seed.
//!
//! Reproduced: store order (char, char penalty reduction, skill, damage,
//! retaliation, defense, conversion), creator order inside every store
//! ([`super::order::EQUIPMENT_ORDER`]), the RNG stream
//! ([`super::jitter::item_stream`]), which values each class jitters and with
//! which percentage ([`JITTER_CAP`]; the skill base values roll last), the
//! (min, max-min) storage of damage ranges, the damage scale by
//! `lootRandomizerScale + attributeScalePercent` (`DamageAttributeStore::ScaleAttributes`: `(int)((v*pct)*0.01) + v`
//! per value, `SkillAttribute::Scale` truncates the product,
//! the minimum of a (min, range) pair only, and not for the classes whose `ScaleAttribute` is an empty stub, e.g.
//! `DamageAttributeAbsMod_CritDamageModifier`; [`scale_is_noop`]), requirement precedence (record
//! field, then equation, level = max with the affixes'), the equation variables
//! ([`equation_var`]; `totalAttCount` is [`total_att_count`], `ItemEquipment::GetTotalAttrCostCount`).
//! A relic (`ItemArtifact`) and its completion bonus load through `AttributePak::LoadFromTable` (the `_Skill`
//! stores, the pak seeded with the item stream), so [`build_attrs`] runs them in [`RELIC_ORDER`], not the
//! equipment's order (`ItemArtifact::InitializeItem`, `AttributePak::LoadFromDatabase`). A relic saved without a
//! completion bonus gets the seed's pick (`ItemArtifact::InitializeItem`,
//! [`super::components::seed_bonus`]) in the resolved item. The armour attribute keeps the base
//! `defensiveProtection` alone (the cost info and the first tooltip line read it) and every other share
//! in `defensiveBonusProtection`; readers that want armour add both. The same loaders build the `_Min` / `_Max` store sets of
//! the details view ([`attr_bounds`], [`Roll::Bound`]).
//! A component (`ItemRelic`), augment (`ItemEnchantment`) and ascendant affix (`AttributePak`) add their own
//! conversions after the equipment's (`ItemEquipment::GetConversionAttributes`: [`pak_conversions`]) and their min-only
//! flat damage / DoT reads as a range of its minimum ([`fill_max`]). Field names are interned once here
//! ([`Attr::values`]); what a worn item adds to a profile is summed once per item ([`ResolvedItem::sums`]).
use super::jitter::{Roll, item_stream, scale};
use super::order::EQUIPMENT_ORDER;
use crate::attributes::{AttrFamily, FieldDef, class_def};
use crate::catalog::FIELDS;
use crate::prelude::*;
use crate::stat;
use crate::stat_map::syms;
use crate::stats::{level_value, nonzero_values};
use anvil_platform::collections::ArrayVec;
use anvil_platform::sync::{LazyLock, Once};
use gd_formats::arz::{RawValue, Record};
use gd_formats::save::item::Item;
use gd_formats::sym::Sym;
use gd_formats::vfs::Database;

/// Attribute store of `ItemEquipment` (creation order = this order).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StoreKind {
    Char,
    Skill,
    Damage,
    Retaliation,
    Defense,
    Conversion,
}

#[derive(Clone, Copy)]
pub enum Creator {
    /// `CharAttributeVal_BaseAttackSpeed`: weapons only, modifier table only, never jittered.
    BaseAttackSpeed,
    Char {
        field: &'static str,
        jitter: bool,
    },
    /// A `SkillAttribute*`: affixes jitter on load (`SkillAttribute::Jitter`), the base
    /// array through the store's `AddJitter(20)`.
    Skill {
        field: &'static str,
    },
    Class {
        class: &'static str,
        jitter: bool,
    },
    /// `DamageAttribute_BasePhysical::Create_BasePhysical`: base record only, no jitter.
    BasePhysical,
    Armor,
    Conversion,
    /// Only when the item is a weapon (`ItemEquipment.isArmor == 0`).
    WeaponOnly(&'static Creator),
    /// Only for armor/jewelry (`Armor` ctor sets `isArmor = 1`).
    NonWeaponOnly(&'static Creator),
}

/// Base percentage the stores pass (`0x41A00000`).
pub const STORE_JITTER: f32 = 20.0;

/// The cap every attribute class's `AddJitter` / `MinJitter` / `MaxJitter`
/// puts on its percentage (`Game::JitterCapPercent`: `fminf(fmaxf(pct, 0), 50)`).
/// Loaders that call the plain `Jitter` directly do not clamp:
/// `CharAttribute::LoadPrefixTable`, `SkillAttribute::LoadPrefixTable` and the
/// conversion store.
pub(crate) const JITTER_CAP: f32 = 50.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Base,
    Prefix,
    Suffix,
    Modifier,
    Relic,
    RelicBonus,
    Augment,
    /// The ascendant affix (`ItemEquipment::AddAscendantBonus`).
    Ascendant,
}

#[derive(Clone, PartialEq)]
pub struct Attr {
    pub store: StoreKind,
    pub class: &'static str,
    pub source: Source,
    /// At most the 9 fields of one attribute definition ([`FieldDef::fields`]).
    pub values: ArrayVec<(Sym, f32), 9>,
    /// Set for a damage attribute flagged `<stem>Global`: it joins its
    /// store's global-chance group instead of counting on its own.
    pub global: Option<Global>,
    /// A conversion attribute's damage types (its `values` hold the percentage).
    pub conv: Option<ConvTypes>,
}

/// The `conversionInType` / `conversionOutType` names of a conversion, as the record writes them (`to` empty: the
/// conversion removes the damage).
#[derive(Clone, Copy, PartialEq)]
pub struct ConvTypes {
    pub from: &'static str,
    pub to: &'static str,
}

/// A global-chance damage attribute (`DamageAttribute::HasGlobalChance`):
/// the store's global chance and whether `<stem>XOR` puts it in the
/// "one of" list (`DamageAttributeDur::AddToStore` and siblings →
/// `AddGlobalXorAttribute`, else `AddGlobalAndAttribute`). The
/// store's chance is `offensiveGlobalChance` of the base table, replaced by
/// each of prefix, suffix, modifier that has one above 0
/// (`DamageAttributeStore::SetGlobalChance` / `GetGlobalChance`
/// at level 1); a component / augment record has its
/// own store and chance.
#[derive(Clone, Copy, PartialEq)]
pub struct Global {
    pub chance: f32,
    pub xor: bool,
}

/// An [`Attr::values`] list from its entries.
fn vals<const K: usize>(v: [(Sym, f32); K]) -> ArrayVec<(Sym, f32), 9> {
    v.into_iter().collect()
}

impl Attr {
    pub fn get(&self, field: &str) -> Option<f32> {
        self.get_sym(Sym::get(field)?)
    }

    pub(crate) fn get_sym(&self, field: Sym) -> Option<f32> {
        self.values
            .iter()
            .find(|(k, _)| *k == field)
            .map(|(_, v)| *v)
    }
}

/// `GameEngine::ResolveItemClassificationEnum` (names/values for 0..=13; 7 and 12 unused). 14 has no
/// name there: only `ItemEnchantment::Load` sets it (augments), whatever the record says.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Classification {
    Common = 0,
    Magical = 1,
    Rare = 2,
    Epic = 3,
    Legendary = 4,
    Broken = 5,
    Potion = 6,
    Relic = 8,
    Quest = 9,
    Artifact = 10,
    ArtifactFormula = 11,
    Lore = 13,
    Enchantment = 14,
}

impl Classification {
    pub fn name(self) -> &'static str {
        match self {
            Self::Common => "Common",
            Self::Magical => "Magical",
            Self::Rare => "Rare",
            Self::Epic => "Epic",
            Self::Legendary => "Legendary",
            Self::Broken => "Broken",
            Self::Potion => "Potion",
            Self::Relic => "Relic",
            Self::Quest => "Quest",
            Self::Artifact => "Artifact",
            Self::ArtifactFormula => "ArtifactFormula",
            Self::Lore => "Lore",
            Self::Enchantment => "Enchantment",
        }
    }

    pub fn parse(s: &str) -> Classification {
        match s {
            "Magical" => Self::Magical,
            "Rare" => Self::Rare,
            "Epic" => Self::Epic,
            "Legendary" => Self::Legendary,
            "Broken" => Self::Broken,
            "Potion" => Self::Potion,
            "Relic" => Self::Relic,
            "Quest" => Self::Quest,
            "ArtifactFormula" => Self::ArtifactFormula,
            "Artifact" => Self::Artifact,
            "Lore" => Self::Lore,
            _ => Self::Common,
        }
    }

    /// Display colour class (`GameEngine::GetItemColorText` index,
    /// `Item::GetDropClassification`): `self`, or 16/17 for "double rare" (both
    /// affixes Rare; 17 when the base record itself is Rare).
    pub(crate) fn color_index(
        self,
        base: Classification,
        prefix: Option<Classification>,
        suffix: Option<Classification>,
    ) -> u32 {
        if prefix == Some(Self::Rare) && suffix == Some(Self::Rare) {
            16 + (base == Self::Rare) as u32
        } else {
            self as u32
        }
    }

    /// Approximate RGB of the rarity, a stand-in for the UI styles `ItemName*`.
    pub fn rgb(self) -> [f32; 3] {
        match self {
            Self::Common => [1.0, 1.0, 1.0],
            Self::Magical => [1.0, 0.85, 0.2],
            Self::Rare => [0.3, 1.0, 0.3],
            Self::Epic => [0.25, 0.6, 1.0],
            Self::Legendary => [0.7, 0.3, 1.0],
            Self::Broken => [0.6, 0.6, 0.6],
            Self::Relic => [0.0, 0.9, 0.9],
            Self::Quest => [0.9, 0.5, 0.9],
            Self::Potion
            | Self::ArtifactFormula
            | Self::Artifact
            | Self::Lore
            | Self::Enchantment => [0.9, 0.8, 0.6],
        }
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct NameTags {
    pub prefix: &'static str,
    pub quality: &'static str,
    pub style: &'static str,
    pub base: &'static str,
    pub suffix: &'static str,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Requirements {
    pub level: u32,
    pub physique: u32,
    pub cunning: u32,
    pub spirit: u32,
}

#[derive(Clone)]
pub struct ResolvedItem {
    pub item: Item,
    pub class: &'static str,
    pub is_weapon: bool,
    /// The item's classification: the highest of base and affixes (a
    /// component / relic / blueprint / augment class forces its own).
    pub classification: Classification,
    pub base_classification: Classification,
    pub prefix_classification: Option<Classification>,
    pub suffix_classification: Option<Classification>,
    pub item_level: u32,
    pub requirements: Requirements,
    pub name: NameTags,
    pub attrs: Vec<Attr>,
    pub item_set: Option<&'static str>,
    pub bitmap: &'static str,
    pub max_stack: u32,
    /// What the item adds to a profile, summed on first use ([`Self::sums`]).
    pub(crate) sums: ItemMemo,
}

/// The cache slot of a [`ResolvedItem`]'s [`crate::actor::ItemSums`]: `attrs` never change after resolve.
#[derive(Default)]
pub(crate) struct ItemMemo(Once<crate::actor::ItemSums>);

impl Clone for ItemMemo {
    fn clone(&self) -> Self {
        Self(
            self.0
                .get()
                .cloned()
                .map_or_else(Once::new, Once::initialized),
        )
    }
}

pub fn is_equipment_class(class: &str) -> bool {
    class.starts_with("Armor") || class.starts_with("Weapon")
}

pub(crate) fn is_weapon_class(class: &str) -> bool {
    class.starts_with("Weapon")
}

pub const GAME_ITEM_INFO: &str = "records/game/gameiteminfo.dbr";

/// `GameEngine::GetItemMaxStackSize`: `itemMaxStackSize` of [`GAME_ITEM_INFO`] (1000 in stock).
pub fn engine_max_stack(info: Option<&Record>) -> u32 {
    info.and_then(|r| r.i32("itemMaxStackSize"))
        .filter(|m| *m > 0)
        .unwrap_or(1000) as u32
}

/// `Item::GetMaxStackSize`: the record's `maxStackSize` when it is not 0, else `engine`.
/// Equipment, relics (`ItemArtifact`) and the formula classes never stack; components
/// and charms (`ItemRelic` / `ItemCharm`) stack only when complete, else 1; transmuters likewise
/// (`ItemTransmuter::IsComplete`).
pub fn max_stack(rec: &Record, item: &Item, engine: u32) -> u32 {
    let stacks = match rec.class {
        c if is_equipment_class(c) => false,
        "ItemArtifact"
        | "ItemArtifactFormula"
        | "ItemRerollFormula"
        | "ItemRandomSetFormula"
        | "ItemSetFormula"
        | "ItemAscensionFormula" => false,
        // `ItemTransmuter::IsComplete`: a piece holding a captured target (the sandbox capture kind,
        // not ported: none here) or the `removeTransmute` flask.
        "ItemTransmuter" => rec.bool("removeTransmute"),
        "ItemRelic" | "ItemCharm" => super::components::is_complete(rec, item.var1),
        _ => true,
    };
    if !stacks {
        return 1;
    }
    match rec.i32("maxStackSize").unwrap_or(0) {
        0 => engine,
        n => n.max(1) as u32,
    }
}

pub(crate) fn requirement_prefix(class: &str) -> Option<&'static str> {
    Some(match class {
        "ArmorProtective_Head" => "head",
        "ArmorProtective_Chest" => "chest",
        "ArmorProtective_Legs" => "legs",
        "ArmorProtective_Feet" => "feet",
        "ArmorProtective_Hands" => "hands",
        "ArmorProtective_Waist" => "waist",
        "ArmorProtective_Shoulders" => "shoulders",
        "ArmorJewelry_Ring" => "ring",
        "ArmorJewelry_Bracelet" => "bracelet",
        "ArmorJewelry_Amulet" => "amulet",
        "ArmorJewelry_Medal" => "medal",
        "WeaponArmor_Shield" => "shield",
        "WeaponArmor_Offhand" => "offhand",
        "WeaponHunting_Spear" => "spear",
        "WeaponHunting_Ranged1h" => "ranged1h",
        "WeaponHunting_Ranged2h" => "ranged2h",
        "WeaponMagical_Staff" => "staff",
        "WeaponMelee_Sword" => "sword",
        "WeaponMelee_Mace" => "mace",
        "WeaponMelee_Axe" => "axe",
        "WeaponMelee_Scepter" => "scepter",
        "WeaponMelee_Dagger" => "dagger",
        "WeaponMelee_Sword2h"
        | "WeaponMelee_Mace2h"
        | "WeaponMelee_Axe2h"
        | "WeaponMelee_Spear2h" => "melee2h",
        _ => return None,
    })
}

struct Tables<'a> {
    base: &'a Record,
    affixes: [Option<&'a Record>; 3],
}

const AFFIX_SOURCES: [Source; 3] = [Source::Prefix, Source::Suffix, Source::Modifier];

#[derive(Clone, Copy, PartialEq)]
enum DmgKind {
    /// `DamageAttributeAbs*` / `Reflex_*`: (min, max-min) per level.
    Abs,
    /// `DamageAttributeAbsBase_*`: like Abs, `AddJitter`/`ScaleAttribute` are no-ops.
    AbsBase,
    /// `DamageAttributeDur*`: (min, max-min) damage + (min, max-min) duration; only damage jitters.
    Dur,
    /// `DamageAttributeAbsMod*`: modifier per level.
    AbsMod,
    /// `DamageAttributeDurMod*`: modifier + duration modifier.
    DurMod,
    /// `DamageAttribute_Physical` (non-weapons): pairs + `offensivePierceRatio`.
    Physical,
}

fn dmg_kind(class: &str) -> DmgKind {
    if class == "DamageAttribute_Physical" {
        DmgKind::Physical
    } else if class.contains("AbsMod_") {
        DmgKind::AbsMod
    } else if class.contains("DurMod_") {
        DmgKind::DurMod
    } else if class.contains("AbsBase_") {
        DmgKind::AbsBase
    } else if class.contains("Dur_") {
        DmgKind::Dur
    } else {
        DmgKind::Abs
    }
}

/// Classes whose `ScaleAttribute` is a no-op (`DamageAttributeStore::ScaleAttributes` calls it on every
/// attribute; these classes' vtable slot is an empty stub): the crit damage modifier, the damage
/// multipliers, the `Dur_` reductions / fumbles / abilities and the `Abs_` / `Reflex_` status
/// attributes. The `Dur_` ones that scale are the damage types and the speeds.
fn scale_is_noop(class: &str) -> bool {
    let Some(n) = class.strip_prefix("DamageAttribute") else {
        return false;
    };
    match n {
        "AbsMod_CritDamageModifier" | "DurMod_DamageMultiplier" => true,
        "Abs_Disruption" | "Abs_LifeLeech" | "Abs_Confusion" | "Abs_Convert" | "Abs_Fear"
        | "Abs_Taunt" => true,
        _ => {
            n.starts_with("Reflex_")
                || n.strip_prefix("Dur_").is_some_and(|d| {
                    d.contains("Reduction")
                        || d.contains("Fumble")
                        || d.contains("Ability")
                        || d == "DamageMultiplier"
                })
        }
    }
}

#[derive(Clone)]
struct DmgInst {
    kind: DmgKind,
    pairs: Vec<(f32, f32)>,
    pairs2: Vec<(f32, f32)>,
    mods: Vec<f32>,
    mods2: Vec<f32>,
    chance: f32,
    global: bool,
    xor: bool,
    source: Source,
}

/// `(min, max)` arrays → `(min, max(max - min, 0))`, reusing the last max
/// when the max array is shorter (loop in `DamageAttributeAbs::LoadFromTable`).
fn ranges(min: &[f32], max: &[f32]) -> Vec<(f32, f32)> {
    let mut cur = min.first().copied().unwrap_or(0.0);
    min.iter()
        .enumerate()
        .map(|(i, &lo)| {
            if i < max.len() {
                cur = max[i];
            }
            (lo, (cur - lo).max(0.0))
        })
        .collect()
}

fn load_dmg(def: &FieldDef, kind: DmgKind, t: &Record, source: Source) -> Option<DmgInst> {
    let v = |f: Option<&str>| f.map(|f| nonzero_values(t, f)).unwrap_or_default();
    let chance = def
        .chance
        .map(|c| level_value(t, c, 0).unwrap_or(0.0))
        .unwrap_or(0.0);
    let tag = |sfx: &str| {
        let mut buf = [0u8; 64];
        def.global_stem()
            .and_then(|stem| join_key(&mut buf, &[stem, sfx]))
            .is_some_and(|k| t.f32(k).unwrap_or(0.0) != 0.0)
    };
    let (global, xor) = (tag("Global"), tag("XOR"));
    let mut inst = DmgInst {
        kind,
        pairs: Vec::new(),
        pairs2: Vec::new(),
        mods: Vec::new(),
        mods2: Vec::new(),
        chance,
        global,
        xor,
        source,
    };
    match kind {
        DmgKind::Abs | DmgKind::AbsBase => {
            inst.pairs = ranges(&v(def.min), &v(def.max));
            (!inst.pairs.is_empty()).then_some(inst)
        }
        DmgKind::Physical => {
            inst.mods = t.f32s("offensivePierceRatio");
            inst.pairs = ranges(
                &v(Some("offensivePhysicalMin")),
                &v(Some("offensivePhysicalMax")),
            );
            (!inst.pairs.is_empty()).then_some(inst)
        }
        DmgKind::Dur => {
            inst.pairs = ranges(&v(def.min), &v(def.max));
            inst.pairs2 = ranges(&v(def.duration_min), &v(def.duration_max));
            (!inst.pairs.is_empty() && !inst.pairs2.is_empty()).then_some(inst)
        }
        DmgKind::AbsMod => {
            inst.mods = v(def.modifier);
            (!inst.mods.is_empty()).then_some(inst)
        }
        DmgKind::DurMod => {
            inst.mods = v(def.modifier);
            inst.mods2 = v(def.duration_modifier);
            (!inst.mods.is_empty() || !inst.mods2.is_empty()).then_some(inst)
        }
    }
}

impl DmgInst {
    /// `AddJitter(pct, rng)` of each damage class: nothing unless pct > 0, then the
    /// percentage clamped to [0, [`JITTER_CAP`]] (the store's 20 % and the affixes'
    /// `lootRandomizerJitter` alike). `MinJitter` / `MaxJitter` clamp the same way.
    fn add_jitter(&mut self, pct: f32, rng: &mut Roll) {
        if pct <= 0.0 {
            return;
        }
        let pct = pct.clamp(0.0, JITTER_CAP);
        let j = |v: &mut f32, rng: &mut Roll| *v = rng.int(*v, pct, false);
        match self.kind {
            DmgKind::AbsBase => {}
            DmgKind::Abs | DmgKind::Dur => {
                for (a, b) in &mut self.pairs {
                    j(a, rng);
                    j(b, rng);
                }
            }
            DmgKind::Physical => {
                for (a, b) in &mut self.pairs {
                    j(a, rng);
                    j(b, rng);
                }
                for m in &mut self.mods {
                    j(m, rng);
                }
            }
            DmgKind::AbsMod => self.mods.iter_mut().for_each(|m| j(m, rng)),
            DmgKind::DurMod => {
                self.mods.iter_mut().for_each(|m| j(m, rng));
                self.mods2.iter_mut().for_each(|m| j(m, rng));
            }
        }
    }

    /// `MergeDamage` of each class: never for a global one, and only at an equal
    /// chance. Abs / Physical: one (min, range) entry each, added (Physical also adds
    /// the other's pierce ratio when it has exactly one). AbsMod: one modifier each,
    /// added. Dur: one damage entry each and identical duration arrays (one entry); only
    /// the damage adds. DurMod: per array, one entry each adds, an empty one takes the
    /// other's, both empty is fine, anything else refuses.
    fn merge(&mut self, o: &DmgInst) -> bool {
        if self.global || self.chance != o.chance {
            return false;
        }
        let add_pair = |a: &mut (f32, f32), b: (f32, f32)| {
            a.0 += b.0;
            a.1 += b.1;
        };
        match self.kind {
            DmgKind::Abs | DmgKind::AbsBase | DmgKind::Physical => {
                if self.pairs.len() != 1 || o.pairs.len() != 1 {
                    return false;
                }
                add_pair(&mut self.pairs[0], o.pairs[0]);
                if self.kind == DmgKind::Physical && self.mods.len() == 1 {
                    self.mods[0] += o.mods.first().copied().unwrap_or(0.0);
                }
                true
            }
            DmgKind::AbsMod => {
                if self.mods.len() != 1 || o.mods.len() != 1 {
                    return false;
                }
                self.mods[0] += o.mods[0];
                true
            }
            DmgKind::Dur => {
                if self.pairs.len() != 1
                    || o.pairs.len() != 1
                    || self.pairs2.len() != 1
                    || self.pairs2 != o.pairs2
                {
                    return false;
                }
                add_pair(&mut self.pairs[0], o.pairs[0]);
                true
            }
            DmgKind::DurMod => {
                let ok = |a: &[f32], b: &[f32]| (a.len() == 1 && b.len() == 1) || a.is_empty();
                if !ok(&self.mods, &o.mods) || !ok(&self.mods2, &o.mods2) {
                    return false;
                }
                let add = |a: &mut Vec<f32>, b: &[f32]| {
                    if a.len() == 1 && b.len() == 1 {
                        a[0] += b[0];
                    } else if a.is_empty() {
                        a.extend_from_slice(b);
                    }
                };
                add(&mut self.mods, &o.mods);
                add(&mut self.mods2, &o.mods2);
                true
            }
        }
    }

    fn scale(&mut self, pct: f32) {
        if pct == 0.0 {
            return;
        }
        match self.kind {
            DmgKind::AbsBase => {}
            DmgKind::Abs | DmgKind::Dur | DmgKind::Physical => {
                self.pairs.iter_mut().for_each(|p| p.0 = scale(p.0, pct))
            }
            DmgKind::AbsMod => self.mods.iter_mut().for_each(|m| *m = scale(*m, pct)),
            DmgKind::DurMod => {
                self.mods.iter_mut().for_each(|m| *m = scale(*m, pct));
                self.mods2.iter_mut().for_each(|m| *m = scale(*m, pct));
            }
        }
    }

    fn to_attr(
        &self,
        store: StoreKind,
        class: &'static str,
        def: &FieldDef,
        global_chance: Option<f32>,
    ) -> Attr {
        let s = syms(def);
        let mut values = ArrayVec::new();
        let mut push = |f: Option<Sym>, v: Option<f32>| {
            if let (Some(f), Some(v)) = (f, v) {
                values.push((f, v));
            }
        };
        let (min_f, max_f) = if self.kind == DmgKind::Physical {
            (
                Some(stat!("offensivePhysicalMin")),
                Some(stat!("offensivePhysicalMax")),
            )
        } else {
            (s.min, s.max)
        };
        push(min_f, self.pairs.first().map(|p| p.0));
        push(max_f, self.pairs.first().map(|p| p.0 + p.1));
        push(s.duration_min, self.pairs2.first().map(|p| p.0));
        push(s.duration_max, self.pairs2.first().map(|p| p.0 + p.1));
        match self.kind {
            DmgKind::Physical => push(
                Some(stat!("offensivePierceRatio")),
                self.mods.first().copied(),
            ),
            _ => push(s.modifier, self.mods.first().copied()),
        }
        push(s.duration_modifier, self.mods2.first().copied());
        if self.chance != 0.0 {
            push(s.chance, Some(self.chance));
        }
        Attr {
            store,
            class,
            source: self.source,
            values,
            global: global_chance.filter(|_| self.global).map(|chance| Global {
                chance,
                xor: self.xor,
            }),
            conv: None,
        }
    }
}

fn create_dmg(
    class: &'static str,
    jitter: bool,
    t: &Tables,
    store_pct: f32,
    rng: &mut Roll,
) -> Vec<DmgInst> {
    let Some(def) = class_def(class) else {
        return Vec::new();
    };
    let kind = dmg_kind(class);
    let mut slots: [Option<DmgInst>; 4] = Default::default();
    if let Some(mut b) = load_dmg(def, kind, t.base, Source::Base) {
        b.add_jitter(if jitter { store_pct } else { 0.0 }, rng);
        slots[0] = Some(b);
    }
    for (i, a) in t.affixes.iter().enumerate() {
        let Some(a) = a else { continue };
        if let Some(mut x) = load_dmg(def, kind, a, AFFIX_SOURCES[i]) {
            x.add_jitter(a.f32("lootRandomizerJitter").unwrap_or(0.0), rng);
            slots[i + 1] = Some(x);
        }
    }
    merge_slots(&mut slots, |a, b| a.merge(b));
    slots.into_iter().flatten().collect()
}

/// Pairwise merges in the engine's order: (0,1) (0,2) (0,3) (1,2) (1,3) (2,3).
fn merge_slots<T>(slots: &mut [Option<T>; 4], mut f: impl FnMut(&mut T, &T) -> bool) {
    for i in 0..4 {
        for j in i + 1..4 {
            let (lo, hi) = slots.split_at_mut(j);
            if let (Some(a), Some(b)) = (lo[i].as_mut(), hi[0].as_ref())
                && f(a, b)
            {
                hi[0] = None;
            }
        }
    }
}

#[derive(Clone)]
struct DefInst {
    values: Vec<f32>,
    chance: f32,
    source: Source,
}

/// `DefenseAttribute_Typical` creators: base jitter with the store's 20 % when passed,
/// affixes with their `lootRandomizerJitter`, both only when pct > 0 and clamped to
/// [0, 50] (`DefenseAttribute_Typical::AddJitter`).
fn create_def(
    class: &'static str,
    jitter: bool,
    t: &Tables,
    store_pct: f32,
    rng: &mut Roll,
) -> Vec<(DefInst, &'static FieldDef)> {
    let Some(def) = class_def(class) else {
        return Vec::new();
    };
    let Some(field) = def.value else {
        return Vec::new();
    };
    let load = |r: &Record, source| {
        let values = nonzero_values(r, field);
        let chance = def
            .chance
            .map(|c| level_value(r, c, 0).unwrap_or(0.0))
            .unwrap_or(0.0);
        (!values.is_empty()).then_some(DefInst {
            values,
            chance,
            source,
        })
    };
    let jit = |d: &mut DefInst, pct: f32, rng: &mut Roll| {
        if pct > 0.0 {
            let pct = pct.clamp(0.0, JITTER_CAP);
            d.values
                .iter_mut()
                .for_each(|v| *v = rng.int(*v, pct, false));
        }
    };
    let mut slots: [Option<DefInst>; 4] = Default::default();
    if let Some(mut b) = load(t.base, Source::Base) {
        jit(&mut b, if jitter { store_pct } else { 0.0 }, rng);
        slots[0] = Some(b);
    }
    for (i, a) in t.affixes.iter().enumerate() {
        let Some(a) = a else { continue };
        if let Some(mut x) = load(a, AFFIX_SOURCES[i]) {
            jit(&mut x, a.f32("lootRandomizerJitter").unwrap_or(0.0), rng);
            slots[i + 1] = Some(x);
        }
    }
    // `DefenseAttribute_Typical::MergeDefense`: equal chance and exactly one value in
    // the other → added to this one's first value (this one's length is not checked).
    merge_slots(&mut slots, |a, b| {
        if a.chance == b.chance && !a.values.is_empty() && b.values.len() == 1 {
            a.values[0] += b.values[0];
            true
        } else {
            false
        }
    });
    slots.into_iter().flatten().map(|d| (d, def)).collect()
}

pub fn resolve(db: &Database, item: &Item) -> Option<ResolvedItem> {
    let base = db.get(&item.base_name)?;
    Some(resolve_records(
        db,
        item,
        base,
        db.get(&item.prefix_name),
        db.get(&item.suffix_name),
        db.get(&item.modifier_name),
    ))
}

/// The `_Min` / `_Max` attribute sets of an equipment item: every jitter replaced by
/// its bound ([`Roll::Bound`]). Entry `i` pairs with `ResolvedItem::attrs[i]`.
#[derive(Clone)]
pub struct AttrBounds {
    pub min: Vec<Attr>,
    pub max: Vec<Attr>,
}

pub(crate) fn attr_bounds(db: &Database, item: &Item) -> Option<AttrBounds> {
    let base = db.get(&item.base_name)?;
    if !is_equipment_class(base.class) {
        return None;
    }
    let t = Tables {
        base,
        affixes: [
            db.get(&item.prefix_name),
            db.get(&item.suffix_name),
            db.get(&item.modifier_name),
        ],
    };
    let is_weapon = is_weapon_class(base.class);
    let set = |max| {
        let mut out = Vec::new();
        build_attrs(&t, is_weapon, false, &mut Roll::Bound { max }, &mut out);
        out
    };
    Some(AttrBounds {
        min: set(false),
        max: set(true),
    })
}

pub(crate) fn resolve_records(
    db: &Database,
    item: &Item,
    base: &Record,
    prefix: Option<&Record>,
    suffix: Option<&Record>,
    modifier: Option<&Record>,
) -> ResolvedItem {
    let class = base.class;
    let is_weapon = is_weapon_class(class);
    // `ItemArtifact::InitializeItem`: a relic loads only its own table (and the
    // completion bonus below); saved prefix / suffix / modifier names never apply.
    let affixes = if class == "ItemArtifact" {
        [None, None, None]
    } else {
        [prefix, suffix, modifier]
    };
    let t = Tables { base, affixes };
    let mut attrs = Vec::new();
    // Relics (`ItemArtifact`) roll their own attributes like equipment
    // (`InitializeItem` seeds an `AttributePak` from the item seed).
    if is_equipment_class(class) || class == "ItemArtifact" {
        let relic = class == "ItemArtifact";
        build_attrs(
            &t,
            is_weapon,
            relic,
            &mut Roll::Seeded(&mut item_stream(item.seed)),
            &mut attrs,
        );
    } else {
        // Components (`ItemRelic`), augments, potions...: plain record values;
        // their `InitializeItem` never touches the seed.
        attrs.extend(record_attrs(base, Source::Base));
    }
    // Component, completion bonus, augment, ascendant affix: record values, except a
    // relic's completion bonus, which rolls its own `lootRandomizerJitter` on a fresh
    // stream from the relic's seed (`AttributePak::LoadFromDatabase(bonus, seed, true)`).
    // Equipment's `relic_bonus` builds no attributes (`AddRelic` only stores it); the
    // ascendant affix loads through `AttributePak::LoadFromTable` (no RNG).
    // `ItemArtifact::InitializeItem` gives a relic saved without a completion bonus one from its seed.
    let rolled = (class == "ItemArtifact" && item.relic_bonus.is_empty())
        .then(|| super::components::seed_bonus(db, base, item.seed).into());
    let relic_bonus = rolled.unwrap_or(item.relic_bonus);
    for (name, src) in [
        (item.relic_name, Source::Relic),
        (relic_bonus, Source::RelicBonus),
        (item.augment_name, Source::Augment),
        (item.ascendant_name, Source::Ascendant),
    ] {
        if src == Source::RelicBonus && class != "ItemArtifact" {
            continue;
        }
        let Some(r) = db.get(name.as_str()) else {
            continue;
        };
        if src == Source::RelicBonus && r.f32("lootRandomizerJitter").unwrap_or(0.0) > 0.0 {
            let seed = item.seed;
            let empty = Record::new("", "", Vec::new());
            let t = Tables {
                base: &empty,
                affixes: [Some(r), None, None],
            };
            let mut bonus = Vec::new();
            build_attrs(
                &t,
                false,
                true,
                &mut Roll::Seeded(&mut item_stream(seed)),
                &mut bonus,
            );
            for b in &mut bonus {
                b.source = src;
            }
            attrs.extend(bonus);
            continue;
        }
        let from = attrs.len();
        attrs.extend(record_attrs(r, src));
        fill_max(&mut attrs[from..]);
        if matches!(src, Source::Relic | Source::Augment | Source::Ascendant) {
            attrs.extend(pak_conversions(r, src));
        }
    }

    let cls_of = |r: Option<&Record>| {
        r.map(|r| Classification::parse(r.str("itemClassification").unwrap_or("")))
    };
    let base_classification = Classification::parse(base.str("itemClassification").unwrap_or(""));
    let mut classification = base_classification;
    let (pc, sc) = (cls_of(prefix), cls_of(suffix));
    for c in [pc, sc].into_iter().flatten() {
        classification = classification.max(c);
    }
    // The class forces its own classification, whatever the record says:
    // `ItemRelic::Load` 8, `ItemArtifact::Load` 10, `ItemArtifactFormula::Load` 11,
    // `ItemNote::Load` 13, `ItemEnchantment::Load` 14.
    classification = match class {
        "ItemRelic" => Classification::Relic,
        "ItemArtifact" => Classification::Artifact,
        "ItemArtifactFormula" => Classification::ArtifactFormula,
        "ItemNote" => Classification::Lore,
        "ItemEnchantment" => Classification::Enchantment,
        _ => classification,
    };
    let name = NameTags {
        prefix: prefix
            .filter(|_| !base.bool("hidePrefixName"))
            .map(|r| r.str("lootRandomizerName").unwrap_or(""))
            .unwrap_or_default(),
        quality: base.str("itemQualityTag").unwrap_or(""),
        style: base.str("itemStyleTag").unwrap_or(""),
        // `Item::GetGameDescription`: a non-equipment item without `itemNameTag` is
        // named by its record's `description`.
        base: match base.str("itemNameTag").unwrap_or("") {
            "" if !is_equipment_class(class) => base.str("description").unwrap_or(""),
            tag => tag,
        },
        suffix: suffix
            .filter(|_| !base.bool("hideSuffixName"))
            .map(|r| r.str("lootRandomizerName").unwrap_or(""))
            .unwrap_or_default(),
    };
    let item_level = base.i32("itemLevel").unwrap_or(0).max(0) as u32;
    let mut out = ResolvedItem {
        item: {
            let mut it = item.clone();
            if let Some(bonus) = rolled {
                it.relic_bonus = bonus;
            }
            it
        },
        class,
        is_weapon,
        classification,
        base_classification,
        prefix_classification: pc,
        suffix_classification: sc,
        item_level,
        requirements: Requirements::default(),
        name,
        attrs,
        item_set: base.str("itemSetName"),
        // Components (`ItemRelic`) have no `bitmap`: `relicBitmap` when complete,
        // `shardBitmap` while partial (`ItemRelic::GetBitmap`).
        bitmap: {
            let b = base.str("bitmap").unwrap_or("");
            let art = base.str("artifactBitmap").unwrap_or("");
            let formula = base.str("artifactFormulaBitmapName").unwrap_or("");
            if base.class == "ItemNote" {
                // `ItemNote::GetBitmap`: `noteBitmap`.
                base.str("noteBitmap").unwrap_or("")
            } else if !b.is_empty() {
                b
            } else if !formula.is_empty() {
                // `ItemArtifactFormula::Load`: `artifactFormulaBitmapName`.
                formula
            } else if !art.is_empty() {
                // `ItemArtifact::Load`: `artifactBitmap`.
                art
            } else {
                let need = base.i32("completedRelicLevel").unwrap_or(0).max(1) as u32;
                let complete = item.var1.max(1) >= need;
                let (k, other) = if complete {
                    ("relicBitmap", "shardBitmap")
                } else {
                    ("shardBitmap", "relicBitmap")
                };
                let b = base.str(k).unwrap_or("");
                if b.is_empty() {
                    base.str(other).unwrap_or("")
                } else {
                    b
                }
            }
        },
        max_stack: max_stack(base, item, engine_max_stack(db.get(GAME_ITEM_INFO))),
        sums: ItemMemo::default(),
    };
    out.requirements = requirements(db, item, &out, base, prefix, suffix);
    out
}

/// The creator order of an `AttributePak` that loads a relic (`ItemArtifact::InitializeItem` and its completion
/// bonus): `AttributePak::LoadFromTable` runs the `_Skill` stores, not the `_Equipment` ones, so against
/// [`EQUIPMENT_ORDER`] it adds `characterPercentHealIncreaseModifier` (after the heal increase),
/// `DamageAttributeAbs_Taunt`, `DamageAttributeReflex_Trap`, `DamageAttributeAbsMod_Trap` and
/// `DefenseAttributeAbs_ManaBurnRatio` (each at its place of the store's load order), and its
/// `CharAttributeStore_SkillPenaltyReduction` creates the mana limit reserve attributes without jittering them
/// (the order `PetBonus::Load` draws in, [`super::pet_bonus`]).
static RELIC_ORDER: LazyLock<Vec<(StoreKind, Creator)>> = LazyLock::new(|| {
    let mut order = Vec::with_capacity(EQUIPMENT_ORDER.len() + 5);
    for &(store, c) in EQUIPMENT_ORDER {
        match c {
            Creator::Char { field, .. } if field.starts_with("characterManaLimitReserve") => {
                order.push((
                    store,
                    Creator::Char {
                        field,
                        jitter: false,
                    },
                ));
            }
            _ => order.push((store, c)),
        }
        let added = match c {
            Creator::Char {
                field: "characterHealIncreasePercent",
                ..
            } => Creator::Char {
                field: "characterPercentHealIncreaseModifier",
                jitter: true,
            },
            Creator::Class {
                class: "DamageAttributeAbs_Disruption",
                ..
            } => Creator::Class {
                class: "DamageAttributeAbs_Taunt",
                jitter: true,
            },
            Creator::Class {
                class: "DamageAttributeAbs_Confusion",
                ..
            } => Creator::Class {
                class: "DamageAttributeReflex_Trap",
                jitter: true,
            },
            Creator::Class {
                class: "DamageAttributeAbsMod_Sleep",
                ..
            } => Creator::Class {
                class: "DamageAttributeAbsMod_Trap",
                jitter: true,
            },
            Creator::Class {
                class: "DefenseAttributeMisc_ReflectModifier",
                ..
            } => Creator::Class {
                class: "DefenseAttributeAbs_ManaBurnRatio",
                jitter: true,
            },
            _ => continue,
        };
        order.push((store, added));
    }
    order
});

/// Per record and creator order, bit `i` set when the record gives maskable creator `i` ([`gives`]) something. A
/// maskable creator draws and adds nothing unless a record of the item gives it something, so [`build_attrs`]
/// skips creators no record's bit sets. Baked once per record.
type Mask = [u64; MASK_WORDS];
const MASK_WORDS: usize = 6;
static EQUIP_MASKS: gd_formats::arz::Side<Mask> = gd_formats::arz::Side::new();
static RELIC_MASKS: gd_formats::arz::Side<Mask> = gd_formats::arz::Side::new();

/// Whether `rec` gives the creator something (as base or affix); `None`: the creator always runs. `Char` /
/// `Skill`: a base array [`nonzero_values`] keeps, or a nonzero first value (the affix read). A damage /
/// retaliation class: [`load_dmg`] loads an instance. A defence class: its value field keeps a value.
fn gives(rec: &Record, store: StoreKind, mut c: &Creator) -> Option<bool> {
    loop {
        match c {
            Creator::WeaponOnly(inner) | Creator::NonWeaponOnly(inner) => c = inner,
            Creator::Char { field, .. } | Creator::Skill { field } => {
                return Some(
                    !nonzero_values(rec, field).is_empty() || rec.f32(field).unwrap_or(0.0) != 0.0,
                );
            }
            Creator::Class { class, .. } => {
                return match store {
                    StoreKind::Damage | StoreKind::Retaliation => {
                        Some(class_def(class).is_some_and(|d| {
                            load_dmg(d, dmg_kind(class), rec, Source::Base).is_some()
                        }))
                    }
                    StoreKind::Defense => Some(
                        class_def(class)
                            .and_then(|d| d.value)
                            .is_some_and(|f| !nonzero_values(rec, f).is_empty()),
                    ),
                    _ => None,
                };
            }
            _ => return None,
        }
    }
}

/// `rec`'s [`Mask`] over `order`; every bit for a record without a cache slot.
fn mask_of(rec: &Record, order: &[(StoreKind, Creator)], relic: bool) -> Mask {
    debug_assert!(order.len() <= MASK_WORDS * 64);
    let side = if relic { &RELIC_MASKS } else { &EQUIP_MASKS };
    side.get(rec, || {
        let mut m = [0u64; MASK_WORDS];
        for (i, (store, c)) in order.iter().enumerate() {
            if gives(rec, *store, c) == Some(true) {
                m[i / 64] |= 1 << (i % 64);
            }
        }
        m
    })
    .copied()
    .unwrap_or([u64::MAX; MASK_WORDS])
}

/// The creators [`gives`] decides, per order: bit `i` set when creator `i` may be skipped.
fn maskable(order: &[(StoreKind, Creator)], relic: bool) -> &'static Mask {
    static EQUIP: Once<Mask> = Once::new();
    static RELIC: Once<Mask> = Once::new();
    (if relic { &RELIC } else { &EQUIP }).call_once(|| {
        let empty = Record::new("", "", Vec::new());
        let mut m = [0u64; MASK_WORDS];
        for (i, (store, c)) in order.iter().enumerate() {
            if gives(&empty, *store, c).is_some() {
                m[i / 64] |= 1 << (i % 64);
            }
        }
        m
    })
}

/// `relic`: the stores of an `AttributePak` (`ItemArtifact` and its completion
/// bonus, [`RELIC_ORDER`]) rather than of `ItemEquipment`; the skill base jitter's place differs too.
fn build_attrs(t: &Tables, is_weapon: bool, relic: bool, rng: &mut Roll, attrs: &mut Vec<Attr>) {
    // The equipment stores pass 20 %; the `_Min` / `_Max` stores pass 0, so their
    // `Load` falls back to the base record's `lootRandomizerJitter`, default 20
    // (`CharAttributeStore_Min::Load` and siblings: `GetFloat(.., 20.0)`).
    // A relic's pak jitters through `AddJitter`, which clamps the percentage to [0, 50].
    let affix_pct = |a: &Record| {
        let p = a.f32("lootRandomizerJitter").unwrap_or(0.0);
        if relic { p.clamp(0.0, JITTER_CAP) } else { p }
    };
    let store_pct = if rng.seeded() {
        STORE_JITTER
    } else {
        level_value(t.base, "lootRandomizerJitter", 0).unwrap_or(STORE_JITTER)
    };
    let mut damage: Vec<(DmgInst, &'static str)> = Vec::new();
    // Equipment skill attributes whose base array still takes the store's
    // `AddJitter(20)`: (index in `attrs`, base array, affix parts).
    let mut skill_pending: Vec<(usize, Vec<f32>, [f32; 3])> = Vec::new();
    let order: &[(StoreKind, Creator)] = if relic { &RELIC_ORDER } else { EQUIPMENT_ORDER };
    let mut given = mask_of(t.base, order, relic);
    for a in t.affixes.iter().flatten() {
        let m = mask_of(a, order, relic);
        for (g, w) in given.iter_mut().zip(m) {
            *g |= w;
        }
    }
    let skippable = maskable(order, relic);
    for (i, (store, creator)) in order.iter().enumerate() {
        let bit = 1 << (i % 64);
        if given[i / 64] & bit == 0 && skippable[i / 64] & bit != 0 {
            continue;
        }
        let mut c = creator;
        loop {
            match c {
                Creator::WeaponOnly(inner) if is_weapon => c = inner,
                Creator::NonWeaponOnly(inner) if !is_weapon => c = inner,
                _ => break,
            }
        }
        match (*store, c) {
            (_, Creator::WeaponOnly(_) | Creator::NonWeaponOnly(_)) => {}
            (StoreKind::Char, Creator::BaseAttackSpeed) => {
                // `CharAttributeVal_BaseAttackSpeed`: only the modifier table loads, no jitter.
                let f = "characterBaseAttackSpeed";
                let base = nonzero_values(t.base, f);
                let m = t.affixes[2].map_or(0.0, |r| r.f32(f).unwrap_or(0.0));
                let v = base.first().copied().unwrap_or(0.0) + m;
                attrs.push(Attr {
                    global: None,
                    store: StoreKind::Char,
                    class: "CharAttributeVal_BaseAttackSpeed",
                    source: Source::Base,
                    values: vals([(Sym::new(f), v)]),
                    conv: None,
                });
            }
            (StoreKind::Char, Creator::Char { field, jitter }) => {
                // `CharAttributeStore::CreateAttribute`: affixes load (and jitter with their
                // `lootRandomizerJitter` if the store passed a percentage) before the base
                // array is jittered.
                let mut base = nonzero_values(t.base, field);
                let mut parts = [0.0f32; 3];
                for (i, a) in t.affixes.iter().enumerate() {
                    if let Some(a) = a {
                        let v = a.f32(field).unwrap_or(0.0);
                        // `_Min` / `_Max`: gated by the store percentage, the affix's own
                        // one applied (`CharAttribute::LoadPrefixTableMin`).
                        parts[i] = if *jitter && store_pct > 0.0 {
                            rng.int(v, affix_pct(a), true)
                        } else {
                            v
                        };
                    }
                }
                if base.is_empty() && parts == [0.0; 3] {
                    continue;
                }
                if *jitter && store_pct > 0.0 {
                    let pct = store_pct.clamp(0.0, JITTER_CAP);
                    base.iter_mut().for_each(|b| *b = rng.int(*b, pct, true));
                }
                let v = base.first().copied().unwrap_or(0.0) + parts[0] + parts[1] + parts[2];
                attrs.push(Attr {
                    global: None,
                    store: StoreKind::Char,
                    class: "CharAttribute",
                    source: Source::Base,
                    values: vals([(Sym::new(field), v)]),
                    conv: None,
                });
            }
            (StoreKind::Skill, Creator::Skill { field }) => {
                let mut base = nonzero_values(t.base, field);
                let mut parts = [0.0f32; 3];
                for (i, a) in t.affixes.iter().enumerate() {
                    if let Some(a) = a {
                        parts[i] = rng.skill(a.f32(field).unwrap_or(0.0), affix_pct(a));
                    }
                }
                if base.is_empty() && parts == [0.0; 3] {
                    continue;
                }
                // The base array takes the store's `AddJitter(20)` (`SkillAttribute::AddJitter`;
                // affix parts untouched). Equipment: in `ItemEquipment::InitializeItem` after
                // every store loaded and the damage scale ran, so its draws come last on the
                // item stream. A relic: in place at the end of `SkillAttributeStore_Skill::Load`,
                // before the damage store.
                let pct = STORE_JITTER.clamp(0.0, JITTER_CAP);
                if relic || !rng.seeded() {
                    base.iter_mut().for_each(|b| *b = rng.skill(*b, pct));
                } else {
                    skill_pending.push((attrs.len(), base.clone(), parts));
                }
                let v = base.first().copied().unwrap_or(0.0) + parts[0] + parts[1] + parts[2];
                attrs.push(Attr {
                    global: None,
                    store: StoreKind::Skill,
                    class: "SkillAttribute",
                    source: Source::Base,
                    values: vals([(Sym::new(field), v)]),
                    conv: None,
                });
            }
            (StoreKind::Damage, Creator::BasePhysical) => {
                let min = t.base.f32("offensivePhysicalMin").unwrap_or(0.0);
                let max = t.base.f32("offensivePhysicalMax").unwrap_or(0.0);
                let range = (max - min).max(0.0);
                attrs.push(Attr {
                    global: None,
                    store: StoreKind::Damage,
                    class: "DamageAttribute_BasePhysical",
                    source: Source::Base,
                    values: vals([
                        (stat!("offensivePhysicalMin"), min),
                        (stat!("offensivePhysicalMax"), min + range),
                        (
                            stat!("offensivePierceRatioMin"),
                            t.base.f32("offensivePierceRatioMin").unwrap_or(0.0),
                        ),
                    ]),
                    conv: None,
                });
            }
            (StoreKind::Damage | StoreKind::Retaliation, Creator::Class { class, jitter }) => {
                let insts = create_dmg(class, *jitter, t, store_pct, rng);
                if *store == StoreKind::Damage {
                    damage.extend(insts.into_iter().map(|d| (d, *class)));
                } else if let Some(def) = class_def(class) {
                    // PORT: a global retaliation attribute counts on its own.
                    attrs.extend(
                        insts
                            .iter()
                            .map(|d| d.to_attr(StoreKind::Retaliation, class, def, None)),
                    );
                }
            }
            (StoreKind::Defense, Creator::Armor) => attrs.push(armor(t, store_pct, rng)),
            (StoreKind::Defense, Creator::Class { class, jitter }) => {
                for (d, def) in create_def(class, *jitter, t, store_pct, rng) {
                    let s = syms(def);
                    let mut values =
                        vals([(s.value.unwrap(), d.values.first().copied().unwrap_or(0.0))]);
                    if let (Some(c), true) = (s.chance, d.chance != 0.0) {
                        values.push((c, d.chance));
                    }
                    attrs.push(Attr {
                        store: StoreKind::Defense,
                        class,
                        source: d.source,
                        values,
                        global: None,
                        conv: None,
                    });
                }
            }
            (StoreKind::Conversion, Creator::Conversion) => attrs.extend(conversions(t, rng)),
            _ => debug_assert!(false),
        }
    }
    // Damage scale (`InitializeItem`: prefix + suffix `lootRandomizerScale` + base
    // `attributeScalePercent`; damage store only).
    let pct = t.affixes[0].map_or(0.0, |r| r.f32("lootRandomizerScale").unwrap_or(0.0))
        + t.affixes[1].map_or(0.0, |r| r.f32("lootRandomizerScale").unwrap_or(0.0));
    let pct = pct + t.base.f32("attributeScalePercent").unwrap_or(0.0);
    let global_chance = t
        .affixes
        .iter()
        .rev()
        .flatten()
        .map(|a| a.f32("offensiveGlobalChance").unwrap_or(0.0))
        .find(|c| *c > 0.0)
        .unwrap_or_else(|| {
            t.base
                .f32s_iter("offensiveGlobalChance")
                .next()
                .unwrap_or(0.0)
        });
    for (d, class) in &mut damage {
        if pct != 0.0 && !scale_is_noop(class) {
            d.scale(pct);
        }
        if let Some(def) = class_def(class) {
            attrs.push(d.to_attr(StoreKind::Damage, class, def, Some(global_chance)));
        }
    }
    // The equipment skill store's `AddJitter(20)`, last.
    let skill_pct = STORE_JITTER.clamp(0.0, JITTER_CAP);
    for (i, mut base, parts) in skill_pending {
        base.iter_mut().for_each(|b| *b = rng.skill(*b, skill_pct));
        attrs[i].values[0].1 =
            base.first().copied().unwrap_or(0.0) + parts[0] + parts[1] + parts[2];
    }
}

/// `DefenseAttribute_BaseProtectionAbsorption`: base
/// `defensiveProtection`/`defensiveBonusProtection` arrays are not jittered;
/// the affix values are, at the store percentage clamped to [0, 50], in the
/// order prefix/suffix/modifier protection, then the three bonus values.
fn armor(t: &Tables, store_pct: f32, rng: &mut Roll) -> Attr {
    let first = |k: &str| t.base.f32s_iter(k).next().unwrap_or(0.0);
    let (base_p, base_b) = (
        first("defensiveProtection"),
        first("defensiveBonusProtection"),
    );
    let mut ap = [0.0f32; 6];
    for (i, a) in t.affixes.iter().enumerate() {
        if let Some(a) = a {
            ap[i] = a.f32("defensiveProtection").unwrap_or(0.0);
            ap[i + 3] = a.f32("defensiveBonusProtection").unwrap_or(0.0);
        }
    }
    let pct = store_pct.clamp(0.0, JITTER_CAP);
    for v in &mut ap {
        if *v > 0.0 {
            *v = rng.int(*v, pct, false);
        }
    }
    Attr {
        global: None,
        store: StoreKind::Defense,
        class: "DefenseAttribute_BaseProtectionAbsorption",
        source: Source::Base,
        values: vals([
            (stat!("defensiveProtection"), base_p),
            (
                stat!("defensiveBonusProtection"),
                // `DefenseAttribute_BaseProtectionAbsorption::CreateText`'s sum order.
                (((ap[1] + ap[0]) + ap[2]) + base_b + ap[3] + ap[4]) + ap[5],
            ),
        ]),
        conv: None,
    }
}

/// Conversion store (`ConversionAttributeStore::Load`: base 1, base 2 at 20%,
/// then per affix 1, 2 at its `lootRandomizerJitter`).
fn conversions(t: &Tables, rng: &mut Roll) -> Vec<Attr> {
    let mut out = Vec::new();
    let tables = [Some(t.base), t.affixes[0], t.affixes[1], t.affixes[2]];
    let sources = [
        Source::Base,
        Source::Prefix,
        Source::Suffix,
        Source::Modifier,
    ];
    for (k, tab) in tables.iter().enumerate() {
        let Some(tab) = tab else { continue };
        let pct = if k == 0 {
            STORE_JITTER
        } else {
            tab.f32("lootRandomizerJitter").unwrap_or(0.0)
        };
        for [pct_f, in_f, out_f] in CONVERSION_FIELDS {
            let pcts = nonzero_values(tab, pct_f);
            let in_t = tab.str(in_f).unwrap_or("");
            if pcts.is_empty() || in_t.is_empty() {
                continue;
            }
            let mut v = pcts[0];
            if pct > 0.0 {
                v = rng.continuous(v, pct);
                for _ in 1..pcts.len() {
                    rng.skip();
                }
            }
            out.push(Attr {
                global: None,
                store: StoreKind::Conversion,
                class: "ConversionAttribute",
                source: sources[k],
                values: vals([(Sym::new(pct_f), v)]),
                conv: Some(ConvTypes {
                    from: in_t,
                    to: tab.str(out_f).unwrap_or(""),
                }),
            });
        }
    }
    out
}

/// A component's, augment's or completion bonus's min-only flat damage or DoT is a range of its minimum: the store keeps
/// (min, max(max - min, 0)) per attribute (`DamageAttributeAbs::LoadFromTable`, `DamageAttributeDur::LoadFromTable`), so an
/// absent maximum reads as the minimum before anything is summed (as [`crate::actor`] does for records).
fn fill_max(attrs: &mut [Attr]) {
    for a in attrs {
        let Some(d) = class_def(a.class) else {
            continue;
        };
        let s = syms(d);
        for (lo, hi) in [(s.min, s.max), (s.duration_min, s.duration_max)] {
            let (Some(lo), Some(hi)) = (lo, hi) else {
                continue;
            };
            let Some(min) = a.get_sym(lo).filter(|m| *m > 0.0) else {
                continue;
            };
            match a.values.iter_mut().find(|(k, _)| *k == hi) {
                Some((_, v)) => *v = v.max(min),
                None => a.values.push((hi, min)),
            }
        }
    }
}

/// A record's two conversions' `[percentage, in type, out type]` fields.
pub(crate) const CONVERSION_FIELDS: [[&str; 3]; 2] = [
    [
        "conversionPercentage",
        "conversionInType",
        "conversionOutType",
    ],
    [
        "conversionPercentage2",
        "conversionInType2",
        "conversionOutType2",
    ],
];

/// The conversions of a component, augment or ascendant affix (`ItemRelic`, `ItemEnchantment`, `AttributePak`
/// `GetConversionAttributes`: the object's own `ConversionAttributeStore`, read from its record at the object's
/// level, unjittered). `ItemEquipment::GetConversionAttributes` collects them after its own store.
fn pak_conversions(r: &Record, source: Source) -> Vec<Attr> {
    let mut out = Vec::new();
    for [pct_f, in_f, out_f] in CONVERSION_FIELDS {
        let in_t = r.str(in_f).unwrap_or("");
        let pct = r.f32(pct_f).unwrap_or(0.0);
        if in_t.is_empty() || pct == 0.0 {
            continue;
        }
        out.push(Attr {
            global: None,
            store: StoreKind::Conversion,
            class: "ConversionAttribute",
            source,
            values: vals([(Sym::new(pct_f), pct)]),
            conv: Some(ConvTypes {
                from: in_t,
                to: r.str(out_f).unwrap_or(""),
            }),
        });
    }
    out
}

/// Every catalogued attribute field of a record at level index 0, unjittered
/// (relics, components, augments, set bonuses at a given index).
pub(crate) fn record_attrs(r: &Record, source: Source) -> Vec<Attr> {
    record_attrs_at(r, source, 0)
}

pub fn record_attrs_at(r: &Record, source: Source, level_index: usize) -> Vec<Attr> {
    let mut out = Vec::new();
    for def in FIELDS {
        let s = syms(def);
        let mut values = ArrayVec::new();
        for (f, sym) in def.fields().zip(s.fields()) {
            if let Some(x) = level_value(r, f, level_index)
                && x != 0.0
            {
                values.push((sym, x));
            }
        }
        // Values as written (a max stays a max, not the stores' range); a chance alone is no attribute.
        if !values.is_empty() && !values.iter().all(|(k, _)| Some(*k) == s.chance) {
            let store = match def.family {
                AttrFamily::CharacterValue
                | AttrFamily::CharacterModifier
                | AttrFamily::CharacterMultiplier => StoreKind::Char,
                AttrFamily::SkillValue | AttrFamily::SkillModifier => StoreKind::Skill,
                AttrFamily::Retaliation
                | AttrFamily::RetaliationModifier
                | AttrFamily::RetaliationDuration
                | AttrFamily::RetaliationDurationModifier
                | AttrFamily::RetaliationCrowdControl => StoreKind::Retaliation,
                AttrFamily::Defense
                | AttrFamily::DefenseModifier
                | AttrFamily::DefenseDuration
                | AttrFamily::DefenseDurationModifier
                | AttrFamily::DefenseMaxResist
                | AttrFamily::DefenseMisc
                | AttrFamily::Armor => StoreKind::Defense,
                _ => StoreKind::Damage,
            };
            // Avoid double counting the shared weapon/skill physical fields.
            if def.class == "DamageAttribute_BasePhysical" {
                continue;
            }
            let at = |f: &str| level_value(r, f, level_index).unwrap_or(0.0);
            let tag = |sfx: &str| {
                let mut buf = [0u8; 64];
                def.global_stem()
                    .and_then(|stem| join_key(&mut buf, &[stem, sfx]))
                    .is_some_and(|k| at(k) != 0.0)
            };
            let global = (store == StoreKind::Damage && tag("Global")).then(|| Global {
                chance: at("offensiveGlobalChance"),
                xor: tag("XOR"),
            });
            out.push(Attr {
                store,
                class: def.class,
                source,
                values,
                global,
                conv: None,
            });
        }
    }
    out
}

/// `ItemEquipment::GetTotalAttrCostCount` over the item's own attributes: the sum of the stores'
/// `GetCostInfo` counters (character, skill, defense, damage, retaliation; conversions are not
/// counted), each attribute only when its cost value is non-zero: a character attribute's value; a
/// defense one's value × chance (armour: the base protection alone); a flat damage one's average of
/// min and max (halved only when both are positive) × chance above 0, a base physical one's average or
/// pierce ratio above 0, a modifier above 0 (a duration modifier counts per positive modifier), a
/// damage over time's damage average × duration average above 0; a skill attribute once per positive
/// affix share, its base array never; plus `skillAugmentCount` ([`augment_count`]).
fn total_att_count<'a>(
    attrs: impl Iterator<Item = &'a Attr>,
    base: &Record,
    affixes: &[Option<&Record>; 3],
) -> u32 {
    let mut n = 0;
    for a in attrs {
        let get = |f: Option<&str>| f.and_then(|f| a.get(f)).unwrap_or(0.0);
        n += match a.store {
            StoreKind::Conversion => 0,
            StoreKind::Char => u32::from(a.values.first().is_some_and(|(_, v)| *v != 0.0)),
            StoreKind::Skill => a.values.first().map_or(0, |(f, _)| {
                affixes
                    .iter()
                    .flatten()
                    .filter(|r| r.f32(f.as_str()).unwrap_or(0.0) > 0.0)
                    .count() as u32
            }),
            StoreKind::Defense if a.class == "DefenseAttribute_BaseProtectionAbsorption" => {
                u32::from(a.get("defensiveProtection").unwrap_or(0.0) != 0.0)
            }
            StoreKind::Defense => class_def(a.class).map_or(0, |d| {
                let chance = get(d.chance);
                let v = get(d.value);
                u32::from(if chance > 0.0 { v * (chance * 0.01) } else { v } != 0.0)
            }),
            StoreKind::Damage | StoreKind::Retaliation => {
                class_def(a.class).map_or(0, |d| damage_count(a, d, &get))
            }
        };
    }
    n + augment_count([Some(base), affixes[0], affixes[1]])
}

/// `skillAugmentCount`: `ItemSkillAugment::Load` runs on the base record (`ItemEquipment::Load`) and then on the
/// prefix and suffix (`ItemEquipment::InitializeItem`) into one `ItemSkillAugment` that nothing resets, so its counter
/// spans all three; the modifier loads none. A skill slot (`augmentSkillName1..6`) counts when its level list is
/// non-empty and its name is non-empty and no earlier slot of these records carries the same name (exact compare), a
/// mastery slot (`augmentMasteryName1..3`) likewise against the mastery names; each record with a non-empty
/// `augmentAllLevel` list counts one.
fn augment_count(records: [Option<&Record>; 3]) -> u32 {
    let mut skills: [&str; 18] = [""; 18];
    let mut masteries: [&str; 9] = [""; 9];
    let (mut ns, mut nm, mut n) = (0, 0, 0);
    for r in records.into_iter().flatten() {
        for i in 1..=6 {
            let n = ["1", "2", "3", "4", "5", "6"][i - 1];
            let slot = |name: &str, level: &str| {
                let mut buf = [0u8; 32];
                let has = join_key(&mut buf, &[level, n])
                    .and_then(|k| r.get(k))
                    .is_some_and(|l| !l.is_empty());
                join_key(&mut buf, &[name, n])
                    .and_then(|k| r.str(k))
                    .filter(|_| has)
            };
            if let Some(s) = slot("augmentSkillName", "augmentSkillLevel")
                && !skills[..ns].contains(&s)
            {
                skills[ns] = s;
                ns += 1;
            }
            if i <= 3
                && let Some(m) = slot("augmentMasteryName", "augmentMasteryLevel")
                && !masteries[..nm].contains(&m)
            {
                masteries[nm] = m;
                nm += 1;
            }
        }
        n += u32::from(r.get("augmentAllLevel").is_some_and(|l| !l.is_empty()));
    }
    (ns + nm) as u32 + n
}

/// The `GetCostInfo` count of one damage / retaliation attribute ([`total_att_count`]).
fn damage_count(a: &Attr, d: &FieldDef, get: &impl Fn(Option<&str>) -> f32) -> u32 {
    let chance = get(d.chance);
    let scale = |v: f32| if chance > 0.0 { v * (chance * 0.01) } else { v };
    let avg = |lo: f32, hi: f32| {
        let v = lo + hi;
        if lo > 0.0 && hi > 0.0 { v * 0.5 } else { v }
    };
    if a.class == "DamageAttribute_BasePhysical" {
        let (lo, hi) = (get(d.min), get(d.max));
        return u32::from(avg(lo, hi) > 0.0 || get(Some("offensivePierceRatioMin")) > 0.0);
    }
    match dmg_kind(a.class) {
        DmgKind::Abs | DmgKind::AbsBase => u32::from(scale(avg(get(d.min), get(d.max))) > 0.0),
        DmgKind::Physical => {
            let pierce =
                get(Some("offensivePierceRatio")).max(get(Some("offensivePierceRatioMin")));
            u32::from(scale(avg(get(d.min), get(d.max))) > 0.0 || pierce > 0.0)
        }
        DmgKind::AbsMod => u32::from(scale(get(d.modifier)) > 0.0),
        DmgKind::Dur => u32::from(
            avg(get(d.min), get(d.max)) * avg(get(d.duration_min), get(d.duration_max)) > 0.0,
        ),
        DmgKind::DurMod => {
            u32::from(scale(get(d.modifier)) > 0.0)
                + u32::from(scale(get(d.duration_modifier)) > 0.0)
        }
    }
}

/// Variables for the requirement/cost equations (`ItemEquipment::ResolveEquationVariable`: `itemLevel` from the item,
/// the rest from the `GetCostInfo` totals of every store): `damageAvgBase` sums `DamageAttribute_BasePhysical`
/// (min + max) / 2 and every `DamageAttributeAbsBase*` (the mean of min and max when both are positive, else their
/// sum, × chance / 100 when it has a chance); `damageAvgPierceRatio` the pierce ratio of base and bonus physical
/// damage; `defenseAttrArmor` the first value of each `DefenseAttribute_BaseProtectionAbsorption`; `charAttackSpeed`
/// the base attack speed values; `shieldBlockChance` / `shieldBlockDefense` the shield record's `defensiveBlockChance`
/// / `defensiveBlock`, 0 elsewhere. Component, augment and ascendant attributes count in none (`InitializeItem`
/// evaluates before `AddRelic` / `AddEnchantment` / `AddAscendantBonus`).
fn equation_var(
    item: &ResolvedItem,
    base: &Record,
    affixes: &[Option<&Record>; 3],
    name: &str,
) -> Option<f32> {
    let own = || {
        item.attrs.iter().filter(|a| {
            matches!(
                a.source,
                Source::Base | Source::Prefix | Source::Suffix | Source::Modifier
            )
        })
    };
    let total = |f: &str| own().filter_map(|a| a.get(f)).sum::<f32>();
    let shield = item.class == "WeaponArmor_Shield";
    Some(match name {
        "itemLevel" => item.item_level as f32,
        "damageAvgBase" => own()
            .map(|a| {
                let def = class_def(a.class);
                let v = |f: Option<&str>| f.and_then(|f| a.get(f)).unwrap_or(0.0);
                if a.class == "DamageAttribute_BasePhysical" {
                    (a.get("offensivePhysicalMin").unwrap_or(0.0)
                        + a.get("offensivePhysicalMax").unwrap_or(0.0))
                        * 0.5
                } else if a.class.starts_with("DamageAttributeAbsBase")
                    && let Some(d) = def
                {
                    let (min, max) = (v(d.min), v(d.max));
                    let mut avg = if min > 0.0 && max > 0.0 {
                        (min + max) * 0.5
                    } else {
                        min + max
                    };
                    let chance = v(d.chance);
                    if chance > 0.0 {
                        avg *= chance * 0.01;
                    }
                    avg.max(0.0)
                } else {
                    0.0
                }
            })
            .sum(),
        "damageAvgPierceRatio" => total("offensivePierceRatioMin"),
        "totalAttCount" => total_att_count(own(), base, affixes) as f32,
        "defenseAttrArmor" => total("defensiveProtection"),
        "shieldBlockChance" => {
            if shield {
                base.f32("defensiveBlockChance").unwrap_or(0.0)
            } else {
                0.0
            }
        }
        "shieldBlockDefense" => {
            if shield {
                base.f32("defensiveBlock").unwrap_or(0.0)
            } else {
                0.0
            }
        }
        "charAttackSpeed" => total("characterBaseAttackSpeed"),
        _ => return None,
    })
}

/// Concatenates `parts` into `buf` (a field name built without allocating); `None` if it does not fit.
fn join_key<'a>(buf: &'a mut [u8], parts: &[&str]) -> Option<&'a str> {
    let mut n = 0;
    for p in parts {
        buf.get_mut(n..n + p.len())?.copy_from_slice(p.as_bytes());
        n += p.len();
    }
    anvil_platform::utf8::str(&buf[..n])
}

/// The item's requirements; the level one is raised to its component's and
/// augment's (`ItemEquipment::GetLevelRequirement`).
fn requirements(
    db: &Database,
    saved: &Item,
    item: &ResolvedItem,
    base: &Record,
    prefix: Option<&Record>,
    suffix: Option<&Record>,
) -> Requirements {
    let explicit = [
        base.i32("levelRequirement").unwrap_or(0),
        base.i32("strengthRequirement").unwrap_or(0),
        base.i32("dexterityRequirement").unwrap_or(0),
        base.i32("intelligenceRequirement").unwrap_or(0),
    ];
    let mut out = explicit;
    let affixes = [prefix, suffix, db.get(&saved.modifier_name)];
    if let Some(pfx) = requirement_prefix(item.class) {
        let costs = base
            .str("itemCostName")
            .and_then(|n| db.get(n))
            .or_else(|| db.get("records/game/itemcostformulas.dbr"));
        if let Some(costs) = costs {
            for (i, kind) in ["Level", "Strength", "Dexterity", "Intelligence"]
                .iter()
                .enumerate()
            {
                if out[i] != 0 {
                    continue;
                }
                let mut key = [0u8; 40];
                let Some(key) = join_key(&mut key, &[pfx, kind, "Equation"]) else {
                    continue;
                };
                let Some(e) = crate::stats::record_eq(costs, key) else {
                    continue;
                };
                let v = e.eval(&|n| equation_var(item, base, &affixes, n)).max(0.0);
                out[i] = (v + 0.5) as i32;
            }
        }
    }
    let lvl = out[0]
        .max(prefix.map_or(0, |p| p.i32("levelRequirement").unwrap_or(0)))
        .max(suffix.map_or(0, |s| s.i32("levelRequirement").unwrap_or(0)))
        .max(
            [&saved.relic_name, &saved.augment_name]
                .into_iter()
                .filter(|n| !n.is_empty())
                .filter_map(|n| db.get(n))
                .map(|r| r.i32("levelRequirement").unwrap_or(0))
                .fold(0, i32::max),
        );
    Requirements {
        level: lvl.max(0) as u32,
        physique: out[1].max(0) as u32,
        cunning: out[2].max(0) as u32,
        spirit: out[3].max(0) as u32,
    }
}

impl ResolvedItem {
    /// What the item adds to a profile, summed on first use.
    pub(crate) fn sums(&self, db: &Database) -> &crate::actor::ItemSums {
        self.sums
            .0
            .call_once(|| crate::actor::ItemSums::of(self, db))
    }

    pub fn display_color_index(&self) -> u32 {
        self.classification.color_index(
            self.base_classification,
            self.prefix_classification,
            self.suffix_classification,
        )
    }
}

/// The item's value (`Item::GetItemCost`, `ItemEquipment::GetItemCost`): equipment uses
/// its class's cost equation from the base's `itemCostName` table (default
/// `itemcostformulas.dbr`), with `itemPrefixCost`/`itemSuffixCost` = the affixes'
/// `lootRandomizerCost`; a non-zero base `itemCost` replaces the equation. The result is
/// scaled by 1 + (the affixes' `marketAdjustmentPercent` + the base's
/// `itemCostScalePercent`) / 100, rounded half up, plus the inserted component's and
/// augment's own costs. Other items: `itemCost` × (1 + `itemCostScalePercent` / 100),
/// rounded, × stack size. u32 arithmetic: the stack product and the sum with the
/// inserted costs wrap.
pub fn item_cost(db: &Database, item: &Item) -> u32 {
    let Some(base) = db.get(&item.base_name) else {
        return 0;
    };
    let first_cost = |r: &Record| r.i32("itemCost").unwrap_or(0) as f32;
    let c = base.class;
    let eq = if c.starts_with("ArmorProtective_") {
        "armorCostEquation"
    } else if c.starts_with("ArmorJewelry_") {
        "jewelryCostEquation"
    } else if c == "WeaponArmor_Shield" {
        "shieldCostEquation"
    } else if c == "WeaponArmor_Offhand" {
        "offhandCostEquation"
    } else if c == "WeaponHunting_Ranged2h" {
        "weaponRanged2hCostEquation"
    } else if c == "WeaponHunting_Ranged1h" || c == "WeaponMagical_Staff" {
        "weaponRangedCostEquation"
    } else if c.starts_with("WeaponMelee_") && c.ends_with("2h") {
        "weaponMelee2hCostEquation"
    } else if c.starts_with("Weapon") {
        "weaponCostEquation"
    } else {
        let fixed = first_cost(base);
        let own = (fixed * base.f32("itemCostScalePercent").unwrap_or(0.0) * 0.01 + fixed + 0.50001)
            as u32;
        return own.wrapping_mul(item.stack_count.max(1));
    };
    let (prefix, suffix) = (db.get(&item.prefix_name), db.get(&item.suffix_name));
    let market =
        |a: Option<&Record>| a.map_or(0.0, |a| a.f32("marketAdjustmentPercent").unwrap_or(0.0));
    let scale = market(prefix) + market(suffix) + base.f32("itemCostScalePercent").unwrap_or(0.0);
    let fixed = first_cost(base);
    // `ItemEquipment::GetItemCost`: a fixed `itemCost` truncates its scale term before
    // adding it (the equation cost does not).
    let own = if fixed != 0.0 {
        ((scale * fixed * 0.01) as i32 as f32 + fixed + 0.5).max(0.0) as u32
    } else {
        let v = base
            .str("itemCostName")
            .and_then(|n| db.get(n))
            .or_else(|| db.get("records/game/itemcostformulas.dbr"))
            .and_then(|c| crate::stats::record_eq(c, eq))
            .map_or(0.0, |e| {
                let modifier = db.get(&item.modifier_name);
                let r = resolve_records(db, item, base, prefix, suffix, modifier);
                let affix = |a: Option<&Record>| {
                    a.map_or(0, |a| a.i32("lootRandomizerCost").unwrap_or(0)) as f32
                };
                e.eval(&|n| match n {
                    "itemPrefixCost" => Some(affix(prefix)),
                    "itemSuffixCost" => Some(affix(suffix)),
                    _ => equation_var(&r, base, &[prefix, suffix, modifier], n),
                })
            });
        (v + scale * v * 0.01 + 0.5).max(0.0) as u32
    };
    own.wrapping_add(inserted_costs(db, item))
}

/// The inserted component's and augment's costs (`ItemRelic::GetItemCost` /
/// `ItemEnchantment::GetItemCost`): the `itemCost` entry at level − 1, clamped to the last
/// entry (level 0 wraps to it), plus the `petBonusCost` of its `petBonusName` record,
/// scaled by 1 + (that record's `marketAdjustmentPercent` + `itemCostScalePercent`) / 100,
/// truncated. u32, wrapping.
fn inserted_costs(db: &Database, item: &Item) -> u32 {
    let inserted = |n: &str, level: u32| {
        let Some(x) = db.get(n) else { return 0 };
        let list = x.get("itemCost").unwrap_or_default();
        let i = (level.wrapping_sub(1) as usize).min(list.len().saturating_sub(1));
        let mut c = match list.get(i) {
            Some(RawValue::Int(i)) => *i as u32,
            _ => 0,
        };
        let mut market = 0.0;
        if let Some(p) = x.str("petBonusName").and_then(|p| db.get(p)) {
            c = c.wrapping_add(p.i32("petBonusCost").unwrap_or(0) as u32);
            market = p.f32("marketAdjustmentPercent").unwrap_or(0.0);
        }
        ((market + x.f32("itemCostScalePercent").unwrap_or(0.0)) * c as f32 * 0.01 + c as f32)
            as u32
    };
    inserted(&item.relic_name, item.var1)
        .wrapping_add(inserted(&item.augment_name, item.unk_augment))
}
