//! The jitter of an item's pet bonus (`PetBonus::Load` with the item's seed and a jitter percentage).
//!
//! Who passes what: `ItemEquipment::CreateItemPetBonus` loads the base record's `petBonusName` with 20 %, the prefix's
//! and the suffix's with their `lootRandomizerJitter` (`ItemEquipment::InitializeItem`); `ItemArtifact::InitializeItem`
//! the relic's own with 20 % and its completion bonus's with that bonus record's `lootRandomizerJitter`. Every other
//! `PetBonus::Load` (skills, buffs, sets, components, augments, the ascendant affix) passes seed 0 and jitter 0, which
//! changes nothing, and `GameEngine::SetPetBonus` / `GameEngine::InstallPetBonus` reload a bonus with the seed and
//! jitter it was created with.
//!
//! The draws: `PetBonus::Load` seeds its `AttributePak` with the item seed's first Park-Miller step ([`item_stream`])
//! and `AttributePak::LoadFromTable` passes the percentage to the `_Skill` stores in this order, all drawing from that
//! one stream (`AttributePak::SetRandomGen` gives it to exactly these; the `_Min` / `_Max` stores only compute bounds):
//! - `CharAttributeStore_Skill::Load`: an attribute whose creator is passed the percentage jitters its per level list
//!   with `CharAttribute::AddJitter` ([`CHAR_JITTER`], the store's creation order: an equipment's plus
//!   `characterPercentHealIncreaseModifier`, without the mana limit reserve attributes, which
//!   `CharAttributeStore_SkillPenaltyReduction::Load` creates and does not jitter);
//! - `SkillAttributeStore_Skill::Load`: its six attributes jitter at the end of the load (`SkillAttributeStore::
//!   AddJitter`, `SkillAttribute::AddJitter`);
//! - `DamageAttributeStore_Skill::Load`: [`DAMAGE_LOAD_ORDER`] without the item-only `...Base` classes, every creator
//!   (the taunt and trap ones too) with `AddJitter` of its class;
//! - `RetaliationAttributeStore_Skill::Load`: [`RETALIATION_ORDER`], likewise;
//! - `DefenseAttributeStore_Skill::Load`: [`DEFENSE_JITTER`] (`DefenseAttribute_SkillProtectionAbsorption` jitters only
//!   the prefix / suffix / modifier shares, which a pet bonus has none of; the defense cap classes and
//!   `DefenseAttributeMisc_NegativeDamageMultiplier` are not passed the percentage);
//! - the pak's conversion store (both attributes, `ConversionAttribute::Jitter`: one continuous draw per value, the
//!   percentage unclamped).
//!
//! The primitives are the item side's ([`super::jitter`]): `AddJitter` clamps its percentage to [0, 50] (the
//! conversion jitter does not); a zero value draws nothing (conversions draw for every value); a damage range jitters
//! its minimum, then its (maximum - minimum) span; a list that is one 0 builds no attribute; a damage over time needs
//! its duration list too and jitters only its damage. Each element of a per level list jitters in order, though only
//! the level used is read.
//!
//! The jittered lists go back into a copy of the record under the same field names, because the pet code reads
//! records. Computed once when the owner's pet bonus set is rebuilt. Not validated against numbers from the running
//! game: the draw order and arithmetic come from the decompile alone.
use super::jitter::{item_stream, jitter_continuous, jitter_int, jitter_skill};
use super::resolve::JITTER_CAP;
use crate::attributes::{DAMAGE_LOAD_ORDER, FieldDef, class_def};
use crate::prelude::*;
use crate::stats::nonzero_values;
use anvil_platform::borrow::Cow;
use anvil_platform::slice::SliceExt;
use anvil_platform::sync::LazyLock;
use gd_formats::arz::{RawValue, Record};

