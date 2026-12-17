//! Character stats: the attribute accumulator, base stats from character and
//! bio records, level/XP tables and the derived OA/DA (Game.dll).
//!
//! Checked against Game.dll: `CharAttributeAccumulator::GetValue` / `AddValue` / `AddModifier` /
//! `AddMultiplier`, the `CharAttributeVal` / `CharAttributeMod` / `CharAttributeMod_TotalSpeed` /
//! `CharAttributeMod_LifeMultiplier` `AddToAccumulator`s, `Character::GetSkillCharAttributes` /
//! `GetEquipCharAttributes` / `ContributeMiscCharAttributes` (life/energy conversion order),
//! `ExperienceLevelControl::Load` rates, `CombatManager::DesignerCalculateOffensiveAbility` /
//! `DesignerCalculateDefensiveAbility` and `CombatManager::ResolveEquationVariable`,
//! `CharacterBio::UpdateResources` pass order, `CharacterBio::UpdateHealthAndMana` (a player's base
//! life / energy are rebuilt from the base attributes, the save's stored life / energy never count:
//! [`BioStore::update_health_and_mana`]), `Character::GetReserveMana`, `CharacterBio::GetBonusLifeAmount`.
//!
//! Hostile slows (`CharAttributeAccumulator::ExecuteDefense`): `SkillBuff_Debuf::CollectPassiveCharAttributes`
//! raises the accumulator's debuff flag around its buff record's `CharAttributeStore` and
//! `Skill::AddModifierCharAttributes` (the record and its modifiers, [`DEBUFF_MARK`]). While it is up,
//! a negative `characterRunSpeedModifier` / `characterAttackSpeedModifier` / `characterSpellCastSpeedModifier`
//! (`CharAttributeAccumulator::AddModifier`, `CharAttributeMod::AddToAccumulator`) and a negative
//! `CharAttributeMod_TotalSpeed` value (per slot, in its own `AddToAccumulator`) is added as
//! `(1 - min(slow resistance, 100) * 0.01) * value`; positive modifiers, flat values (`CharAttributeVal`) and
//! multipliers are not touched. The resistance is `GetTotalDefenseType` of the run (19) / attack (17) /
//! cast (18) defense, read from the combat accumulator `CharacterBio::UpdateResources` fills with
//! `GetAllDefenseAttributes` and `ProcessDefense` (no reduction, the character's defense cap, no
//! modifier or max-resist field exists for these types) before `GetSkillCharAttributes` runs: every
//! source's `defensiveTotalSpeedResistance` (`DefenseAttributeAbs_TotalSpeed::AddToAccumulator` adds it as
//! the four defenses 16..19), so one value serves all three speeds ([`slow_resistance`],
//! [`Contributions::slow_resistance`], [`CharAttrAccumulator::slow_resistance`]). The scaling happens at
//! add time in the pass order, like the engine.
use crate::attributes::{AttrFamily, CHAR_ATTR_SLOTS, CharAttr, CombatType, family};
use crate::items::resolve::Attr;
use crate::paged::Paged;
use crate::prelude::*;
use anvil_platform::bail;
use anvil_platform::collections::{ArrayVec, HashMap};
use anvil_platform::error::{Context, Result};
use anvil_platform::sync::Mutex;

use anvil_platform::text;
use gd_formats::arz::{Derived, RawValue, Record, Side};
use gd_rules::expr::Expr;

pub const PCT: f32 = 0.01;

/// `GAME::CharAttributeAccumulator`: per [`CharAttr`] a flat value, a
/// percentage modifier and a multiplier (3 x 58 f32).
#[derive(Clone, PartialEq)]
pub struct CharAttrAccumulator {
    pub value: [f32; CHAR_ATTR_SLOTS],
    pub modifier: [f32; CHAR_ATTR_SLOTS],
    pub multiplier: [f32; CHAR_ATTR_SLOTS],
    /// The processed slow resistance (%) a debuff's negative speed modifiers are scaled by
    /// ([`CharAttrAccumulator::add_debuff_modifier`]); set by [`accumulate`].
    pub slow_resistance: f32,
}

impl Default for CharAttrAccumulator {
    fn default() -> Self {
        Self {
            value: [0.0; CHAR_ATTR_SLOTS],
            modifier: [0.0; CHAR_ATTR_SLOTS],
            multiplier: [0.0; CHAR_ATTR_SLOTS],
            slow_resistance: 0.0,
        }
    }
}

impl CharAttrAccumulator {
    pub(crate) fn add_value(&mut self, a: CharAttr, v: f32) {
        self.value[a as usize] += v;
    }
    /// `characterTotalSpeedModifier` (`CharAttributeMod_TotalSpeed::AddToAccumulator`)
    /// adds its value to the run,
    /// attack and cast speed modifiers; the slot itself stays unused.
    pub(crate) fn add_modifier(&mut self, a: CharAttr, v: f32) {
        if a == CharAttr::TotalSpeed {
            for t in [
                CharAttr::RunSpeed,
                CharAttr::AttackSpeed,
                CharAttr::CastSpeed,
            ] {
                self.modifier[t as usize] += v;
            }
            return;
        }
        self.modifier[a as usize] += v;
    }
    /// `CharAttributeMod::AddToAccumulator` / `CharAttributeMod_TotalSpeed::AddToAccumulator` with the debuff
    /// flag up: a negative run / attack / cast speed modifier, or a negative total speed value for each
    /// of the three, is multiplied by `1 - min(slow resistance, 100) * 0.01`
    /// (`CharAttributeAccumulator::ExecuteDefense`); any other modifier adds as [`Self::add_modifier`].
    pub(crate) fn add_debuff_modifier(&mut self, a: CharAttr, v: f32) {
        if !matches!(
            a,
            CharAttr::TotalSpeed | CharAttr::RunSpeed | CharAttr::AttackSpeed | CharAttr::CastSpeed
        ) {
            return self.add_modifier(a, v);
        }
        let v = if v < 0.0 {
            (1.0 - (self.slow_resistance.min(100.0) * PCT)) * v
        } else {
            v
        };
        self.add_modifier(a, v);
    }
    /// `CharAttributeMod_LifeMultiplier::AddToAccumulator`: the record's percent × 0.01.
    pub(crate) fn add_multiplier(&mut self, a: CharAttr, v: f32) {
        self.multiplier[a as usize] += v * PCT;
    }

    /// `CharAttributeAccumulator::GetValue` (exact f32
    /// order): `m = max((mult + 1) * 100, 0)`; positive values become
    /// `max(((mod * 0.01 + 1) * v * m) * 0.01, 0)`, negative ones
    /// `min(((|v| * mod) * 0.01 + v) * m * 0.01, 0)`.
    pub fn get(&self, a: CharAttr) -> f32 {
        let i = a as usize;
        let (v, m) = (self.value[i], self.modifier[i]);
        let k = ((self.multiplier[i] + 1.0) * 100.0).max(0.0);
        if v < 0.0 {
            ((((v.abs() * m) * PCT) + v) * k * PCT).min(0.0)
        } else {
            ((((m * PCT) + 1.0) * v) * k * PCT).max(0.0)
        }
    }

    /// Adds every `character*` field of a record (item, skill level, buff).
    /// `level_index` picks from per-level arrays like the engine
    /// (`min(level - 1, len - 1)`). The fields a record holds at a level are read once ([`CharFields`]).
    pub(crate) fn add_record(&mut self, rec: &Record, level_index: usize) {
        match CHAR_FIELDS
            .get(rec, Paged::default)
            .and_then(|t| t.get(level_index, || CharFields::of(rec, level_index)))
        {
            Some(c) => self.add_fields(c),
            None => self.add_fields(&CharFields::of(rec, level_index)),
        }
    }