/// Character attributes jittered by `CharAttributeStore_Skill::Load`, in creation order.
const CHAR_JITTER: [&str; 32] = [
    "characterStrength",
    "characterDexterity",
    "characterIntelligence",
    "characterLife",
    "characterMana",
    "characterStrengthModifier",
    "characterDexterityModifier",
    "characterIntelligenceModifier",
    "characterLifeModifier",
    "characterManaModifier",
    "characterLifeMultModifier",
    "characterOffensiveAbility",
    "characterDefensiveAbility",
    "characterOffensiveAbilityModifier",
    "characterDefensiveAbilityModifier",
    "characterLifeRegen",
    "characterLifeRegenModifier",
    "characterManaRegenModifier",
    "characterConstitutionModifier",
    "characterHealIncreasePercent",
    "characterPercentHealIncreaseModifier",
    "characterTotalSpeedModifier",
    "characterAttackSpeedModifier",
    "characterAttackSpeedMaxModifier",
    "characterSpellCastSpeedModifier",
    "characterSpellCastSpeedMaxModifier",
    "characterRunSpeedModifier",
    "characterRunSpeedMaxModifier",
    "characterDefensiveBlockRecoveryReduction",
    "characterEnergyAbsorptionPercent",
    "characterDodgePercent",
    "characterDeflectProjectile",
];

/// `RetaliationAttributeStore_Skill::Load`'s creators, in order (all are passed the percentage).
const RETALIATION_ORDER: [&str; 70] = [
    "RetaliationAttributeAbs_Physical",
    "RetaliationAttributeAbsMod_PierceRatio",
    "RetaliationAttributeAbs_Pierce",
    "RetaliationAttributeAbs_Fire",
    "RetaliationAttributeAbs_Cold",
    "RetaliationAttributeAbs_Lightning",
    "RetaliationAttributeAbs_Poison",
    "RetaliationAttributeAbs_Life",
    "RetaliationAttributeAbs_Aether",
    "RetaliationAttributeAbs_Chaos",
    "RetaliationAttributeAbs_ElementalDamage",
    "RetaliationAttributeAbs_PercentCurrentLife",
    "RetaliationAttributeDur_Physical",
    "RetaliationAttributeDur_Bleeding",
    "RetaliationAttributeDur_Fire",
    "RetaliationAttributeDur_Cold",
    "RetaliationAttributeDur_Lightning",
    "RetaliationAttributeDur_Poison",
    "RetaliationAttributeDur_Life",
    "RetaliationAttributeDur_Aether",
    "RetaliationAttributeDur_Chaos",
    "RetaliationAttributeDur_LifeLeach",
    "RetaliationAttributeDur_ManaLeach",
    "RetaliationAttributeAbsMod_TotalDamageModifier",
    "RetaliationAttributeAbsMod_DamageMultiplier",
    "RetaliationAttributeAbsMod_Physical",
    "RetaliationAttributeAbsMod_Pierce",
    "RetaliationAttributeAbsMod_Fire",
    "RetaliationAttributeAbsMod_Cold",
    "RetaliationAttributeAbsMod_Lightning",
    "RetaliationAttributeAbsMod_Poison",
    "RetaliationAttributeAbsMod_Life",
    "RetaliationAttributeAbsMod_Aether",
    "RetaliationAttributeAbsMod_Chaos",
    "RetaliationAttributeAbsMod_Elemental",
    "RetaliationAttributeDurMod_Physical",
    "RetaliationAttributeDurMod_Bleeding",
    "RetaliationAttributeDurMod_Fire",
    "RetaliationAttributeDurMod_Cold",
    "RetaliationAttributeDurMod_Lightning",
    "RetaliationAttributeDurMod_Poison",
    "RetaliationAttributeDurMod_Life",
    "RetaliationAttributeDurMod_Aether",
    "RetaliationAttributeDurMod_Chaos",
    "RetaliationAttributeDurMod_LifeLeach",
    "RetaliationAttributeDurMod_ManaLeach",
    "RetaliationAttributeDur_AttackSpeed",
    "RetaliationAttributeDurMod_AttackSpeed",
    "RetaliationAttributeDur_SpellCastSpeed",
    "RetaliationAttributeDurMod_SpellCastSpeed",
    "RetaliationAttributeDur_RunSpeed",
    "RetaliationAttributeDurMod_RunSpeed",
    "RetaliationAttributeDur_OffensiveAbility",
    "RetaliationAttributeDurMod_OffensiveAbility",
    "RetaliationAttributeDur_DefensiveAbility",
    "RetaliationAttributeDurMod_DefensiveAbility",
    "RetaliationAttributeDur_OffensiveReduction",
    "RetaliationAttributeDurMod_OffensiveReduction",
    "RetaliationAttributeReflex_Stun",
    "RetaliationAttributeAbsMod_Stun",
    "RetaliationAttributeReflex_Sleep",
    "RetaliationAttributeAbsMod_Sleep",
    "RetaliationAttributeReflex_Freeze",
    "RetaliationAttributeAbs_Convert",
    "RetaliationAttributeAbs_Fear",
    "RetaliationAttributeAbs_Confusion",
    "RetaliationAttributeReflex_Trap",
    "RetaliationAttributeReflex_Petrify",
    "RetaliationAttributeReflex_Knockdown",
    "RetaliationAttributeAbsMod_Knockdown",
];