    fn add_fields(&mut self, c: &CharFields) {
        for &(kind, attr, v) in &c.adds {
            match kind {
                CharKind::Value => self.add_value(attr, v),
                CharKind::Modifier if c.debuff => self.add_debuff_modifier(attr, v),
                CharKind::Modifier => self.add_modifier(attr, v),
                CharKind::Multiplier => self.add_multiplier(attr, v),
            }
        }
    }
}

#[derive(Clone, Copy)]
enum CharKind {
    Value,
    Modifier,
    Multiplier,
}

/// The `character*` fields of a record at a level index, in [`CharAttrAccumulator::add_record`]'s add order.
struct CharFields {
    debuff: bool,
    adds: Vec<(CharKind, CharAttr, f32)>,
}

static CHAR_FIELDS: Side<Paged<CharFields, 16>> = Side::new();

impl CharFields {
    fn of(rec: &Record, level_index: usize) -> Self {
        let mut adds = Vec::new();
        for (fam, kind) in [
            (AttrFamily::CharacterValue, CharKind::Value),
            (AttrFamily::CharacterModifier, CharKind::Modifier),
            (AttrFamily::CharacterMultiplier, CharKind::Multiplier),
        ] {
            for d in family(fam) {
                let (Some(field), Some(attr)) = (d.value, d.char_attr()) else {
                    continue;
                };
                if let Some(v) = level_value(rec, field, level_index) {
                    adds.push((kind, attr, v));
                }
            }
        }
        Self {
            debuff: rec.get(DEBUFF_MARK).is_some(),
            adds,
        }
    }
}

/// The marker field `ReceivedBuffs::stat_records` puts on a debuff's profile records (the `SkillBuff_Debuf*`
/// record and its modifiers): [`CharAttrAccumulator::add_record`] adds those with the debuff flag
/// up. A record without it is no hostile source.
pub const DEBUFF_MARK: &str = "debuffSource";

/// The slow resistance (%) a character's debuffs read: the processed `defensiveTotalSpeedResistance` total
/// of every source, `CombatAttributeAbsDefense::Process` with no modifier or reduction (the type is
/// restricted) and the character's defense `cap` (`Character::GetDefenseAttributeCap`; a cap of 0 or less
/// leaves it uncapped).
pub(crate) fn slow_resistance(total: f32, cap: f32) -> f32 {
    if cap > 0.0 { cap.min(total) } else { total }
}

/// Per-level array lookup used by every attribute class
/// (`index = min(level - 1, len - 1)`, 0 when absent).
pub fn level_value(rec: &Record, field: &str, level_index: usize) -> Option<f32> {
    let mut last = None;
    for (i, v) in rec
        .get(field)?
        .iter()
        .filter_map(RawValue::as_f32)
        .enumerate()
    {
        if i == level_index {
            return Some(v);
        }
        last = Some(v);
    }
    last
}

/// A field's numbers as the attribute loaders read them (`GetArray`): a single `0` entry means "no values".
pub fn nonzero_values(rec: &Record, field: &str) -> Vec<f32> {
    let v = rec.f32s(field);
    if v.len() == 1 && v[0] == 0.0 {
        Vec::new()
    } else {
        v
    }
}

/// A per-level string field at `level_index` (the last entry past the end); empty is `None`.
pub fn level_str(rec: &Record, field: &str, level_index: usize) -> Option<&'static str> {
    let v = rec.get(field)?;
    match v.get(level_index).or_else(|| v.last())? {
        RawValue::Str(s) if !s.is_empty() => Some(s),
        _ => None,
    }
}

/// Per-record parsed field equations ([`EXPRS`], [`SLOT_EXPRS`]): an append-only list, one node
/// per field asked for (a parse failure is cached as `None`).
#[derive(Default)]
pub(crate) struct RecordExprs(anvil_platform::sync::Once<Box<ExprNode>>);

static EXPRS: Side<RecordExprs> = Side::new();
/// [`record_expr_slots`]' table, apart from [`EXPRS`] so a field is never read both ways.
static SLOT_EXPRS: Side<RecordExprs> = Side::new();

struct ExprNode {
    field: String,
    expr: Option<Expr>,
    next: anvil_platform::sync::Once<Box<ExprNode>>,
}

/// [`Expr::parse`] of `src` cached on `rec` under `field`; `None` on a parse error. The
/// caller reads the field's string first (absent / empty fields are not cached here).
pub fn record_expr<'r>(rec: &'r Record, field: &str, src: &str) -> Option<Derived<'r, Expr>> {
    cached_expr(&EXPRS, rec, field, || Expr::parse(src).ok())
}

/// [`Expr::parse_with`] of `src` and `slot` cached on `rec` under `field`, for
/// [`Expr::eval_slots`]; `None` on a parse error. Every caller of one `field` passes the same
/// `slot` map (the first call's parse is kept).
pub fn record_expr_slots<'r>(
    rec: &'r Record,
    field: &str,
    src: &str,
    slot: &impl Fn(&str) -> Option<u8>,
) -> Option<Derived<'r, Expr>> {
    cached_expr(&SLOT_EXPRS, rec, field, || Expr::parse_with(src, slot).ok())
}

fn cached_expr<'r>(
    table: &'r Side<RecordExprs>,
    rec: &Record,
    field: &str,
    parse: impl FnOnce() -> Option<Expr>,
) -> Option<Derived<'r, Expr>> {
    let Some(exprs) = table.get(rec, RecordExprs::default) else {
        return parse().map(Derived::Fresh);
    };
    let mut parse = Some(parse);
    let mut link = &exprs.0;
    loop {
        let n = link.call_once(|| {
            Box::new(ExprNode {
                field: field.into(),
                expr: parse.take().and_then(|p| p()),
                next: anvil_platform::sync::Once::new(),
            })
        });
        if *n.field == *field {
            return n.expr.as_ref().map(Derived::Cached);
        }
        link = &n.next;
    }
}

/// [`record_expr`] of `rec`'s string `field`; `None` when absent or unparsable.
pub(crate) fn record_eq<'r>(rec: &'r Record, field: &str) -> Option<Derived<'r, Expr>> {
    record_expr(rec, field, rec.str(field)?)
}

/// Life/energy granted per point of Physique/Cunning/Spirit gained from a
/// contribution source, computed at load from `playerlevels.dbr`
/// (`ExperienceLevelControl::Load`): `lifeIncrement/strengthIncrement`,
/// `lifeIncrementDexterity/dexterityIncrement`,
/// `lifeIncrementIntelligence * (1/intelligenceIncrement)`,
/// `manaIncrement * (1/intelligenceIncrement)`.
#[derive(Clone, Copy, PartialEq)]
pub struct AttributeRates {
    pub life_per_physique: f32,
    pub life_per_cunning: f32,
    pub life_per_spirit: f32,
    pub energy_per_spirit: f32,
}

impl CharAttrAccumulator {
    /// Applies one contribution source the way `Character::GetSkillCharAttributes`,
    /// `GetEquipCharAttributes` and
    /// `ContributeMiscCharAttributes` do: the change in
    /// *effective* Physique/Cunning/Spirit caused by the source is converted
    /// to flat life/energy, in this exact order.
    pub fn contribute(&mut self, rates: &AttributeRates, source: impl FnOnce(&mut Self)) {
        let p0 = self.get(CharAttr::Physique);
        let c0 = self.get(CharAttr::Cunning);
        let s0 = self.get(CharAttr::Spirit);
        source(self);
        let dc = self.get(CharAttr::Cunning) - c0;
        let ds = self.get(CharAttr::Spirit) - s0;
        let life = (self.get(CharAttr::Physique) - p0) * rates.life_per_physique
            + self.value[CharAttr::Life as usize];
        let life = dc * rates.life_per_cunning + life;
        self.value[CharAttr::Life as usize] = ds * rates.life_per_spirit + life;
        self.value[CharAttr::Energy as usize] += ds * rates.energy_per_spirit;
    }
}

/// `records/creatures/pc/playerlevels.dbr` (the engine's experience level
/// control, loaded by `ExperienceLevelControl::Load` from `levelFileName`).
#[derive(Clone)]
pub struct LevelTable {
    pub strength_increment: i32,
    pub dexterity_increment: i32,
    pub intelligence_increment: i32,
    pub life_increment: i32,
    pub life_increment_dexterity: i32,
    pub life_increment_intelligence: i32,
    pub mana_increment: i32,
    /// Attribute points per level (`characterModifierPoints`).
    pub attribute_points_per_level: i32,
    /// Skill points granted on reaching level `i + 2` (`skillModifierPoints[i]`)
    /// (`ExperienceLevelControl::AddExperience`: index `min(level − 2, len − 1)`, the running total floored at 0).
    pub skill_points: Vec<i32>,
    pub max_devotion_points: i32,
    pub max_level: i32,
    /// `experienceLevelEquation` (variable `playerLevel`, slot 0).
    experience_equation: Expr,
    /// `(int)(eq(playerLevel = level) + 0.5)` (at least 0) for `level` in `0..=min(max_level, BAKED_LEVELS - 1)`.
    thresholds: Vec<u64>,
}

/// Levels of [`LevelTable::thresholds`] baked at load; a level past them (a saved level above `maxPlayerLevel`) is evaluated.
const BAKED_LEVELS: i32 = 256;

impl LevelTable {
    pub fn from_record(rec: &Record) -> Result<Self> {
        let i = |k: &str| {
            rec.i32(k)
                .or_else(|| rec.f32(k).map(|f| f as i32))
                .unwrap_or(0)
        };
        // `rates()` divides by these: a missing or non-positive increment would make every
        // Life/Energy rate NaN or infinite.
        for k in [
            "strengthIncrement",
            "dexterityIncrement",
            "intelligenceIncrement",
        ] {
            if i(k) <= 0 {
                bail!(rec.name, ": ", k, " must be positive");
            }
        }
        let experience_equation = Expr::parse_with(
            rec.str("experienceLevelEquation")
                .context("experienceLevelEquation")?,
            &|n| n.eq_ignore_ascii_case("playerLevel").then_some(0),
        )?;
        let max_level = i("maxPlayerLevel");
        Ok(Self {
            thresholds: (0..=max_level.clamp(0, BAKED_LEVELS - 1))
                .map(|l| Self::equation(&experience_equation, l))
                .collect(),
            strength_increment: i("strengthIncrement"),
            dexterity_increment: i("dexterityIncrement"),
            intelligence_increment: i("intelligenceIncrement"),
            life_increment: i("lifeIncrement"),
            life_increment_dexterity: i("lifeIncrementDexterity"),
            life_increment_intelligence: i("lifeIncrementIntelligence"),
            mana_increment: i("manaIncrement"),
            attribute_points_per_level: i("characterModifierPoints"),
            skill_points: rec
                .f32s("skillModifierPoints")
                .into_iter()
                .map(|f| f as i32)
                .collect(),
            max_devotion_points: i("maxDevotionPoints"),
            max_level,
            experience_equation,
        })
    }

    fn equation(eq: &Expr, level: i32) -> u64 {
        (eq.eval_slots(&[level as f32]) + 0.5).max(0.0) as u64
    }

    /// Total experience needed to leave `level`: `(int)(eq(playerLevel = level) + 0.5)`, at least 0.
    #[inline]
    pub fn threshold(&self, level: i32) -> u64 {
        match self.thresholds.get(level as usize) {
            Some(&t) => t,
            None => Self::equation(&self.experience_equation, level),
        }
    }

    /// Exact f32 rates (the `ExperienceLevelControl.*Increment` fields).
    pub fn rates(&self) -> AttributeRates {
        let inv_int = 1.0 / self.intelligence_increment as f32;
        AttributeRates {
            life_per_physique: self.life_increment as f32 / self.strength_increment as f32,
            life_per_cunning: self.life_increment_dexterity as f32
                / self.dexterity_increment as f32,
            life_per_spirit: self.life_increment_intelligence as f32 * inv_int,
            energy_per_spirit: self.mana_increment as f32 * inv_int,
        }
    }

    /// Experience listed for `level` by `Player::DumpExperienceLevels`
    /// (`ExperienceLevelControl::GetExperienceForLevel`): `(int)(eq(playerLevel = level - 1) + 0.5)`,
    /// i.e. the cumulative total needed to *reach* `level`.
    pub fn experience_for_level(&self, level: i32) -> i64 {
        let v = self.experience_equation.eval_slots(&[(level - 1) as f32]);
        (v + 0.5) as i64
    }
}

/// Combat formula record (`records/game/combatformulas.dbr`), loaded by
/// `CombatManager::LoadRecord`.
#[derive(Clone)]
pub struct CombatFormulas {
    pub offensive_ability: Option<Expr>,
    pub defensive_ability: Option<Expr>,
    pub probability_to_hit: Option<Expr>,
    pub normal_pth: Option<Expr>,
    pub physical_damage: Option<Expr>,
    pub physical_duration_damage: Option<Expr>,
    pub pierce_damage: Option<Expr>,
    pub magical_damage: Option<Expr>,
    pub magical_duration_damage: Option<Expr>,
    /// `physicalDamagePercentage` / `physicalDamageBonus` (`CombatManager.physicalDamagePercentage` /
    /// `CombatManager.physicalDamageBonus`, `CombatManager::LoadRecord`): only the character window's
    /// Cunning rollover reads them (`DesignerCalculatePhysicalDamagePercentage`
    /// / `DesignerCalculatePhysicalDamageBonus`).
    pub physical_damage_percentage: Option<Expr>,
    pub physical_damage_bonus: Option<Expr>,
    /// `physcialDamageDefenseEquationDLEP` (protection >= damage; the typo is the engine's).
    pub physical_defense_dlep: Option<Expr>,
    /// `physicalDamageDefenseEquationDGP` (damage > protection).
    pub physical_defense_dgp: Option<Expr>,
    pub melee_block: Option<Expr>,
    pub projectile_block: Option<Expr>,
    /// `shieldDamageReductionEquationDGB` (damage > block amount).
    pub shield_dgb: Option<Expr>,
    /// `shieldDamageReductionEquationDLEB` (damage <= block amount).
    pub shield_dleb: Option<Expr>,
    pub physics_strength: Option<Expr>,
    pub physics_strength_min: f32,
    pub physics_strength_max: f32,
    /// `pthMinimum` (constructor default 66.0 when absent).
    pub pth_minimum: f32,
    /// `(pthThresholdN, pthDamageModifierN)`, N = 1..6.
    pub pth_tiers: [(f32, f32); 6],
    /// Region pick table in load order (`PickRegion` walks it cumulatively).
    pub regions: Vec<(Region, i32)>,
}

/// `GAME::CombatAttributeRegion` (ids from `CombatManager::LoadRecord`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Region {
    FullyProtected = 0,
    Unprotected = 1,
    Head = 2,
    Torso = 3,
    Arms = 4,
    Legs = 5,
    Feet = 6,
    Shoulders = 8,
}

fn opt_expr(rec: &Record, k: &str) -> Result<Option<Expr>> {
    match rec.str(k) {
        Some(s) if !s.is_empty() => Ok(Some(
            Expr::parse_with(s, &CombatVars::slot).with_context(|| k.to_owned())?,
        )),
        _ => Ok(None),
    }
}