/// `DefenseAttributeStore_Skill::Load`'s creators that are passed the percentage, in order.
const DEFENSE_JITTER: [&str; 75] = [
    "DefenseAttributeMisc_BlockModifier",
    "DefenseAttributeMisc_BlockAmountModifier",
    "DefenseAttributeAbsMod_Protection",
    "DefenseAttributeAbsMod_Absorption",
    "DefenseAttributeAbs_Physical",
    "DefenseAttributeAbs_Pierce",
    "DefenseAttributeAbs_Fire",
    "DefenseAttributeAbs_Cold",
    "DefenseAttributeAbs_Lightning",
    "DefenseAttributeAbs_Poison",
    "DefenseAttributeAbs_Life",
    "DefenseAttributeAbs_Aether",
    "DefenseAttributeAbs_Chaos",
    "DefenseAttributeAbs_ElementalResistance",
    "DefenseAttributeAbs_Bleeding",
    "DefenseAttributeAbs_LifeLeach",
    "DefenseAttributeAbs_ManaLeach",
    "DefenseAttributeAbs_ManaBurn",
    "DefenseAttributeAbs_AllResistance",
    "DefenseAttributeAbsMod_Physical",
    "DefenseAttributeAbsMod_Pierce",
    "DefenseAttributeAbsMod_Fire",
    "DefenseAttributeAbsMod_Cold",
    "DefenseAttributeAbsMod_Lightning",
    "DefenseAttributeAbsMod_Poison",
    "DefenseAttributeAbsMod_Life",
    "DefenseAttributeAbsMod_Aether",
    "DefenseAttributeAbsMod_Chaos",
    "DefenseAttributeAbsMod_Elemental",
    "DefenseAttributeAbsMod_Bleeding",
    "DefenseAttributeAbsMod_LifeLeach",
    "DefenseAttributeAbsMod_ManaLeach",
    "DefenseAttributeDur_Physical",
    "DefenseAttributeDur_Fire",
    "DefenseAttributeDur_Cold",
    "DefenseAttributeDur_Lightning",
    "DefenseAttributeDur_Poison",
    "DefenseAttributeDur_Life",
    "DefenseAttributeDur_Aether",
    "DefenseAttributeDur_Chaos",
    "DefenseAttributeDur_Bleeding",
    "DefenseAttributeDur_LifeLeach",
    "DefenseAttributeDur_ManaLeach",
    "DefenseAttributeDurMod_Physical",
    "DefenseAttributeDurMod_Fire",
    "DefenseAttributeDurMod_Cold",
    "DefenseAttributeDurMod_Lightning",
    "DefenseAttributeDurMod_Poison",
    "DefenseAttributeDurMod_Life",
    "DefenseAttributeDurMod_Aether",
    "DefenseAttributeDurMod_Chaos",
    "DefenseAttributeDurMod_Bleeding",
    "DefenseAttributeDurMod_LifeLeach",
    "DefenseAttributeDurMod_ManaLeach",
    "DefenseAttributeAbs_Disruption",
    "DefenseAttributeAbs_Stun",
    "DefenseAttributeAbsMod_Stun",
    "DefenseAttributeAbs_Freeze",
    "DefenseAttributeAbs_Trap",
    "DefenseAttributeAbs_Petrify",
    "DefenseAttributeAbs_Sleep",
    "DefenseAttributeAbsMod_Sleep",
    "DefenseAttributeAbs_Knockdown",
    "DefenseAttributeAbsMod_Knockdown",
    "DefenseAttributeAbs_Taunt",
    "DefenseAttributeAbs_Fear",
    "DefenseAttributeAbs_Confusion",
    "DefenseAttributeAbs_Convert",
    "DefenseAttributeAbs_TotalSpeed",
    "DefenseAttributeAbs_CrowdControl",
    "DefenseAttributeMisc_Reflect",
    "DefenseAttributeMisc_ReflectModifier",
    "DefenseAttributeAbs_ManaBurnRatio",
    "DefenseAttributeAbs_PercentCurrentLife",
    "DefenseAttributeAbs_PercentReflectionResistance",
];

/// `SkillAttributeStore_Skill::Load`'s attributes, in order.
const SKILL_ORDER: [&str; 6] = [
    "skillCooldownReduction",
    "skillManaCostReduction",
    "skillComboChargeSpendReduction",
    "skillProjectileSpeedModifier",
    "skillCooldownReductionModifier",
    "skillManaCostReductionModifier",
];

/// The (percentage, in type) fields of the conversion store's two attributes.
const CONVERSIONS: [(&str, &str); 2] = [
    ("conversionPercentage", "conversionInType"),
    ("conversionPercentage2", "conversionInType2"),
];

/// How a damage or retaliation class holds its values (`DamageAttributeAbs` / `Dur` / `AbsMod` / `DurMod` /
/// `DamageAttribute_Physical`).
#[derive(Clone, Copy)]
enum Kind {
    Abs,
    Physical,
    Dur,
    AbsMod,
    DurMod,
}

impl Kind {
    fn of(class: &str) -> Kind {
        if class == "DamageAttribute_Physical" {
            Kind::Physical
        } else if class.contains("AbsMod_") {
            Kind::AbsMod
        } else if class.contains("DurMod_") {
            Kind::DurMod
        } else if class.contains("Dur_") {
            Kind::Dur
        } else {
            Kind::Abs
        }
    }
}