impl CombatFormulas {
    pub fn from_record(rec: &Record) -> Result<Self> {
        let f = |k: &str| rec.f32(k).unwrap_or(0.0);
        let mut tiers = [(0.0, 0.0); 6];
        for (n, t) in tiers.iter_mut().enumerate() {
            *t = (
                f(&text!("pthThreshold", n + 1)),
                f(&text!("pthDamageModifier", n + 1)),
            );
        }
        let regions = [
            (Region::FullyProtected, "combatRegionFullyProtectedChance"),
            (Region::Unprotected, "combatRegionUnprotectedChance"),
            (Region::Head, "combatRegionHeadChance"),
            (Region::Torso, "combatRegionTorsoChance"),
            (Region::Arms, "combatRegionArmsChance"),
            (Region::Legs, "combatRegionLegsChance"),
            (Region::Feet, "combatRegionFeetChance"),
            (Region::Shoulders, "combatRegionShouldersChance"),
        ]
        .into_iter()
        .map(|(r, k)| {
            (
                r,
                rec.i32(k)
                    .or_else(|| rec.f32(k).map(|v| v as i32))
                    .unwrap_or(0),
            )
        })
        .collect();
        Ok(Self {
            offensive_ability: opt_expr(rec, "offensiveAbilityEquation")?,
            defensive_ability: opt_expr(rec, "defensiveAbilityEquation")?,
            probability_to_hit: opt_expr(rec, "probabilityToHitEquation")?,
            normal_pth: opt_expr(rec, "normalPTHEquation")?,
            physical_damage: opt_expr(rec, "physicalDamageEquation")?,
            physical_duration_damage: opt_expr(rec, "physicalDurationDamageEquation")?,
            pierce_damage: opt_expr(rec, "pierceDamageEquation")?,
            magical_damage: opt_expr(rec, "magicalDamageEquation")?,
            magical_duration_damage: opt_expr(rec, "magicalDurationDamageEquation")?,
            physical_damage_percentage: opt_expr(rec, "physicalDamagePercentage")?,
            physical_damage_bonus: opt_expr(rec, "physicalDamageBonus")?,
            physical_defense_dlep: opt_expr(rec, "physcialDamageDefenseEquationDLEP")?,
            physical_defense_dgp: opt_expr(rec, "physicalDamageDefenseEquationDGP")?,
            melee_block: opt_expr(rec, "meleeBlockEquation")?,
            projectile_block: opt_expr(rec, "projectileBlockEquation")?,
            shield_dgb: opt_expr(rec, "shieldDamageReductionEquationDGB")?,
            shield_dleb: opt_expr(rec, "shieldDamageReductionEquationDLEB")?,
            physics_strength: opt_expr(rec, "physicsStrengthEquation")?,
            physics_strength_min: f("physicsStrengthMin"),
            physics_strength_max: f("physicsStrengthMax"),
            pth_minimum: rec.f32("pthMinimum").unwrap_or(66.0),
            pth_tiers: tiers,
            regions,
        })
    }

    /// The stock `combatformulas.dbr` (as merged base+expansions), for tests
    /// that run without game data.
    #[cfg(test)]
    pub(crate) fn stock() -> Self {
        let p = |s: &str| Some(Expr::parse_with(s, &CombatVars::slot).ok().unwrap());
        Self {
            offensive_ability: p(
                "(offensiveAbilityDV + (characterLevelDV * 12) + ((dexterityDV + bonusDV) *0.5)) * (1 + (offensiveAbilityModifierDV / 100))+53",
            ),
            defensive_ability: p(
                "(defensiveAbilityDV + (characterLevelDV * 12) + ((strengthDV + bonusDV) *0.5)) * (1 + (defensiveAbilityModifierDV / 100))+53",
            ),
            probability_to_hit: p(
                "((((offensiveAbilityDV/((defensiveAbilityDV/3.5)+offensiveAbilityDV))*300)*0.3)+(((((offensiveAbilityDV*3.25)+10000) - (defensiveAbilityDV*3.25))/100)*0.7))-50",
            ),
            normal_pth: p("probabilityToHitDV/70"),
            physical_damage: p("(physicalDamageDV*((dexterityDV/245)+1))"),
            physical_duration_damage: p("(physicalDamageDV*((dexterityDV/215)+1))"),
            pierce_damage: p("pierceDamageDV*((dexterityDV/245)+1)"),
            magical_damage: p("magicalDamageDV*((intelligenceDV/215)+1)"),
            magical_duration_damage: p("magicalDamageDV*((intelligenceDV/200)+1)"),
            physical_damage_percentage: p("(physicalDamageDV*((dexterityDV/245)+1))"),
            physical_damage_bonus: p("0"),
            physical_defense_dlep: p("physicalDamageDV * (1 - sumAbsorptionDV)"),
            physical_defense_dgp: p(
                "(sumProtectionDV * (1 - sumAbsorptionDV)) + (physicalDamageDV - sumProtectionDV)",
            ),
            melee_block: p("(blockChanceDV + blockChanceModifierDV)"),
            projectile_block: p("(blockChanceDV + blockChanceModifierDV)"),
            shield_dgb: p("damageDV - (shieldDefenseDV * (shieldAbsorptionDV / 100))"),
            shield_dleb: p("damageDV * ((100 - shieldAbsorptionDV) / 100 )"),
            physics_strength: p("(2*(damage/(maxLife*.3)))+4"),
            physics_strength_min: 7.0,
            physics_strength_max: 15.0,
            pth_minimum: 55.0,
            pth_tiers: [
                (70.0, 1.0),
                (90.0, 1.1),
                (105.0, 1.2),
                (120.0, 1.3),
                (130.0, 1.4),
                (135.0, 1.5),
            ],
            regions: vec![
                (Region::FullyProtected, 0),
                (Region::Unprotected, 0),
                (Region::Head, 15),
                (Region::Torso, 26),
                (Region::Arms, 12),
                (Region::Legs, 20),
                (Region::Feet, 12),
                (Region::Shoulders, 15),
            ],
        }
    }
}

/// Values the `CombatManager` equations can see (`ResolveEquationVariable`).
/// Unset variables read 0 like the engine.
#[derive(Clone, Copy, Default)]
pub struct CombatVars {
    pub physical_damage: f32,
    pub pierce_damage: f32,
    pub magical_damage: f32,
    pub sum_protection: f32,
    pub sum_absorption: f32,
    pub bonus: f32,
    pub offensive_ability: f32,
    pub offensive_ability_modifier: f32,
    pub defensive_ability: f32,
    pub defensive_ability_modifier: f32,
    pub probability_to_hit: f32,
    pub block_chance: f32,
    pub block_chance_modifier: f32,
    pub damage_dv: f32,
    pub shield_defense: f32,
    pub shield_absorption: f32,
    /// `damage` (physics strength input).
    pub damage: f32,
    /// `strengthDV` = effective Physique.
    pub strength: f32,
    /// `dexterityDV` = effective Cunning.
    pub dexterity: f32,
    /// `intelligenceDV` = effective Spirit.
    pub intelligence: f32,
    pub character_level: f32,
    pub max_life: f32,
}

impl CombatVars {
    const NAMES: [&'static str; 22] = [
        "physicaldamagedv",
        "piercedamagedv",
        "magicaldamagedv",
        "sumprotectiondv",
        "sumabsorptiondv",
        "bonusdv",
        "offensiveabilitydv",
        "offensiveabilitymodifierdv",
        "defensiveabilitydv",
        "defensiveabilitymodifierdv",
        "probabilitytohitdv",
        "blockchancedv",
        "blockchancemodifierdv",
        "damagedv",
        "shielddefensedv",
        "shieldabsorptiondv",
        "damage",
        "strengthdv",
        "dexteritydv",
        "intelligencedv",
        "characterleveldv",
        "maxlife",
    ];

    pub fn slot(name: &str) -> Option<u8> {
        Self::NAMES
            .iter()
            .position(|k| name.eq_ignore_ascii_case(k))
            .map(|i| i as u8)
    }

    fn values(&self) -> [f32; 22] {
        [
            self.physical_damage,
            self.pierce_damage,
            self.magical_damage,
            self.sum_protection,
            self.sum_absorption,
            self.bonus,
            self.offensive_ability,
            self.offensive_ability_modifier,
            self.defensive_ability,
            self.defensive_ability_modifier,
            self.probability_to_hit,
            self.block_chance,
            self.block_chance_modifier,
            self.damage_dv,
            self.shield_defense,
            self.shield_absorption,
            self.damage,
            self.strength,
            self.dexterity,
            self.intelligence,
            self.character_level,
            self.max_life,
        ]
    }

    pub fn eval(&self, e: &Expr) -> f32 {
        e.eval_slots(&self.values())
    }

    pub(crate) fn for_character(acc: &CharAttrAccumulator, level: i32) -> Self {
        Self {
            strength: acc.get(CharAttr::Physique),
            dexterity: acc.get(CharAttr::Cunning),
            intelligence: acc.get(CharAttr::Spirit),
            character_level: level as f32,
            max_life: acc.get(CharAttr::Life),
            ..Default::default()
        }
    }
}

impl CombatFormulas {
    /// `DesignerCalculateOffensiveAbility(bonus)`:
    /// `max(eq - offensiveAbilityDebuff, 0)` where the debuff is the
    /// duration-damage manager's `OffensiveAbility` (22) total.
    pub fn offensive_ability(
        &self,
        acc: &CharAttrAccumulator,
        level: i32,
        bonus: f32,
        debuff: f32,
    ) -> f32 {
        let mut v = CombatVars::for_character(acc, level);
        v.bonus = bonus;
        v.offensive_ability = acc.get(CharAttr::OffensiveAbility);
        v.offensive_ability_modifier = acc.get(CharAttr::OffensiveAbilityModifier);
        let r = self.offensive_ability.as_ref().map_or(0.0, |e| v.eval(e));
        (r - debuff).max(0.0)
    }

    /// `DesignerCalculateDefensiveAbility(bonus)`;
    /// `TakeAttack` always passes bonus 0.
    pub fn defensive_ability(
        &self,
        acc: &CharAttrAccumulator,
        level: i32,
        bonus: f32,
        debuff: f32,
    ) -> f32 {
        let mut v = CombatVars::for_character(acc, level);
        v.bonus = bonus;
        v.defensive_ability = acc.get(CharAttr::DefensiveAbility);
        v.defensive_ability_modifier = acc.get(CharAttr::DefensiveAbilityModifier);
        let r = self.defensive_ability.as_ref().map_or(0.0, |e| v.eval(e));
        (r - debuff).max(0.0)
    }
}

/// Engine constants from `records/game/gameengine.dbr` that combat reads.
#[derive(Clone)]
pub struct EngineConstants {
    /// Resistance cap per difficulty (`playerDefenseCap`, Normal/Elite/Ultimate);
    /// returned by `Player::GetDefenseAttributeCap`.
    pub player_defense_cap: [f32; 3],
    pub monster_defense_cap: [f32; 3],
    pub player_pet_defense_cap: [f32; 3],
    pub player_reflect_cap: f32,
    /// Absorption % given to every armor piece (`armorDefensiveAbsorption`,
    /// read by `DefenseAttribute_BaseProtectionAbsorption::LoadFromTable`).
    pub armor_absorption: f32,
}

impl EngineConstants {
    pub fn from_record(rec: &Record) -> Self {
        let tri = |k: &str| {
            let v = rec.f32s(k);
            let g = |i: usize| v.get(i).or(v.last()).copied().unwrap_or(0.0);
            [g(0), g(1), g(2)]
        };
        Self {
            player_defense_cap: tri("playerDefenseCap"),
            monster_defense_cap: tri("monsterDefenseCap"),
            player_pet_defense_cap: tri("playerPetDefenseCap"),
            player_reflect_cap: rec.f32("playerReflectCap").unwrap_or(0.0),
            armor_absorption: rec.f32("armorDefensiveAbsorption").unwrap_or(0.0),
        }
    }
}

/// Base character values: the `CharAttributeStore_Bio` loaded from the
/// creature record (`CharAttributeStore_Bio::Load` reads exactly
/// [`BIO_STORE_ATTRS`], so every other `character*` field of a creature record - dodge, deflect,
/// energy absorption, light radius, base attack speed - never reaches a monster's totals),
/// optionally overridden by a bio equation record (`characterAttributeEquations`).
///
/// Regen: `CharacterBio::InitialUpdate` runs `CharacterBio::EvaluateEquations` once the character's
/// level is set, and that writes every equation's result back as the store's base value, the regen
/// equations included. They are evaluated with `elapsedTime` = 0 (the bio's initial value) and
/// every `*Regen*` / `*Total` / `physique` / `intelligence` variable 0, so the stock equations
/// (all `* elapsedTime`) give a base regen of 0 and the creature record's flat
/// `characterLifeRegen` / `characterManaRegen` never count. The regen equations themselves are the
/// bio equation record's, or without one `playerresourcebehavior.dbr`'s
/// ([`PlayerRegen`]); a creature's own flat field is not an equation.
#[derive(Clone, Default)]
pub struct BioStore {
    pub base: CharAttrAccumulator,
    /// The record's flat regen values, restored when a bio record leaves a regen equation unset
    /// (the store keeps the flat value then).
    flat_regen: [f32; 2],
}

/// The attributes `CharAttributeStore_Bio::Load` reads from a creature record.
pub(crate) const BIO_STORE_ATTRS: [CharAttr; 13] = [
    CharAttr::Physique,
    CharAttr::Cunning,
    CharAttr::Spirit,
    CharAttr::Life,
    CharAttr::Energy,
    CharAttr::LifeRegen,
    CharAttr::EnergyRegen,
    CharAttr::Constitution,
    CharAttr::RunSpeed,
    CharAttr::AttackSpeed,
    CharAttr::CastSpeed,
    CharAttr::OffensiveAbility,
    CharAttr::DefensiveAbility,
];

/// Slots `CharacterBio::EvaluateEquations` fills from the bio
/// equation record, in order.
pub(crate) const BIO_EQUATION_SLOTS: [(CharAttr, &str); 9] = [
    (CharAttr::Physique, "characterStrength"),
    (CharAttr::Cunning, "characterDexterity"),
    (CharAttr::Spirit, "characterIntelligence"),
    (CharAttr::Life, "characterLife"),
    (CharAttr::Energy, "characterMana"),
    (CharAttr::OffensiveAbility, "characterOffensiveAbility"),
    (CharAttr::DefensiveAbility, "characterDefensiveAbility"),
    (CharAttr::LifeRegen, "characterLifeRegen"),
    (CharAttr::EnergyRegen, "characterManaRegen"),
];

impl BioStore {
    /// The [`BIO_STORE_ATTRS`] values of a creature record (index 0 of arrays; every shipped
    /// record holds one value, `CharAttributeStore_Bio` would pick the difficulty's entry). The
    /// regen base is 0 (see the type's doc); the flat value waits for [`Self::apply_equations`].
    pub fn from_record(rec: &Record) -> Self {
        let mut base = CharAttrAccumulator::default();
        for d in family(AttrFamily::CharacterValue) {
            let (Some(field), Some(attr)) = (d.value, d.char_attr()) else {
                continue;
            };
            if !BIO_STORE_ATTRS.contains(&attr) {
                continue;
            }
            // A field can hold an equation string in bio records; flat
            // numbers only here.
            if let Some(v) = rec
                .get(field)
                .and_then(|vs| vs.first())
                .and_then(RawValue::as_f32)
            {
                base.value[attr as usize] = v;
            }
        }
        let flat_regen = [
            base.value[CharAttr::LifeRegen as usize],
            base.value[CharAttr::EnergyRegen as usize],
        ];
        base.value[CharAttr::LifeRegen as usize] = 0.0;
        base.value[CharAttr::EnergyRegen as usize] = 0.0;
        Self { base, flat_regen }
    }

    /// Replaces the base values by a bio equation record's at `char_level` (`charLevel`
    /// variable `CharacterBio::ResolveEquationVariable`), like `EvaluateEquations` does, the regen ones too (every
    /// other variable is 0 then, `elapsedTime` included). A regen equation the record leaves unset keeps the
    /// creature record's flat value and regens nothing.
    pub(crate) fn apply_equations(&mut self, bio: &BioBake, char_level: i32) -> Result<()> {
        self.base.value[CharAttr::LifeRegen as usize] = self.flat_regen[0];
        self.base.value[CharAttr::EnergyRegen as usize] = self.flat_regen[1];
        if let Some(field) = bio.bad {
            bail!(field);
        }
        for ((attr, _), v) in BIO_EQUATION_SLOTS.iter().zip(bio.base_at(char_level)) {
            if let Some(v) = v {
                self.base.value[*attr as usize] = v;
            }
        }
        Ok(())
    }
}