enum Step {
    Char(&'static str),
    Skill(&'static str),
    Damage(&'static FieldDef, Kind),
    Defense(&'static str),
    Conversion(&'static str, &'static str),
}

/// Every store's draws in `AttributePak::LoadFromTable` order, resolved once.
static PLAN: LazyLock<Vec<Step>> = LazyLock::new(|| {
    let mut plan: Vec<Step> = CHAR_JITTER.into_iter().map(Step::Char).collect();
    plan.extend(SKILL_ORDER.into_iter().map(Step::Skill));
    for class in DAMAGE_LOAD_ORDER {
        // The skill store's first attribute is the physical damage, not an item's base physical damage.
        let class = match class {
            "DamageAttribute_BasePhysical" => "DamageAttribute_Physical",
            c if c.starts_with("DamageAttributeAbsBase_") => continue,
            c => c,
        };
        plan.push(Step::Damage(class_def(class).unwrap(), Kind::of(class)));
    }
    for class in RETALIATION_ORDER {
        plan.push(Step::Damage(class_def(class).unwrap(), Kind::of(class)));
    }
    for class in DEFENSE_JITTER {
        plan.push(Step::Defense(class_def(class).unwrap().value.unwrap()));
    }
    plan.extend(CONVERSIONS.into_iter().map(|(p, t)| Step::Conversion(p, t)));
    plan
});

/// `(min, max)` lists to `(min, max(max - min, 0))`, reusing the last maximum when the maximum list is shorter
/// (`DamageAttributeAbs::LoadFromTable`).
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

struct Jitter<'a> {
    rec: &'a Record,
    rng: gd_rules::Rng,
    /// The percentage `AddJitter` uses.
    pct: f32,
    /// The jittered lists that differ from the record's.
    edits: Vec<(&'static str, Vec<f32>)>,
}

impl Jitter<'_> {
    fn values(&self, field: Option<&'static str>) -> Vec<f32> {
        field
            .map(|f| nonzero_values(self.rec, f))
            .unwrap_or_default()
    }

    fn put(&mut self, field: Option<&'static str>, old: &[f32], new: Vec<f32>) {
        if let Some(field) = field
            && old != new
        {
            self.edits.push((field, new));
        }
    }

    /// `DamageAttribute*::AddJitter` of a pair list: the minimum, then the span, of each.
    fn pairs(&mut self, pairs: &mut [(f32, f32)]) {
        for p in pairs {
            p.0 = jitter_int(p.0, self.pct, &mut self.rng, false);
            p.1 = jitter_int(p.1, self.pct, &mut self.rng, false);
        }
    }

    fn list(&mut self, list: &mut [f32]) {
        for v in list {
            *v = jitter_int(*v, self.pct, &mut self.rng, false);
        }
    }

    /// The minimum and maximum lists back from jittered pairs.
    fn put_pairs(
        &mut self,
        min: Option<&'static str>,
        max: Option<&'static str>,
        pairs: &[(f32, f32)],
    ) {
        let lo: Vec<f32> = pairs.iter().map(|p| p.0).collect();
        let hi: Vec<f32> = pairs.iter().map(|p| p.0 + p.1).collect();
        let (old_lo, old_hi) = (self.values(min), self.values(max));
        self.put(min, &old_lo, lo);
        self.put(max, &old_hi, hi);
    }

    fn damage(&mut self, d: &'static FieldDef, kind: Kind) {
        match kind {
            Kind::Abs => {
                let mut pairs = ranges(&self.values(d.min), &self.values(d.max));
                if pairs.is_empty() {
                    return;
                }
                self.pairs(&mut pairs);
                self.put_pairs(d.min, d.max, &pairs);
            }
            Kind::Physical => {
                let (min, max) = (Some("offensivePhysicalMin"), Some("offensivePhysicalMax"));
                let mut pairs = ranges(&self.values(min), &self.values(max));
                if pairs.is_empty() {
                    return;
                }
                self.pairs(&mut pairs);
                self.put_pairs(min, max, &pairs);
                let old = self.rec.f32s("offensivePierceRatio");
                let mut ratio = old.clone();
                self.list(&mut ratio);
                self.put(Some("offensivePierceRatio"), &old, ratio);
            }
            Kind::Dur => {
                let mut pairs = ranges(&self.values(d.min), &self.values(d.max));
                let duration = ranges(&self.values(d.duration_min), &self.values(d.duration_max));
                if pairs.is_empty() || duration.is_empty() {
                    return;
                }
                self.pairs(&mut pairs);
                self.put_pairs(d.min, d.max, &pairs);
            }
            Kind::AbsMod => {
                let old = self.values(d.modifier);
                let mut mods = old.clone();
                self.list(&mut mods);
                self.put(d.modifier, &old, mods);
            }
            Kind::DurMod => {
                let (old, old2) = (self.values(d.modifier), self.values(d.duration_modifier));
                if old.is_empty() && old2.is_empty() {
                    return;
                }
                let (mut mods, mut mods2) = (old.clone(), old2.clone());
                self.list(&mut mods);
                self.list(&mut mods2);
                self.put(d.modifier, &old, mods);
                self.put(d.duration_modifier, &old2, mods2);
            }
        }
    }
}

/// `rec` (an item's pet bonus record) as `PetBonus::Load` builds it from the item `seed` and jitter percentage `pct`.
pub fn jittered(rec: &Record, seed: u32, pct: f32) -> Cow<'_, Record> {
    // Every store passes the percentage on only when it is above 0.
    if pct.partial_cmp(&0.0) != Some(core::cmp::Ordering::Greater) {
        return Cow::Borrowed(rec);
    }
    let mut j = Jitter {
        rec,
        rng: item_stream(seed),
        pct: pct.clamp(0.0, JITTER_CAP),
        edits: Vec::new(),
    };
    for step in PLAN.iter() {
        match *step {
            Step::Char(f) => {
                let old = j.values(Some(f));
                let new = old
                    .iter()
                    .map(|&v| jitter_int(v, j.pct, &mut j.rng, true))
                    .collect();
                j.put(Some(f), &old, new);
            }
            Step::Skill(f) => {
                let old = j.values(Some(f));
                let new = old
                    .iter()
                    .map(|&v| jitter_skill(v, j.pct, &mut j.rng))
                    .collect();
                j.put(Some(f), &old, new);
            }
            Step::Damage(d, kind) => j.damage(d, kind),
            Step::Defense(f) => {
                let old = j.values(Some(f));
                let mut new = old.clone();
                j.list(&mut new);
                j.put(Some(f), &old, new);
            }
            Step::Conversion(f, in_type) => {
                let old = j.values(Some(f));
                if old.is_empty() || rec.str(in_type).is_none() {
                    continue;
                }
                let new = old
                    .iter()
                    .map(|&v| jitter_continuous(v, pct, &mut j.rng))
                    .collect();
                j.put(Some(f), &old, new);
            }
        }
    }
    let edits = j.edits;
    if edits.is_empty() {
        return Cow::Borrowed(rec);
    }
    let mut fields = rec.fields().to_vec();
    for (name, values) in edits {
        if let Some(slot) = fields
            .iter_mut()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
        {
            slot.1 = values.into_iter().map(RawValue::Float).collect();
        }
    }
    Cow::Owned(Record::new(rec.name, rec.class, fields))
}