/// The variables of a bio equation, in slot order ([`BioBake`]): the equations read them by name in any case.
/// `charLevel` is set when the base values are evaluated, all of them (with `elapsedTime` 1) in `apply_regen`.
const BIO_VARS: [&str; 10] = [
    "charlevel",
    "liferegen",
    "liferegenmod",
    "lifetotal",
    "manaregen",
    "manaregenmod",
    "manatotal",
    "physique",
    "intelligence",
    "elapsedtime",
];

/// A bio equation record ([`BIO_EQUATION_SLOTS`]) parsed once ([`bio_bake`]) with its base values per character
/// level.
pub(crate) struct BioBake {
    /// The equation of each slot; `None` when the record leaves it absent or empty.
    eqs: [Option<Expr>; 9],
    /// The first slot's field whose equation does not parse.
    bad: Option<&'static str>,
    /// Each level's evaluated slots (`CharacterBio::EvaluateEquations`).
    levels: Mutex<HashMap<i32, [Option<f32>; 9]>>,
}

/// `bio`'s [`BioBake`].
pub(crate) fn bio_bake(bio: &Record) -> Derived<'static, BioBake> {
    static BAKES: Side<BioBake> = Side::new();
    BAKES.get_or_fresh(bio, || BioBake::new(bio))
}

impl BioBake {
    fn new(bio: &Record) -> Self {
        let slot = |n: &str| {
            BIO_VARS
                .iter()
                .position(|v| n.eq_ignore_ascii_case(v))
                .map(|i| i as u8)
        };
        let mut eqs = [const { None }; 9];
        let mut bad = None;
        for (i, (_, field)) in BIO_EQUATION_SLOTS.iter().enumerate() {
            let Some(src) = bio.get(field).and_then(|v| v.first()) else {
                continue;
            };
            match src {
                RawValue::Str(s) if !s.is_empty() => match Expr::parse_with(s, &slot) {
                    Ok(e) => eqs[i] = Some(e),
                    Err(_) => {
                        bad.get_or_insert(*field);
                    }
                },
                RawValue::Str(_) => {}
                other => eqs[i] = Some(Expr::num(other.as_f32().unwrap_or(0.0))),
            }
        }
        Self {
            eqs,
            bad,
            levels: Mutex::default(),
        }
    }

    /// The slots' values at `char_level`: every variable but `charLevel` is 0.
    fn base_at(&self, char_level: i32) -> [Option<f32>; 9] {
        *self.levels.lock().entry(char_level).or_insert_with(|| {
            let mut vars = [0.0; BIO_VARS.len()];
            vars[0] = char_level as f32;
            self.eqs
                .each_ref()
                .map(|e| e.as_ref().map(|e| e.eval_slots(&vars)))
        })
    }

    /// `CharacterBio::Update` evaluates both custom equations with the accumulated attributes and
    /// `CharacterBio::ResolveEquationVariable`'s other inputs. Each missing equation returns 0,
    /// not the player-resource rate. Store the rates evaluated at `elapsedTime = 1`.
    pub(crate) fn apply_regen(&self, sheet: &mut CharacterSheet, acc: &CharAttrAccumulator) {
        let vars = [
            sheet.level as f32,
            sheet.life_regen,
            acc.modifier[CharAttr::LifeRegen as usize],
            sheet.life,
            sheet.energy_regen,
            acc.modifier[CharAttr::EnergyRegen as usize],
            sheet.usable_energy(),
            sheet.physique,
            sheet.spirit,
            1.0,
        ];
        let eval = |i: usize| self.eqs[i].as_ref().map_or(0.0, |e| e.eval_slots(&vars));
        sheet.life_regen_per_sec = eval(7);
        sheet.energy_regen_per_sec = eval(8);
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct AllocatedPoints {
    pub physique: u32,
    pub cunning: u32,
    pub spirit: u32,
}

impl BioStore {
    /// `Character::IncrementBase{Strength,Dexterity,Intelligence}` add `*Increment` to the bio
    /// store. Base life and energy come from [`Self::update_health_and_mana`].
    pub fn allocate(&mut self, levels: &LevelTable, pts: AllocatedPoints) {
        // One command per point, each `value += (float)increment`; a corrupt save's counts are
        // capped at MAX_ALLOCATED so the loop stays bounded.
        const MAX_ALLOCATED: u32 = 10_000;
        let b = &mut self.base.value;
        let mut add = |a: CharAttr, n: u32, inc: i32| {
            for _ in 0..n.min(MAX_ALLOCATED) {
                b[a as usize] += inc as f32;
            }
        };
        add(CharAttr::Physique, pts.physique, levels.strength_increment);
        add(CharAttr::Cunning, pts.cunning, levels.dexterity_increment);
        add(CharAttr::Spirit, pts.spirit, levels.intelligence_increment);
    }

    /// `CharacterBio::UpdateHealthAndMana` (a player's `CharacterBio::InitialUpdate`): the base life and energy are
    /// rebuilt from the base attributes over the pc record's `original` Physique / Cunning / Spirit / Life / Energy,
    /// `life = ((max(Δphysique, 0) × life/physique + life₀) + max(Δcunning, 0) × life/cunning) + max(Δspirit, 0) ×
    /// life/spirit`, `energy = max(Δspirit, 0) × energy/spirit + energy₀` (f32, this order). So a save whose stored
    /// life / energy disagree with its attributes (an attribute off the increment grid) shows the rebuilt values.
    pub fn update_health_and_mana(&mut self, rates: &AttributeRates, original: [f32; 5]) {
        let b = &mut self.base.value;
        let gain = |a: CharAttr, o: f32| (b[a as usize] - o).max(0.0);
        let dp = gain(CharAttr::Physique, original[0]);
        let dc = gain(CharAttr::Cunning, original[1]);
        let ds = gain(CharAttr::Spirit, original[2]);
        b[CharAttr::Life as usize] = dp * rates.life_per_physique
            + original[3]
            + dc * rates.life_per_cunning
            + ds * rates.life_per_spirit;
        b[CharAttr::Energy as usize] = ds * rates.energy_per_spirit + original[4];
    }
}

#[derive(Clone, PartialEq, Default)]
pub struct CharacterSheet {
    pub level: i32,
    pub physique: f32,
    pub cunning: f32,
    pub spirit: f32,
    pub life: f32,
    pub energy: f32,
    /// Energy held by active toggled skills (`Character::GetReserveMana`:
    /// reserve × (1 − reduction %)).
    pub energy_reserve: f32,
    /// Raw `characterLifeRegen` / `characterManaRegen` attributes (inputs of
    /// the regen equations, not per-second values).
    pub life_regen: f32,
    pub energy_regen: f32,
    /// Per-second regeneration the character window shows and the bio adds
    /// each update (`CharacterBio::GetLifeRegenValue` / `GetManaRegenValue`
    /// at elapsedTime 1): the player's `playerresourcebehavior.dbr` equations
    /// ([`CharacterSheet::apply_player_regen`]) or a creature's bio equations
    /// ([`BioBake::apply_regen`]); the raw attribute until those equations run.
    pub life_regen_per_sec: f32,
    pub energy_regen_per_sec: f32,
    pub offensive_ability: f32,
    pub defensive_ability: f32,
    pub dodge: f32,
    pub deflect: f32,
    /// `characterHealIncreasePercent` raw modifier total (`CharacterBio::GetBonusLifeAmount` reads the bio
    /// accumulator's modifier slot, not `GetValue`): flat, % and over-time heals × (1 + this %).
    pub heal_increase: f32,
    /// `characterEnergyAbsorptionPercent` total (`Character::GetTotalCharAttribute(26)`,
    /// the sheet's Energy Absorption row `CharacterWindow::UpdatePage2`).
    pub energy_absorption: f32,
    /// `characterDefensiveBlockRecoveryReduction` total (the sheet's Block
    /// Recovery row, `GetTotalCharAttribute(25)` capped at 100;
    /// `CharacterWindow::UpdatePage3`).
    pub block_recovery_reduction: f32,
    /// `characterPercentHealIncreaseModifier` raw modifier total (same read): adds to the above
    /// for the instant % heal only.
    pub percent_heal_increase: f32,
    /// `characterConstitutionModifier` total (`GetTotalCharModifier(10)`, the
    /// sheet's Constitution Bonus row `CharacterWindow::UpdatePage2`).
    pub constitution_modifier: f32,
    /// Constitution limit (`GetConstitutionLimit` = `CharAttributeAccumulator::GetValue(10)`).
    pub constitution: f32,
    /// `characterLifeModifier` / `characterManaModifier` raw modifier totals (`GetModifier(4)` / `(5)`).
    /// `CharacterBio::UpdateResources` compares each (and the constitution's) with the last refresh's;
    /// `CharacterBio::Update` then keeps the current value as the same fraction of the new maximum. A change of the
    /// maximum from a flat source leaves the current value as it is.
    pub life_modifier: f32,
    pub energy_modifier: f32,
    /// `characterIncreasedExperience` (`CharAttributeAccumulator::GetValue(55)`):
    /// every experience gain + round(xp × this %) (
    /// `Character::ReceiveExperience`).
    pub experience_bonus: f32,
    /// `characterIncreasedGold` (`CharAttributeAccumulator::GetValue(56)`):
    /// every gold pickup + floor(gold × this % + 0.5) (
    /// `Character::TakeBonus`, the bonus's gold).
    pub gold_bonus: f32,
    /// `characterLightRadius` total (`GetTotalCharAttribute(57)`, the sheet's
    /// Light Radius row), a percentage on the player light's radius
    /// ([`light_radius`]).
    pub light_radius: f32,
    /// A player's bio base values (zero for creatures), the split of the
    /// character window's rollovers.
    pub base: BioBase,
}

/// The player bio's own values next to the totals (Game.dll):
/// `Character::GetBaseCharAttributes` reads the bio's base store
/// (`CharacterBio.baseAttributes`: the pc record, the save's values and the points
/// spent, `IncrementBase*`); `CharacterBio::GetOriginalCharAttribute`
/// the store `CharacterBio.originalAttributes`, loaded from the same pc record
/// (`CharacterBio::Load`) and never incremented.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct BioBase {
    /// Base Physique, Cunning, Spirit, Life, Energy (`GetValue` 1, 2, 3, 4, 5).
    pub attributes: [f32; 5],
    /// Base `characterLifeRegen` / `characterManaRegen` (`GetValue` 6 / 7).
    pub regen: [f32; 2],
    /// The pc record's Physique, Cunning, Spirit.
    pub original: [f32; 3],
}

/// Accumulation order of `CharacterBio::UpdateResources`:
/// bio store -> skills -> misc (item sets) -> game balance ->
/// mutators -> equipment. The profile builders put mutators in `game_balance` after the paks
/// (same order, same raw add).
#[derive(Default)]
pub struct Contributions<'a> {
    /// Skill records at their level index.
    pub skills: &'a [(&'a Record, usize)],
    /// Resolved attributes of each active item set's bonus.
    pub item_sets: Vec<&'a [Attr]>,
    pub game_balance: Vec<(&'a Record, usize)>,
    /// Resolved attributes of each worn item.
    pub equipment: Vec<&'a [Attr]>,
    /// The holder's [`slow_resistance`], known before the skills pass like the engine's defense pre-pass.
    pub slow_resistance: f32,
}

/// The character attributes of resolved item / set attributes.
fn add_attrs(acc: &mut CharAttrAccumulator, attrs: &[Attr]) {
    for a in attrs {
        for (k, v) in &a.values {
            let Some(def) = crate::stat_map::def_of(*k) else {
                continue;
            };
            let Some(attr) = def.char_attr() else {
                continue;
            };
            match def.family {
                AttrFamily::CharacterValue => acc.add_value(attr, *v),
                AttrFamily::CharacterModifier => acc.add_modifier(attr, *v),
                AttrFamily::CharacterMultiplier => acc.add_multiplier(attr, *v),
                _ => {}
            }
        }
    }
}

/// Builds the final accumulator. Only the skill, item-set and equipment
/// passes convert attribute gains to life/energy; game balance and mutators
/// add raw values.
pub fn accumulate(
    bio: &BioStore,
    rates: &AttributeRates,
    c: &Contributions,
) -> CharAttrAccumulator {
    let mut acc = bio.base.clone();
    acc.slow_resistance = c.slow_resistance;
    acc.contribute(rates, |a| {
        for (sk, li) in c.skills {
            a.add_record(sk, *li);
        }
    });
    acc.contribute(rates, |a| c.item_sets.iter().for_each(|s| add_attrs(a, s)));
    for &(rec, li) in &c.game_balance {
        acc.add_record(rec, li);
    }
    acc.contribute(rates, |a| c.equipment.iter().for_each(|s| add_attrs(a, s)));
    acc
}

/// `records/game/playerresourcebehavior.dbr` `lifeRegenEquation` /
/// `manaRegenEquation`, evaluated by `CharacterBio::GetLifeRegenValue` /
/// `GetManaRegenValue` with `CharacterBio::ResolveEquationVariable`'s
/// variables: `lifeRegen`/`manaRegen` = total regen attribute,
/// `physique`, `intelligence` = total Physique / Spirit, `elapsedTime` in
/// seconds. `CharacterBio::Update` adds the result every tick.
#[derive(Clone, Default)]
pub struct PlayerRegen {
    pub life: Option<Expr>,
    pub mana: Option<Expr>,
}

impl PlayerRegen {
    /// The equations parse with slots 0 = `physique`, 1 = `intelligence`, 2 = `elapsedTime` and 3 = the regen
    /// variable (`lifeRegen` / `manaRegen`).
    pub fn from_record(rec: &Record) -> Self {
        let p = |k: &str, regen_var: &str| {
            let slot = |n: &str| {
                ["physique", "intelligence", "elapsedtime", regen_var]
                    .iter()
                    .position(|v| n.eq_ignore_ascii_case(v))
                    .map(|i| i as u8)
            };
            rec.str(k).and_then(|s| Expr::parse_with(s, &slot).ok())
        };
        Self {
            life: p("lifeRegenEquation", "liferegen"),
            mana: p("manaRegenEquation", "manaregen"),
        }
    }
}

impl PlayerRegen {
    fn eval(e: &Expr, regen: f32, physique: f32, intelligence: f32) -> f32 {
        e.eval_slots(&[physique, intelligence, 1.0, regen])
    }

    /// `CharacterBio::GetLifeRegenValue(regen, mod, 1)`: the
    /// life equation at elapsedTime 1 with `lifeRegen` = `regen` (no equation: 0).
    pub(crate) fn life_value(&self, regen: f32, physique: f32, intelligence: f32) -> f32 {
        self.life
            .as_ref()
            .map_or(0.0, |e| Self::eval(e, regen, physique, intelligence))
    }

    /// `CharacterBio::GetManaRegenValue(regen, mod, 1, intelligence)`:
    /// the mana equation with `manaRegen` = `regen`; a non-zero
    /// `intelligence` replaces the bio's for the call.
    pub(crate) fn mana_value(&self, regen: f32, physique: f32, intelligence: f32) -> f32 {
        self.mana
            .as_ref()
            .map_or(0.0, |e| Self::eval(e, regen, physique, intelligence))
    }
}

impl CharacterSheet {
    pub fn usable_energy(&self) -> f32 {
        (self.energy - self.energy_reserve).max(0.0)
    }

    pub(crate) fn apply_player_regen(&mut self, eq: &PlayerRegen) {
        let (phys, spirit) = (self.physique, self.spirit);
        if eq.life.is_some() {
            self.life_regen_per_sec = eq.life_value(self.life_regen, phys, spirit);
        }
        if eq.mana.is_some() {
            self.energy_regen_per_sec = eq.mana_value(self.energy_regen, phys, spirit);
        }
    }

    pub fn compute(acc: &CharAttrAccumulator, level: i32, formulas: &CombatFormulas) -> Self {
        Self {
            level,
            physique: acc.get(CharAttr::Physique),
            cunning: acc.get(CharAttr::Cunning),
            spirit: acc.get(CharAttr::Spirit),
            life: acc.get(CharAttr::Life),
            energy: acc.get(CharAttr::Energy),
            energy_reserve: acc.get(CharAttr::EnergyReserve)
                * (1.0 - acc.get(CharAttr::EnergyReserveReduction) * 0.01),
            life_regen: acc.get(CharAttr::LifeRegen),
            energy_regen: acc.get(CharAttr::EnergyRegen),
            life_regen_per_sec: acc.get(CharAttr::LifeRegen),
            energy_regen_per_sec: acc.get(CharAttr::EnergyRegen),
            offensive_ability: formulas.offensive_ability(acc, level, 0.0, 0.0),
            defensive_ability: formulas.defensive_ability(acc, level, 0.0, 0.0),
            dodge: acc.get(CharAttr::Dodge),
            deflect: acc.get(CharAttr::DeflectProjectile),
            heal_increase: acc.modifier[CharAttr::HealIncrease as usize],
            energy_absorption: acc.get(CharAttr::EnergyAbsorption),
            block_recovery_reduction: acc.get(CharAttr::BlockRecoveryReduction),
            percent_heal_increase: acc.modifier[CharAttr::PercentHealIncrease as usize],
            constitution_modifier: acc.modifier[CharAttr::Constitution as usize],
            constitution: acc.get(CharAttr::Constitution),
            life_modifier: acc.modifier[CharAttr::Life as usize],
            energy_modifier: acc.modifier[CharAttr::Energy as usize],
            experience_bonus: acc.get(CharAttr::IncreasedExperience),
            gold_bonus: acc.get(CharAttr::IncreasedGold),
            light_radius: acc.get(CharAttr::LightRadius),
            base: BioBase::default(),
        }
    }
}

/// The player light's radius: its record's `radius` (`Light::GetRadius`,
/// kept by `Player::Load` in `Player.baseLightRadius`) × (1 + `characterLightRadius` total %
/// / 100) (`Player::UpdateSelf`). Nothing clamps it (a negative total shrinks the light).
pub fn light_radius(base: f32, total_pct: f32) -> f32 {
    (total_pct * 0.01 + 1.0) * base
}

pub fn record_resistances(rec: &Record) -> Resistances {
    expand_resistances(|f| rec.f32(f.as_str()).unwrap_or(0.0))
}

/// The entries of [`expand_resistances`]: at most one per `Defense` definition, three of which (all, elemental,
/// total speed) expand to 10, 3 and 4 entries.
pub type Resistances = ArrayVec<(CombatType, f32), 48>;

const _: () = {
    let (start, end) = crate::catalog::FAMILY_RANGES[AttrFamily::Defense as usize];
    assert!(end - start + 14 <= 48);
};

/// The `defensiveX` resistances of a field reading `get` as `(type, value)`,
/// expanding the all / elemental / total speed groups like the engine (
/// `DefenseAttributeAbs_AllResistance::AddToAccumulator`,
/// `DefenseAttributeAbs_TotalSpeed::AddToAccumulator`); zero fields are
/// left out.
pub(crate) fn expand_resistances(get: impl Fn(gd_formats::sym::Sym) -> f32) -> Resistances {
    let mut out = ArrayVec::new();
    for d in family(AttrFamily::Defense) {
        let (Some(field), Some(ty)) = (crate::stat_map::syms(d).value, d.combat_type()) else {
            continue;
        };
        let v = get(field);
        if v == 0.0 {
            continue;
        }
        match ty {
            CombatType::TotalDamageModifier => {
                out.extend(CombatType::ALL_RESISTANCES.iter().map(|t| (*t, v)))
            }
            CombatType::Elemental => out.extend(CombatType::ELEMENTAL.iter().map(|t| (*t, v))),
            CombatType::TotalSpeed => out.extend(
                [
                    CombatType::TotalSpeed,
                    CombatType::AttackSpeed,
                    CombatType::CastSpeed,
                    CombatType::RunSpeed,
                ]
                .iter()
                .map(|t| (*t, v)),
            ),
            t => out.push((t, v)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test_case]
    fn get_value_exact() {
        let mut a = CharAttrAccumulator::default();
        a.add_value(CharAttr::Life, 250.0);
        a.add_modifier(CharAttr::Life, 10.0);
        // ((10*0.01+1)*250*100)*0.01
        assert!(a.get(CharAttr::Life) == ((10.0f32 * 0.01 + 1.0) * 250.0 * 100.0) * 0.01);
        a.add_multiplier(CharAttr::Life, 50.0);
        assert!(a.get(CharAttr::Life) == ((10.0f32 * 0.01 + 1.0) * 250.0 * 150.0) * 0.01);
        a.add_multiplier(CharAttr::Life, -200.0); // multiplier floors at 0
        assert!(a.get(CharAttr::Life) == 0.0);
        let mut b = CharAttrAccumulator::default();
        b.add_value(CharAttr::RunSpeed, -20.0);
        b.add_modifier(CharAttr::RunSpeed, 50.0); // negative values move toward 0... by + |v|*mod
        assert!(b.get(CharAttr::RunSpeed) == (((20.0f32 * 50.0) * 0.01) + -20.0) * 100.0 * 0.01);
    }

    #[test_case]
    fn attribute_gains_give_life() {
        let rates = AttributeRates {
            life_per_physique: 2.5,
            life_per_cunning: 1.0,
            life_per_spirit: 1.5,
            energy_per_spirit: 2.0,
        };
        let mut a = CharAttrAccumulator::default();
        a.add_value(CharAttr::Physique, 50.0);
        a.add_value(CharAttr::Life, 250.0);
        a.contribute(&rates, |a| {
            a.add_value(CharAttr::Physique, 10.0);
            a.add_value(CharAttr::Spirit, 4.0);
            a.add_modifier(CharAttr::Physique, 10.0); // 10% of all 60 Physique
        });
        // Physique 50 -> 66: +16 * 2.5 = 40 life; Spirit +4: +6 life, +8 energy.
        assert!(a.value[CharAttr::Life as usize] == 296.0);
        assert!(a.value[CharAttr::Energy as usize] == 8.0);
    }

    #[test_case]
    fn oa_da_level1() {
        let f = CombatFormulas::stock();
        let mut a = CharAttrAccumulator::default();
        for (k, v) in [
            (CharAttr::Physique, 50.0),
            (CharAttr::Cunning, 50.0),
            (CharAttr::OffensiveAbility, 65.0),
            (CharAttr::DefensiveAbility, 65.0),
        ] {
            a.add_value(k, v);
        }
        // (65 + 1*12 + (50 + 0)*0.5) * (1 + 0/100) + 53
        assert!(f.offensive_ability(&a, 1, 0.0, 0.0) == 155.0);
        assert!(f.defensive_ability(&a, 1, 0.0, 0.0) == 155.0);
        assert!(f.offensive_ability(&a, 1, 0.0, 200.0) == 0.0);
        a.add_value(CharAttr::OffensiveAbilityModifier, 10.0);
        assert!(f.offensive_ability(&a, 1, 0.0, 0.0) == 102.0 * 1.1 + 53.0);
    }
}
