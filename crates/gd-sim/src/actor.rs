//! Combat profiles of the player and of monsters, and one attack between two
//! of them ([`attack_linked`]), built from the stats/combat/items rules.
//!
//! Monster skills: `Monster::Load` →
//! `SkillManager::LoadSkills` (34 slots, stops at the first empty
//! `skillNameN`; `skillLevelN` a number or an equation in `charLevel`,
//! `SkillManager::ResolveEquationVariable`, truncated to an integer). A
//! `Skill_Passive` counts only while enabled (`Skill::IsSkillEnabled`:
//! level > 0) and then adds its character attributes
//! (`CollectPassiveCharAttributes`) and its offensive / defensive ones
//! (`CollectPassiveOffensiveDamageAttributes`, `…DefenseAttributes`) to the
//! character's accumulators beside the equipment's.
//! `offensiveTotalDamageModifier` is no multiplier of its own:
//! `DamageAttributeAbsMod_TotalDamageModifier::AddModifierToAccumulator`
//! adds its % to every hit type's modifier (physical, pierce, cold, fire,
//! acid, lightning, vitality, chaos, aether) and every DoT type's (physical,
//! cold … aether, bleeding), plus a marker entry whose `Execute` does
//! nothing.
//!
//! Damage over time is collected per owning source ([`Profile::dot_sources`]: each item instance, passive / pak
//! record, the attacking skill, each global group), not summed into one gear entry: the defender's `DotManager` keys
//! its slots by owner object + attribute (`DamageAttributeDur::AddDamageToAccumulator`), so distinct sources stack
//! and only the same source's re-application keeps max. The summed `totals` keep the DoT fields for the modifiers and
//! debuffs; the sheet's offense rows (`Player::CollectDamageValues` over one accumulator entry per source, rows
//! picked by base duration) and retaliation rows read each source's own entry.
//!
//! Stat assembly of the player (`CharacterBio::UpdateResources`): the character attribute passes run bio base,
//! skills (`Character::GetSkillCharAttributes`), item sets (`Character::ContributeMiscCharAttributes`), game
//! balance (`Player::ContributeGameBalanceCharAttributes`), mutators (`Player::ContributeMutatorCharAttributes`:
//! the constant level 1, so column 0, where `Monster::ContributeMutatorCharAttributes` passes the monster's
//! level), then equipment (`Character::GetEquipCharAttributes`, every attached item whatever its requirements:
//! a failing item is detached by the equipment control, not skipped here). Only the skill, item-set and
//! equipment passes turn Physique / Cunning / Spirit gains into life / energy. A skill attribute total
//! (`SkillAttributeAccumulator::GetValue`) is `|v| * (modifier * 0.01) + v`.
//! An armor entry (`DefenseAttribute_BaseProtectionAbsorption::AddToAccumulator`) is protection plus bonus
//! protection (`defensiveBonusProtection`: affixes, components, augments, devotions): the item's own entry
//! keeps its body region, the entries of its component, augment, completion bonus and ascendant affix (generic
//! stores, no region) and of sets / passives count for every region ([`item_armor`]) when a hit picks its
//! protection (`CombatAttributeDefense_AbsorptionProtection::Execute`: region 0 matches every region), but the
//! sheet's armor window sums each worn slot's own accumulator (`CombatAttributeAccumulator::GetTotalDefenseType`
//! adds every armor entry whatever its region), so a component's or augment's armor sits in its piece's region
//! there ([`Profile::slot_armor`]).
//!
//! Which gear's flat damage an attack reads: the equipment's percent modifiers and retaliation come from every
//! worn item (`Character::GetEquipOffensiveModifierAttributes`, `ItemEquipment::GetOffensiveModifierAttributes`),
//! but flat damage (`ItemEquipment::GetOffensiveDamageAttributes`: base, affixes, component, augment) only from
//! the non-weapons (`Character::GetEquipArmorDamageAttributes`, `EquipManager::GetAllNonWeapons`) and from the
//! weapons the attack's hand callback names (`SkillManager::CollectAvailableOffensiveDamageAttributes`). A
//! `RightHandHit` swing names the right-hand weapon and the left-hand item only when it is a focus
//! (`WeaponArmor_Offhand`, `Player::GetWeaponIdsForCallback`, `Skill::GetWeaponIdsForCallback`); a `LeftHandHit`
//! swing names the left weapon only. A shield (`WeaponArmor_Shield`, a `Weapon` there too) is never named, so its
//! flat fields (its base `offensivePhysicalMin`, flat affixes, DoTs) stay out of the main hand's attacks while its
//! modifiers count ([`is_hand_flat`] strips them in [`player_from_items`] and [`monster_full`]).
//! A shield's global-chance groups (`DamageAttributeStore::AddDamageToAccumulator` / `AddModifierToAccumulator`
//! roll the group's chance separately) keep only their modifier parts ([`ItemSums::of`]).
//!
//! A weapon-% attack that names no right-hand weapon gets the hand hit's base physical (`CombatManager::Load`: 1 - 1,
//! [`HAND_HIT_DAMAGE`]) through `SkillManager::CollectAvailableOffensiveDamageAttributes` /
//! `CombatManager::GetHandHitDamage`: every attack of an unarmed or shield-only hand (the melee and ranged
//! `SkillActivated::Apply*Damage` paths pass the skip flag false), the sheet's right-hand damage
//! (`Player::CalculateDamageValues`), and every `LeftHandHit` swing of a dual wielder, but not the sheet's left-hand
//! accumulator ([`finish`], [`collect_damage`]). The pc record holds no hand damage.
//! A named weapon (any `Weapon` id above 0) never gets it, whatever its damage types (`CollectAvailableOffensiveDamageAttributes`
//! adds the hand hit only for weapon id 0).
//!
//! Monster speed caps (`Monster::Load`, `Monster::CapRunSpeed`): Boss, Quest and SuperBoss take the `boss*` caps.
//!
//! The derived combat parameters an attack reads (global-group attribute split, chance-gated instances, the
//! defender's resistances / armor) are memoized per profile ([`Profile::combat_cache`]); a profile is never mutated
//! after its first attack.
use crate::attributes::{CharAttr, CombatType};
use crate::combat::{
    self, AttackKind, AttackerScaling, DamageScale, Defender, Defense, ReductionInfo, WeaponDamage,
};
use crate::equip::WORN_SLOTS;
use crate::prelude::*;
use crate::stat;
use crate::stat_map::{Gated, Stats, StatsExt, add_gated, def_of, sort_gated, syms};
use crate::stats::*;
use anvil_platform::collections::ArrayVec;
use anvil_platform::slice::SliceExt;
use anvil_platform::sync::{LazyLock, Once};
use core::cell::Cell;
use gd_formats::arz::Record;
use gd_formats::sym::Sym;
use gd_formats::vfs::Database;
use gd_rules::Rng;

mod bake;
mod display;
mod monster;
mod retaliation;
mod rules;

pub use crate::combat::is_dot_damage;
use anvil_platform::text;
use bake::bake_of;
pub use display::*;
pub use monster::*;
pub use retaliation::*;
pub use rules::*;

#[derive(Clone, Default)]
pub struct Profile {
    pub level: i32,
    pub sheet: CharacterSheet,
    pub physical: (f32, f32),
    pub pierce_ratio: f32,
    /// Summed `offensive*`/`defensive*` fields of weapon, armor, skills.
    pub totals: Stats,
    /// The chance-gated instances of the same fields, kept apart from `totals` and in roll order ([`Gated`]).
    pub gated: Vec<Gated>,
    pub protection: f32,
    pub armor_regions: Vec<(Region, f32)>,
    /// The part of [`Self::protection`] the sheet's armor window counts in an armor piece's region: the armor of its
    /// component, augment and completion bonus (`CharacterWindow::UpdatePage1` totals each worn slot's own
    /// accumulator; hits see those entries as regionless).
    /// At most one entry per worn item ([`crate::equip::WORN_SLOTS`]).
    pub slot_armor: ArrayVec<(Region, f32), WORN_SLOTS>,
    pub absorption: f32,
    pub resistances: Resistances,
    pub attack_speed: f32,
    /// Capped run, attack and cast speed ([`speed_caps`] unslowed; 1 = record speed 1.0).
    pub speeds: [f32; 3],
    /// The bio's base run / attack / cast speed (`CharacterBio` base accumulator), the divisor of the sheet's speed percentages.
    pub base_speeds: [f32; 3],
    /// The same before the cap, with its bounds, for slows ([`speed_caps`]).
    pub speed_caps: [SpeedCap; 3],
    pub is_player: bool,
    /// A player's pet of the engine's `Pet` class (record class `Pet` or `PetPlayerScaling`; [`Side::Pet`]): its
    /// resistances cap at `playerPetDefenseCap` while its faction (`Character.faction`) is 0 = the player's
    /// (`Pet::GetDefenseAttributeCap`; `Monster::JoinMe` copies it), else the monster cap. Other summons (turrets,
    /// totems, ...) are monsters there.
    pub pet: bool,
    /// Global damage conversions (in type, out type, %): items, item sets,
    /// passive skills / devotions; a skill's own are added per attack.
    pub conversions: Vec<(CombatType, CombatType, f32)>,
    /// Dual wield: each weapon's own flat damage fields ([`Profile::off_hand`]).
    pub dual: Option<Box<HandFlats>>,
    /// Global-chance groups of the skill records in the profile (kept apart
    /// from `totals`, see [`GlobalGroup`]).
    pub global_groups: Vec<GlobalGroup>,
    /// The worn shield ([`combat::Shield::from_record`]); `TakeAttack`
    /// blocks with the left hand's shield (`EquipManager::GetLeftHandShield`).
    pub shield: Option<combat::Shield>,
    /// Life, energy and % of max life per second the active self buffs cost: the sum of [`active_cost`] (0 from
    /// [`player_from_items`]). The sheet's regen rows subtract only the first two (`SkillManager::GetActiveLifeCost` /
    /// `GetActiveManaCost`); the percent is paid per skill by `SkillActivatedBuffSelf::ApplyActiveCosts` alone.
    pub active_costs: [f32; 3],
    pub race: Vec<Sym>,
    pub req_reduction: crate::items::req_reduction::Reduction,
    /// Racial bonuses of the worn items and the skill sources
    /// ([`crate::racial`]; the attacking skill's own are added per attack).
    pub racial: Vec<crate::racial::RacialBonus>,
    /// How many entries at the end of [`Self::racial`] join only a right-hand / a left-hand hit: the list is
    /// `[every attack | right-hand only | left-hand only]` ([`crate::racial`]; a player's weapons).
    pub racial_hands: [u32; 2],
    /// The charged `Skill_WeaponPool_ChargedScaling`s the profile was built with
    /// ([`crate::skills::charged_scaling_passive`]) and the offensive modifier fields each put in
    /// `totals`: the skill's own attack leaves them out ([`Attacker::without_skill`]).
    pub charged: Vec<(Sym, Stats)>,
    pub dot_sources: Vec<DotSource>,
    pub(crate) combat_cache: CombatMemo,
}

impl Profile {
    fn set_speeds(
        &mut self,
        rules: &Rules,
        acc: &CharAttrAccumulator,
        base: &CharAttrAccumulator,
        class: SpeedClass,
        dual_melee: bool,
    ) {
        self.speed_caps = speed_caps(rules, acc, base, class, dual_melee);
        self.speeds = self.speed_caps.map(|c| c.capped(0.0));
        self.base_speeds = [
            CharAttr::RunSpeed,
            CharAttr::AttackSpeed,
            CharAttr::CastSpeed,
        ]
        .map(|a| base.get(a));
    }
}

/// One attack's reading of a [`Profile`]: a dual wielder's off-hand
/// swing reads the off-hand weapon's flat damage instead of the main weapon's
/// ([`Profile::off_hand`]), a charged skill's own attack reads `totals` without that skill's
/// passive offensive modifiers ([`Attacker::without_skill`]). [`Attacker::total`] is the attack's
/// one reading of `totals`.
#[derive(Clone, Copy)]
pub struct Attacker<'a> {
    pub profile: &'a Profile,
    hands: Option<&'a HandFlats>,
    skill: Option<&'a Stats>,
}

impl<'a> From<&'a Profile> for Attacker<'a> {
    fn from(profile: &'a Profile) -> Self {
        Self {
            profile,
            hands: None,
            skill: None,
        }
    }
}

impl Attacker<'_> {
    /// The attack of `skill` when it is one of [`Profile::charged`]: its passive offensive
    /// modifiers taken out of `totals` (`SkillManager::GetOffensiveModifierAttributes` skips the
    /// attacking skill by name); `None` otherwise.
    pub fn without_skill(self, skill: Sym) -> Option<Self> {
        let (_, own) = self.profile.charged.iter().find(|c| c.0 == skill)?;
        Some(Self {
            skill: Some(own),
            ..self
        })
    }

    /// A `totals` field as this attack reads it: on an off-hand swing less the main weapon's own
    /// flat and plus the off-hand's, then less the charged skill's own modifier where the totals
    /// (or a hand) hold the field.
    pub fn total(&self, k: Sym) -> f32 {
        let get = |m: &Stats| m.get(&k).copied();
        let base = get(&self.profile.totals);
        let mut present = base.is_some();
        let mut v = base.unwrap_or(0.0);
        if let Some(h) = self.hands {
            let (main, off) = (get(&h.main), get(&h.off));
            present |= main.is_some() || off.is_some();
            v = v - main.unwrap_or(0.0) + off.unwrap_or(0.0);
        }
        if present && let Some(own) = self.skill {
            v -= get(own).unwrap_or(0.0);
        }
        v
    }

    /// The attack's base (weapon) physical damage and pierce ratio: an off-hand swing's from its
    /// totals ([`base_physical`]), else the profile's.
    fn base_physical(&self) -> ((f32, f32), f32) {
        match self.hands {
            Some(_) => base_physical(|k| self.total(k)),
            None => (self.profile.physical, self.profile.pierce_ratio),
        }
    }
}

/// One active skill's share of `SkillManager::GetActiveLifeCost` / `GetActiveManaCost` (life, energy per second) and
/// its `skillActivePercentLifeCost` (% of max life per second, third): `SkillManager::Update` sums
/// `Skill::GetSkillModifierData` of every active `SkillActivatedBuffSelf` skill ([`crate::skills::SkillClassInfo::buff_self`]):
/// its profile record `prof` (`GetSkillProfile`, a wrapper's `buffSkillName` record) at its level plus each learned and
/// gear modifier in `mods` (record, level index). No reduction applies (`skillManaCostReduction` is the cast costs').
///
/// `SkillActivatedBuffSelf::ApplyActiveCosts` pays them every frame: the life costs (`dt × life`,
/// `dt × pct × 0.01 × GetValue(4)`) only when less than the current life and the life is above 1 (never lethal);
/// the energy cost is taken, and a skill left with no energy ends.
pub fn active_cost(prof: &Record, li: usize, mods: &[(&Record, usize)]) -> [f32; 3] {
    let v = |r: &Record, k: &str, li: usize| crate::stats::level_value(r, k, li).unwrap_or(0.0);
    let mut c = [
        v(prof, "skillActiveLifeCost", li),
        v(prof, "skillActiveManaCost", li),
        v(prof, "skillActivePercentLifeCost", li),
    ];
    for (m, mli) in mods {
        c[0] += v(m, "skillActiveLifeCost", *mli);
        c[1] += v(m, "skillActiveManaCost", *mli);
        c[2] += v(m, "skillActivePercentLifeCost", *mli);
    }
    c
}

/// One record's global-chance group: the attributes flagged `<stem>Global` (`DamageAttribute::HasGlobalChance`) go to
/// the store's global lists instead of its plain one (`DamageAttributeDur::AddToStore` and siblings: `<stem>XOR` set →
/// `AddGlobalXorAttribute`, else `AddGlobalAndAttribute`). `DamageAttributeStore::AddDamageToAccumulator` /
/// `AddModifierToAccumulator`: with `GetGlobalChance` (`offensiveGlobalChance`) > 0 one roll `chance >= rand × 100`
/// decides the whole group; then every "all" attribute is added under `SetGlobalChance(chance)` (their own value
/// rolls first), then exactly one "one of" attribute is picked by `rand × Σ chances` over their own chances in list
/// order and added; both skip their own chance roll. The two methods are separate passes (damage attributes and
/// modifier attributes are collected apart, `SkillManager::CollectAvailableOffensiveDamageAttributes` /
/// `CollectAvailableOffensiveModifierAttributes`), each with its own group roll and pick: [`global_parts`] is the
/// modifier pass, [`collect_damage`] the damage pass.
///
/// On the sheet (`CombatDisplayAccumulator`, random state 0, so every draw is 0): the roll always passes, the "all"
/// attributes count × the global chance (`GetChanceMultiplier`) and the "one of" pick is always the first in load
/// order ([`crate::attributes::DAMAGE_LOAD_ORDER`]) at its own chance.
///
/// Skill / devotion / pak records keep their groups per record ([`add_fields`]), items per damage store
/// ([`item_global_groups`]); a store without a global chance adds none of its global attributes. Every "all"
/// attribute is its own entry (an item store never merges global attributes, `DamageAttributeDur::MergeDamage`; each
/// takes its own `GetAttributeId` slot), so two global DoTs of one type in a store roll apart and stack in the
/// defender's DotManager ([`CachedGroup::owners`]).
#[derive(Clone, Default, PartialEq)]
pub struct GlobalGroup {
    pub chance: f32,
    pub all: Vec<Stats>,
    pub one_of: Vec<(f32, Stats)>,
    /// The store's stable source id ([`dot_source_key`] of the owner and the
    /// store): its DoTs key apart from the owner's ungated ones.
    pub source: u64,
}

/// The two weapons' own flat damage of a dual wielder (base damage, flat
/// typed damage, DoTs): `totals` holds the main weapon's.
#[derive(Clone, Default)]
pub struct HandFlats {
    pub main: Stats,
    pub off: Stats,
    /// Each weapon's chance-gated flat instances.
    pub main_gated: Vec<Gated>,
    pub off_gated: Vec<Gated>,
    /// Each weapon's own DoT sources ([`DotSource`]): a hand's swing deals
    /// its weapon's, not the other's (the flat fields' hand swap).
    pub main_dots: Vec<DotSource>,
    pub off_dots: Vec<DotSource>,
}

/// One source's damage-over-time fields (`offensiveSlowX*` of the damage types), kept apart from `totals` so an attack
/// deals them as their own source (`ItemEquipment::GetOffensiveDamageAttributes` passes the item's id,
/// `Skill_Passive::CollectPassiveOffensiveDamageAttributes` the skill's). A record is one source; an item is one
/// source per DoT attribute instance ([`attr_dot_sources`]): the engine keys the defender's slot by (owner id, the
/// attribute's `DamageAttributeStore::GetAttributeId`, a per-store counter over every attribute `Load` creates,
/// including those `DamageAttributeDur::MergeDamage` then drops), and an item's own store merges two DoTs of one type
/// only at equal duration and chance (the resolver), so its unmerged DoTs stack as separate slots. The owner is the
/// object holding the store: an item's component and augment are objects of their own, so they never share a slot
/// with the item's; only the item's own store and its ascendant affix pak (item id), a relic's two stores, and the
/// item sets' stores (character id) could share (owner, id, type), and no stock record carries a DoT in two of
/// them, so one slot per instance gives the same numbers. A source also holds its retaliation DoT fields
/// (`ItemEquipment::GetRetaliationAttributes`, same owner) and its `retaliationDamageMultModifier`, one multiplier
/// per attribute record ([`is_dot_field`]; `retaliation_damage` rolls and applies them per source).
#[derive(Clone, Default)]
pub struct DotSource {
    /// The owner's stable id ([`item_dot_owner`] for an item instance,
    /// the port's hash of the record path for a skill / passive / pak record).
    pub owner: u64,
    pub fields: Stats,
}

/// A DoT's slot key: the owner id hashed with the attribute's field (the engine's
/// `(GetObjectId(owner), attribute_index)`). Process-local (never saved): only equality matters.
///
/// The engine's owner is an object id: a character's own (`Character::ContributeMiscOffensiveDamageAttributes`,
/// `Monster::ContributeGameBalanceOffensiveDamageAttributes`), a skill's (`SkillBuff::CollectPassiveOffensiveDamageAttributes`
/// and its siblings: each character has skill objects of its own) or an item's, so two monsters of one record never
/// share a slot. The key is built here from the record, and the hit mixes the attacker into it
/// (`gd_game_actors::afflictions::Afflictions::receive`: bit 0 clear). The one exception is a pet bonus, whose attributes carry the main player's id whichever
/// pet attacks (`GameEngine::ContributePetBonusOffensiveDamageAttributes`): such a record's owner is its attribute id
/// ([`DOT_SLOT_FIELD`], below [`SHARED_OWNERS`]) and its key's bit 0 is set, which tells the hit to leave it alone.
pub fn dot_source_key(owner: u64, field: Sym) -> u64 {
    let h = anvil_platform::collections::hash_one((owner, field));
    if owner < SHARED_OWNERS { h | 1 } else { h & !1 }
}

/// Owners below this are shared by every attacker ([`dot_source_key`]).
pub(crate) const SHARED_OWNERS: u64 = 64;

/// The field a pet bonus's damage-over-time record carries: its attribute id in the bonus's damage store, the shared
/// owner of its slot (`gd_game_actors::pets::bonuses`).
pub const DOT_SLOT_FIELD: &str = "petBonusDotSlot";

/// An item instance's owner id: its base, affixes and seeds hashed (two rolls of the same base are distinct
/// owners).
pub(crate) fn item_dot_owner(item: &gd_formats::save::item::Item) -> u64 {
    anvil_platform::collections::hash_one((
        &item.base_name,
        &item.prefix_name,
        &item.suffix_name,
        &item.modifier_name,
        &item.relic_name,
        &item.augment_name,
        &item.ascendant_name,
        item.seed,
        item.relic_seed,
        item.augment_seed,
        item.var1,
    ))
}

/// A field kept apart per source ([`DotSource`]): the damage-over-time ones of the offense and retaliation families,
/// and `retaliationDamageMultModifier` (one multiplier per attribute record), each an attribute the engine keys or
/// executes per owner.
fn is_dot_field(k: Sym) -> bool {
    is_retaliation_field(k) || def_of(k).is_some_and(is_dot_def)
}

fn is_retaliation_field(k: Sym) -> bool {
    k == stat!("retaliationDamageMultModifier")
        || def_of(k).is_some_and(|d| {
            d.family == crate::attributes::AttrFamily::RetaliationDuration
                && d.combat_type().is_some_and(is_dot_damage)
        })
}

fn is_dot_def(d: &crate::attributes::FieldDef) -> bool {
    d.family == crate::attributes::AttrFamily::OffenseDuration
        && d.combat_type().is_some_and(is_dot_damage)
}

/// A shield's sources: its retaliation reaches the attacker like any item's, while its flat damage and DoTs
/// never join an attack ([`ItemSums::of`]).
fn shield_dots(dots: &mut Vec<DotSource>) {
    dots.retain_mut(|d| {
        d.fields.retain(|k, _| is_retaliation_field(k));
        !d.fields.is_empty()
    });
}

fn push_dot_source(sources: &mut Vec<DotSource>, owner: u64, fields: &Stats) {
    let mut dot = Stats::default();
    for (k, &v) in fields {
        if is_dot_field(k) {
            dot.add(k, v);
        }
    }
    if dot.is_empty() {
        return;
    }
    // Records on a shared owner (pet bonuses) are separate entries of one slot: it keeps the larger, not the sum.
    let same = (owner >= SHARED_OWNERS)
        .then(|| sources.iter_mut().find(|s| s.owner == owner))
        .flatten();
    match same {
        Some(s) => {
            for (k, v) in dot {
                s.fields.add(k, v);
            }
        }
        None => sources.push(DotSource { owner, fields: dot }),
    }
}

/// The DoT sources of an item's (or a set bonus's) attributes: one per attribute instance that is not a
/// global-chance one (those ride in [`GlobalGroup`]s), owned by the item hashed with the instance's position.
fn attr_dot_sources(attrs: &[crate::items::resolve::Attr], owner: u64) -> Vec<DotSource> {
    attrs
        .iter()
        .enumerate()
        .filter(|(_, a)| a.global.is_none())
        .filter_map(|(n, a)| {
            let fields: Stats = a
                .values
                .iter()
                .copied()
                .filter(|(k, _)| is_dot_field(*k))
                .collect();
            (!fields.is_empty()).then(|| DotSource {
                owner: anvil_platform::collections::hash_one((owner, n as u32)),
                fields,
            })
        })
        .collect()
}

/// An item's armor entries (`DefenseAttribute_BaseProtectionAbsorption::AddToAccumulator`: one entry per
/// store with protection + bonus protection summed, kept only above 0): (the item's own entry, which carries
/// the item's body region; the entries of its component, augment, completion bonus and ascendant affix, which
/// the generic stores create without a region, so they protect every region). Both fields count:
/// `defensiveBonusProtection` is armor too (affix, component and augment values).
fn item_armor(i: &crate::items::resolve::ResolvedItem) -> (f32, f32) {
    use crate::items::resolve::Source;
    let (mut own, mut extra) = (0.0, 0.0);
    for a in i
        .attrs
        .iter()
        .filter(|a| a.class == "DefenseAttribute_BaseProtectionAbsorption")
    {
        let v = a.get("defensiveProtection").unwrap_or(0.0)
            + a.get("defensiveBonusProtection").unwrap_or(0.0);
        if v > 0.0 {
            match a.source {
                Source::Base | Source::Prefix | Source::Suffix | Source::Modifier => own += v,
                _ => extra += v,
            }
        }
    }
    (own, extra)
}

/// `t` with its armor fields replaced by `own` ([`item_armor`]).
fn set_own_armor(t: &mut Stats, own: f32) {
    t.remove(&stat!("defensiveBonusProtection"));
    t.remove(&stat!("defensiveProtection"));
    if own != 0.0 {
        t.add(stat!("defensiveProtection"), own);
    }
}

/// A hand's own flat damage field: flat damage / DoT values (of a chance-gated instance too, by its field) and the
/// weapon's pierce ratio.
fn is_hand_flat(key: Sym) -> bool {
    use crate::attributes::AttrFamily as F;
    def_of(key).is_some_and(|d| {
        let s = syms(d);
        matches!(d.family, F::Offense | F::OffenseBase | F::OffenseDuration)
            && [s.min, s.max, s.chance, s.duration_min, s.duration_max].contains(&Some(key))
    }) || key == stat!("offensivePierceRatioMin")
}

/// Summed `offensive*` / `defensive*` / `retaliation*` / skill fields under construction: the unconditional sums and
/// the chance-gated instances ([`Gated`]; a profile sorts them into roll order, [`finish`]).
#[derive(Clone, Default)]
pub struct Totals {
    pub plain: Stats,
    pub gated: Vec<Gated>,
}

/// What resolved attributes add to a profile, summed once: the [`Totals`] of the attributes without a global-chance
/// flag (an attribute with its own chance is its own gated instance: a `%` damage modifier
/// (`DamageAttributeAbsMod::AddModifierToAccumulator`), a DoT modifier (`DamageAttributeDurMod`) and a flat damage
/// attribute (`DamageAttributeAbs::AddDamageToAccumulator`, its min / max / chance fields) each roll per attack and
/// the sheet's damage accumulator weighs each by its own chance
/// (`CombatDisplayAccumulator::GetChanceMultiplier`), so a gated 15 fire next to an ungated 4 - 7 fire shows
/// 4 + 4.5 - 7 + 4.5, not (19 - 22) × 30 %), their DoT sources, global-chance groups and conversions.
#[derive(Clone, Default)]
pub(crate) struct AttrSums {
    totals: Totals,
    dots: Vec<DotSource>,
    groups: Vec<GlobalGroup>,
    conversions: Vec<(CombatType, CombatType, f32)>,
}

impl AttrSums {
    /// `owner` is the id of the object holding the attributes ([`attr_dot_sources`], [`item_global_groups`]).
    pub(crate) fn of(attrs: &[crate::items::resolve::Attr], owner: u64) -> Self {
        use crate::attributes::AttrFamily as F;
        let mut totals = Totals::default();
        for a in attrs.iter().filter(|a| a.global.is_none()) {
            for &(k, v) in &a.values {
                let gate = def_of(k).and_then(|d| {
                    let s = syms(d);
                    let own = match d.family {
                        F::OffenseModifier => s.modifier == Some(k),
                        // `DamageAttributeDurMod::AddModifierToAccumulator`: the value and duration modifier alike.
                        F::OffenseDurationModifier => {
                            s.modifier == Some(k) || s.duration_modifier == Some(k)
                        }
                        F::Offense => [s.min, s.max, s.chance].contains(&Some(k)),
                        _ => false,
                    };
                    let c = s
                        .chance
                        .filter(|_| own)
                        .and_then(|c| a.get_sym(c))
                        .filter(|c| *c > 0.0 && *c < 100.0)?;
                    Some((d, c))
                });
                match gate {
                    Some((d, c)) => add_gated(&mut totals.gated, Gated::new(k, d, c, v)),
                    None if is_total_field(k.as_str()) => totals.plain.add(k, v),
                    None => {}
                }
            }
        }
        Self {
            totals,
            dots: attr_dot_sources(attrs, owner),
            groups: item_global_groups(attrs, owner),
            conversions: attr_conversions(attrs),
        }
    }
}

/// What a worn item adds to a profile ([`AttrSums`] of its attributes plus the hand and armor rules), summed once
/// per resolved item ([`crate::items::resolve::ResolvedItem::sums`]).
#[derive(Clone)]
pub(crate) struct ItemSums {
    /// The fields no hand reads as its own flat damage ([`is_hand_flat`]). The armor is the item's own entry
    /// ([`item_armor`]); a shield's flat fields are in neither part, as they never join an attack.
    pub rest: Totals,
    /// The hand's own flat damage fields.
    pub flat: Totals,
    /// The item's DoT sources; a shield's keep only retaliation ([`shield_dots`]).
    pub dots: Vec<DotSource>,
    /// The global-chance groups ([`item_global_groups`]). A shield's flat parts (`DamageAttributeStore::
    /// AddDamageToAccumulator`, only reached through `ItemEquipment::GetOffensiveDamageAttributes`) never join an
    /// attack, while its modifier parts (`DamageAttributeStore::AddModifierToAccumulator`, which rolls the group's
    /// chance on its own) do: the group keeps its modifiers, and a "one of" pick that lands on a flat attribute adds
    /// nothing (the attribute stays in the draw).
    pub groups: Vec<GlobalGroup>,
    pub conversions: Vec<(CombatType, CombatType, f32)>,
    /// The item's racial bonuses ([`crate::racial::of_item`]).
    pub racial: Vec<crate::racial::RacialBonus>,
    /// The armor of the item's component, augment, completion bonus and ascendant affix ([`item_armor`]).
    pub extra_armor: f32,
    pub region: Option<Region>,
    pub shield: bool,
    /// The right-hand weapon candidate ([`is_main_hand`]).
    pub main_hand: bool,
    pub weapon_type: Option<crate::equip::WeaponType>,
}

impl ItemSums {
    pub(crate) fn of(i: &crate::items::resolve::ResolvedItem, db: &Database) -> Self {
        let shield = i.class == "WeaponArmor_Shield";
        let AttrSums {
            totals: Totals {
                mut plain,
                mut gated,
            },
            mut dots,
            mut groups,
            conversions,
        } = AttrSums::of(&i.attrs, item_dot_owner(&i.item));
        let (own, extra_armor) = item_armor(i);
        set_own_armor(&mut plain, own);
        if shield {
            plain.retain(|k, _| !is_hand_flat(k));
            gated.retain(|g| !is_hand_flat(g.field));
            shield_dots(&mut dots);
            for g in &mut groups {
                for fields in &mut g.all {
                    fields.retain(|k, _| !is_hand_flat(k));
                }
                for (_, fields) in &mut g.one_of {
                    fields.retain(|k, _| !is_hand_flat(k));
                }
            }
        }
        let (mut rest, mut flat) = (Totals::default(), Totals::default());
        for (k, v) in plain {
            let part = if is_hand_flat(k) {
                &mut flat
            } else {
                &mut rest
            };
            part.plain.insert(k, v);
        }
        for g in gated {
            let part = if is_hand_flat(g.field) {
                &mut flat
            } else {
                &mut rest
            };
            part.gated.push(g);
        }
        Self {
            rest,
            flat,
            dots,
            groups,
            conversions,
            racial: crate::racial::of_item(db, &i.item),
            extra_armor,
            region: armor_region(i.class),
            shield,
            main_hand: is_main_hand(i),
            weapon_type: crate::equip::WeaponType::from_class(i.class),
        }
    }
}

impl Profile {
    /// An off-hand (left hand) swing: the off-hand weapon's flat damage
    /// instead of the main weapon's; `None` without a second weapon.
    /// Dual-wield attacks alternate hands (`Player::CalculateDamageValues`
    /// keeps one damage accumulator per hand): each hand collects
    /// every skill and gear offensive attribute for its own weapon id
    /// (`SkillManager::CollectAvailableOffensiveDamageAttributes`, scaled by
    /// `dwWeaponDamageFactor` = 1), so % modifiers and the other gear stay
    /// shared and only the weapon's flat damage differs.
    pub fn off_hand(&self) -> Option<Attacker<'_>> {
        Some(Attacker {
            profile: self,
            hands: Some(self.dual.as_deref()?),
            skill: None,
        })
    }
}

/// A profile's memoized derived combat parameters ([`Profile::combat_cache`]): the global groups' attribute split
/// ([`global_parts`]), the chance-gated modifiers and instances of `gated` ([`gate_of`]), the defender's
/// profile-derived defenses ([`defender`]) and the dense per-source offense values ([`SLOTS`], [`SlotVals`]), all
/// derived from `totals`. A profile must be complete before the first attack reads it.
#[derive(Clone)]
pub struct CombatCache {
    groups: Vec<CachedGroup>,
    /// Chance-gated % modifiers (`OffenseModifier` / `OffenseDurationModifier`
    /// instances, [`Gated`]) in roll order: (field, chance, value).
    gated: Vec<(Sym, f32, f32)>,
    /// Chance-gated offense instances ([`chance_instances`]).
    offense_instances: Vec<ChanceInstance>,
    /// The off-hand reading's chance-gated offense instances (`totals` − main hand + off hand), when dual wielding.
    offense_instances_off: Option<Vec<ChanceInstance>>,
    /// Chance-gated retaliation instances ([`chance_instances`]).
    retaliation_instances: Vec<(f32, Stats)>,
    /// Whether any retaliation attribute is present in `totals` (a zero
    /// total still counts) or a gated instance exists: [`retaliate`]'s early-out.
    has_retaliation: bool,
    defenses: Vec<Defense>,
    negative_damage_mult: f32,
    /// `defensivePercentReflectionResistance` total, uncapped.
    reflection_resist: f32,
    reflect: f32,
    block_modifier: f32,
    block_amount_modifier: f32,
    /// The gear source's dense offense values ([`SLOTS`]) from `totals` (the main-hand reading).
    gear: [SlotVals; OFFENSE_SLOTS],
    /// The off-hand reading (`totals` − main hand + off hand), when dual wielding.
    gear_off: Option<[SlotVals; OFFENSE_SLOTS]>,
    /// Dense values of `dot_sources`, parallel to it (the owner stays on [`DotSource`]).
    dots: Vec<[SlotVals; OFFENSE_SLOTS]>,
    /// Dense values of the dual weapons' own DoT sources (`HandFlats::main_dots` / `off_dots`).
    main_dots: Vec<[SlotVals; OFFENSE_SLOTS]>,
    off_dots: Vec<[SlotVals; OFFENSE_SLOTS]>,
}

impl CombatCache {
    pub(crate) fn retaliation_instances(&self) -> &[(f32, Stats)] {
        &self.retaliation_instances
    }

    pub(crate) fn defenses(&self) -> &[Defense] {
        &self.defenses
    }
}

/// One chance-gated offense instance: its chance, its fields under their
/// plain names and its DoT owner key (attribute class + chance: the engine
/// rolls one instance per attribute per source; the port groups same-class
/// same-chance fields of the totals).
#[derive(Clone)]
struct ChanceInstance {
    chance: f32,
    fields: Stats,
    owner: u64,
    dense: [SlotVals; OFFENSE_SLOTS],
}

/// One [`GlobalGroup`]'s deterministic attribute split ([`cache_attrs`]), one entry per attribute.
#[derive(Clone)]
struct CachedGroup {
    all: Vec<CachedAttrs>,
    one_of: Vec<CachedAttrs>,
    /// Dense damage values of each `all` / `one_of` attribute (play: no own chance; the sheet adds it).
    all_dmg: Vec<[SlotVals; OFFENSE_SLOTS]>,
    one_of_dmg: Vec<[SlotVals; OFFENSE_SLOTS]>,
    /// The DoT slot owner of each attribute (`DamageAttributeStore::GetAttributeId`): the store's source id keyed by
    /// the attribute's place, the "all" ones first, then the "one of" ones.
    owners: Vec<u64>,
    /// Whether any attribute carries modifiers / damage, and whether a "one of" one does: a pass rolls its group
    /// chance and pick only for a group with something to add (the rest of the engine's rolls add nothing).
    has_mods: bool,
    has_dmg: bool,
    one_of_mods: bool,
    one_of_has_dmg: bool,
}

/// One global store's offense attributes, split by kind.
#[derive(Clone, Default)]
struct CachedAttrs {
    mods: Vec<(Sym, f32)>,
    dmg: Vec<(Sym, f32)>,
    /// The attributes' own chance fields: the sheet inserts them at the
    /// group's weight; play reads no own chance for group attributes.
    chance: Vec<Sym>,
}

fn cache_attrs(fields: &Stats) -> CachedAttrs {
    use crate::attributes::AttrFamily;
    let mut out = CachedAttrs::default();
    for d in offense_defs() {
        let s = syms(d);
        if !s.fields().any(|f| fields.contains_key(&f)) {
            continue;
        }
        let modifier = matches!(
            d.family,
            AttrFamily::OffenseModifier | AttrFamily::OffenseDurationModifier
        );
        for f in s.fields() {
            let Some(v) = fields.get(&f) else { continue };
            if Some(f) == s.chance {
                if !modifier {
                    out.chance.push(f);
                }
            } else if modifier {
                out.mods.push((f, *v));
            } else {
                out.dmg.push((f, *v));
            }
        }
    }
    out
}

/// The cache slot of a [`Profile`]: a clone starts empty, as it may change `totals`.
#[derive(Default)]
pub(crate) struct CombatMemo(Once<CombatCache>);

impl Clone for CombatMemo {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Profile {
    pub(crate) fn combat_cache(&self) -> &CombatCache {
        self.combat_cache.0.call_once(|| {
            use crate::attributes::AttrFamily as F;
            let t = |k: Sym| self.totals.val(k);
            let instances = |gated: &[Gated]| -> Vec<ChanceInstance> {
                chance_instances(
                    gated,
                    &[
                        F::OffenseBase,
                        F::Offense,
                        F::OffenseDuration,
                        F::OffenseCrowdControl,
                    ],
                )
                .into_iter()
                .map(|(chance, class, fields)| {
                    // A group is one attribute class at one chance.
                    let owner = anvil_platform::collections::hash_one((class, chance.to_bits()));
                    let dense = dense_from(|k| fields.val(k));
                    ChanceInstance {
                        chance,
                        fields,
                        owner,
                        dense,
                    }
                })
                .collect()
            };
            let offense_instances = instances(&self.gated);
            // The off-hand reading swaps the hands' own gated instances like `gear_off` swaps their flat fields.
            let offense_instances_off = self.dual.as_ref().map(|h| {
                let mut s = self.gated.clone();
                for g in &h.main_gated {
                    add_gated(&mut s, g.with_value(-g.v));
                }
                for g in &h.off_gated {
                    add_gated(&mut s, *g);
                }
                s.retain(|g| g.v != 0.0);
                sort_gated(&mut s);
                instances(&s)
            });
            let retaliation_instances: Vec<(f32, Stats)> = chance_instances(
                &self.gated,
                &[
                    F::Retaliation,
                    F::RetaliationDuration,
                    F::RetaliationCrowdControl,
                ],
            )
            .into_iter()
            .map(|(chance, _, fields)| (chance, fields))
            .collect();
            let has_retaliation = !retaliation_instances.is_empty()
                || [
                    F::Retaliation,
                    F::RetaliationDuration,
                    F::RetaliationCrowdControl,
                ]
                .into_iter()
                .any(|f| {
                    crate::attributes::family(f)
                        .any(|d| syms(d).fields().any(|k| self.totals.contains_key(&k)))
                });
            CombatCache {
                groups: self
                    .global_groups
                    .iter()
                    .map(|g| {
                        let all: Vec<CachedAttrs> = g.all.iter().map(cache_attrs).collect();
                        let one_of: Vec<CachedAttrs> =
                            g.one_of.iter().map(|(_, f)| cache_attrs(f)).collect();
                        let dmg = |pairs: &[(Sym, f32)], k: Sym| {
                            pairs.iter().find(|(f, _)| *f == k).map_or(0.0, |(_, v)| *v)
                        };
                        let dense = |v: &[CachedAttrs]| -> Vec<[SlotVals; OFFENSE_SLOTS]> {
                            v.iter().map(|a| dense_from(|k| dmg(&a.dmg, k))).collect()
                        };
                        CachedGroup {
                            all_dmg: dense(&all),
                            one_of_dmg: dense(&one_of),
                            owners: (0..all.len() + one_of.len())
                                .map(|i| {
                                    anvil_platform::collections::hash_one((g.source, i as u32))
                                })
                                .collect(),
                            has_mods: all.iter().chain(&one_of).any(|a| !a.mods.is_empty()),
                            has_dmg: all.iter().chain(&one_of).any(|a| !a.dmg.is_empty()),
                            one_of_mods: one_of.iter().any(|a| !a.mods.is_empty()),
                            one_of_has_dmg: one_of.iter().any(|a| !a.dmg.is_empty()),
                            all,
                            one_of,
                        }
                    })
                    .collect(),
                // Flat damage instances are `offense_instances`.
                gated: self
                    .gated
                    .iter()
                    .filter(|g| {
                        matches!(
                            g.def().family,
                            F::OffenseModifier | F::OffenseDurationModifier
                        )
                    })
                    .map(|g| (g.field, g.chance, g.v))
                    .collect(),
                offense_instances,
                offense_instances_off,
                retaliation_instances,
                has_retaliation,
                defenses: build_defenses(self),
                negative_damage_mult: t(stat!("negativeDamageMult")),
                reflection_resist: t(stat!("defensivePercentReflectionResistance")),
                // `defensiveReflect` × (1 + `defensiveReflectModifier` %) (
                // `DefenseAttributeMisc_ReflectModifier` adds into the reflect
                // attributes' modifier); `defensiveReflectChance` not rolled.
                reflect: t(stat!("defensiveReflect"))
                    * (1.0 + t(stat!("defensiveReflectModifier")) * PCT),
                block_modifier: t(stat!("defensiveBlockModifier")),
                block_amount_modifier: t(stat!("defensiveBlockAmountModifier")),
                gear: dense_from(t),
                gear_off: self
                    .dual
                    .as_ref()
                    .map(|h| dense_from(|k| t(k) - h.main.val(k) + h.off.val(k))),
                dots: self
                    .dot_sources
                    .iter()
                    .map(|ds| dense_from(|k| ds.fields.val(k)))
                    .collect(),
                main_dots: self
                    .dual
                    .as_ref()
                    .map(|h| {
                        h.main_dots
                            .iter()
                            .map(|ds| dense_from(|k| ds.fields.val(k)))
                            .collect()
                    })
                    .unwrap_or_default(),
                off_dots: self
                    .dual
                    .as_ref()
                    .map(|h| {
                        h.off_dots
                            .iter()
                            .map(|ds| dense_from(|k| ds.fields.val(k)))
                            .collect()
                    })
                    .unwrap_or_default(),
            }
        })
    }
}

/// DB damage-type name of `conversionInType` / `conversionOutType`
/// (the name lookup used by the conversion `ConversionAttribute::Load`;
/// `Poison` = acid, `Life` = vitality, `Stun` = stun; any other name, e.g.
/// `Bleeding`, disables the conversion).
pub(crate) fn conversion_type(name: &str) -> Option<CombatType> {
    use CombatType as T;
    Some(match name {
        "Physical" => T::Physical,
        "Pierce" => T::Pierce,
        "Cold" => T::Cold,
        "Fire" => T::Fire,
        "Poison" => T::Acid,
        "Lightning" => T::Lightning,
        "Life" => T::Vitality,
        "Chaos" => T::Chaos,
        "Aether" => T::Aether,
        "Elemental" => T::Elemental,
        "Stun" => T::Stun,
        _ => return None,
    })
}

/// A record's conversions at a level (`conversionInType`/`OutType`/
/// `Percentage`, and the `…2` pair), appended into `v`.
fn conversions_of_into(rec: &Record, li: usize, v: &mut Vec<(CombatType, CombatType, f32)>) {
    for [pct, in_type, out_type] in crate::items::resolve::CONVERSION_FIELDS {
        let pct = level_value(rec, pct, li).unwrap_or(0.0);
        if pct <= 0.0 {
            continue;
        }
        if let (Some(i), Some(o)) = (
            rec.str(in_type).and_then(conversion_type),
            rec.str(out_type).and_then(conversion_type),
        ) {
            v.push((i, o, pct));
        }
    }
}

/// The chance of `field`'s attribute instance at `level_index` and the catalog entry that loads it, when it is a
/// chance-gated one ([`Gated`]): a `%` damage modifier with its own `...ModifierChance` (e.g. a monster's 35% physical
/// at 8% chance) is its own attribute instance, rolled per attack, so summing does not merge it with unconditional
/// ones (`gated_mods`). Chance-gated flat damage, DoT, crowd control and retaliation attributes likewise (one
/// instance per attribute per source, `DamageAttributeAbs::AddDamageToAccumulator`): their value fields and the
/// chance field are kept apart. `d` is `field`'s definition ([`def_of`]).
fn gate_of(
    rec: &Record,
    field: Sym,
    d: Option<&'static crate::attributes::FieldDef>,
    level_index: usize,
) -> Option<(f32, &'static crate::attributes::FieldDef)> {
    use crate::attributes::AttrFamily as F;
    // A `DamageAttribute_Physical`'s pierce ratio (`offensivePierceRatio`, `GetPierceRatio`) belongs to its instance.
    let ratio = field == stat!("offensivePierceRatio");
    let d = if ratio {
        def_of(stat!("offensivePhysicalMin"))
    } else {
        d
    }?;
    let s = syms(d);
    let own_chance = match d.family {
        F::OffenseModifier if s.modifier == Some(field) => s.chance,
        // `DamageAttributeDurMod::AddModifierToAccumulator` rolls and weighs its value and duration modifier on the
        // instance's chance as `DamageAttributeAbsMod` does its modifier.
        F::OffenseDurationModifier
            if s.modifier == Some(field) || s.duration_modifier == Some(field) =>
        {
            s.chance
        }
        F::Offense
        | F::OffenseBase
        | F::OffenseDuration
        | F::OffenseCrowdControl
        | F::Retaliation
        | F::RetaliationDuration
        | F::RetaliationCrowdControl
            if ratio
                || [s.min, s.max, s.duration_min, s.duration_max, s.chance]
                    .contains(&Some(field)) =>
        {
            s.chance
        }
        _ => None,
    };
    own_chance
        .and_then(|c| level_value(rec, c.as_str(), level_index))
        .filter(|c| *c > 0.0 && *c < 100.0)
        .map(|c| (c, d))
}

/// The chance-gated instances of `gated` (in roll order) of the `families`, grouped by attribute class and chance,
/// their fields under the plain names: one group per engine attribute instance, to roll on its own.
fn chance_instances(
    gated: &[Gated],
    families: &[crate::attributes::AttrFamily],
) -> Vec<(f32, &'static str, Stats)> {
    let mut out: Vec<(f32, &'static str, Stats)> = Vec::new();
    for g in gated {
        let d = g.def();
        if !families.contains(&d.family) {
            continue;
        }
        let i = match out
            .iter()
            .position(|(ch, cl, _)| *cl == d.class && *ch == g.chance)
        {
            Some(i) => i,
            None => {
                out.push((g.chance, d.class, Stats::default()));
                out.len() - 1
            }
        };
        out[i].2.insert(g.field, g.v);
    }
    out
}

/// Fields summed into `Profile::totals`: combat attributes plus the skill
/// attributes (`skillCooldownReduction`, `skillManaCostReduction`, their
/// `…Modifier`s, ...), which `SkillManager::GetTotalSkillAttribute` sums
/// over gear and passives.
fn is_total_field(k: &str) -> bool {
    use crate::attributes::{AttrFamily, lookup};
    k.starts_with("offensive")
        || k.starts_with("defensive")
        || k.starts_with("retaliation")
        || lookup(k)
            .is_some_and(|d| matches!(d.family, AttrFamily::SkillValue | AttrFamily::SkillModifier))
}

fn offense_defs() -> impl Iterator<Item = &'static crate::attributes::FieldDef> {
    use crate::attributes::AttrFamily as F;
    static DEFS: LazyLock<Vec<&'static crate::attributes::FieldDef>> = LazyLock::new(|| {
        crate::catalog::FIELDS
            .iter()
            .filter(|d| {
                matches!(
                    d.family,
                    F::Offense
                        | F::OffenseBase
                        | F::OffenseModifier
                        | F::OffenseDuration
                        | F::OffenseDurationModifier
                        | F::OffenseCrowdControl
                )
            })
            .collect()
    });
    DEFS.iter().copied()
}

/// One offense attribute slot of [`SLOTS`]: a catalog definition [`dense_from`] reads, in the per-attack roll
/// order (OffenseBase, Offense, OffenseDuration, OffenseCrowdControl). [`SlotVals`] is indexed by these slots.
#[derive(Clone, Copy)]
struct SlotDef {
    ty: CombatType,
    kind: SlotKind,
    /// [`SlotKind::Dot`]'s outcome filter.
    dot: DotKind,
    /// The min field (also the DoT slot key's field, [`dot_source_key`]).
    fmin: Sym,
    max: Option<Sym>,
    chance: Option<Sym>,
    dmin: Option<Sym>,
    dmax: Option<Sym>,
    /// `offensivePhysicalMin`: weapon-style base damage, skipped by the summed sources.
    base_physical: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum SlotKind {
    Hit,
    Dot,
    Cc,
}

#[derive(Clone, Copy, PartialEq)]
enum DotKind {
    Damage,
    Debuff,
    Skip,
}

/// One slot's raw field values from a source (0 when absent): min, max, chance, duration min/max.
/// The clamps / chance filter [`dense_from`] applies are the engine's, done per attack on these.
#[derive(Clone, Copy, Default)]
struct SlotVals([f32; 5]);

const SV_MIN: usize = 0;
const SV_MAX: usize = 1;
const SV_CHANCE: usize = 2;
const SV_DMIN: usize = 3;
const SV_DMAX: usize = 4;

const OFFENSE_SLOTS: usize = offense_slot_count();

const fn offense_slot_count() -> usize {
    use crate::attributes::AttrFamily as F;
    let fams = [
        F::OffenseBase,
        F::Offense,
        F::OffenseDuration,
        F::OffenseCrowdControl,
    ];
    let mut n = 0;
    let mut fi = 0;
    while fi < fams.len() {
        let (start, end) = crate::catalog::FAMILY_RANGES[fams[fi] as usize];
        let mut i = start;
        while i < end {
            let d = &crate::catalog::FIELDS[i];
            if d.min.is_some() && d.ty >= 1 && (d.ty as usize) <= CombatType::ALL.len() {
                n += 1;
            }
            i += 1;
        }
        fi += 1;
    }
    n
}

static SLOTS: LazyLock<Vec<SlotDef>> = LazyLock::new(|| {
    use crate::attributes::{AttrFamily as F, family};
    use CombatType as T;
    let mut v = Vec::new();
    for (fam, kind) in [
        (F::OffenseBase, SlotKind::Hit),
        (F::Offense, SlotKind::Hit),
        (F::OffenseDuration, SlotKind::Dot),
        (F::OffenseCrowdControl, SlotKind::Cc),
    ] {
        for d in family(fam) {
            let s = syms(d);
            let (Some(fmin), Some(ty)) = (s.min, d.combat_type()) else {
                continue;
            };
            let dot = if kind != SlotKind::Dot {
                DotKind::Skip
            } else if is_dot_damage(ty) {
                DotKind::Damage
            } else if matches!(
                ty,
                T::TotalSpeed
                    | T::AttackSpeed
                    | T::CastSpeed
                    | T::RunSpeed
                    | T::OffensiveAbility
                    | T::DefensiveAbility
                    | T::OffensiveReduction
                    | T::DefensiveReduction
                    | T::Fumble
                    | T::ProjectileFumble
                    | T::LifeLeech
                    | T::ManaLeech
                    | T::DamageMultiplier
            ) || (28..=37).contains(&(ty as u8))
            {
                DotKind::Debuff
            } else {
                DotKind::Skip
            };
            v.push(SlotDef {
                ty,
                kind,
                dot,
                fmin,
                max: s.max,
                chance: s.chance,
                dmin: s.duration_min,
                dmax: s.duration_max,
                base_physical: fmin == stat!("offensivePhysicalMin"),
            });
        }
    }
    assert!(v.len() == OFFENSE_SLOTS);
    v
});

fn dense_from(get: impl Fn(Sym) -> f32) -> [SlotVals; OFFENSE_SLOTS] {
    let mut out = [SlotVals::default(); OFFENSE_SLOTS];
    for (i, s) in SLOTS.iter().enumerate() {
        out[i] = SlotVals([
            get(s.fmin),
            s.max.map_or(0.0, &get),
            s.chance.map_or(0.0, &get),
            s.dmin.map_or(0.0, &get),
            s.dmax.map_or(0.0, &get),
        ]);
    }
    out
}

struct GlobalDef {
    def: &'static crate::attributes::FieldDef,
    global: Sym,
    xor: Sym,
    load_index: usize,
}

static GLOBAL_DEFS: LazyLock<Vec<GlobalDef>> = LazyLock::new(|| {
    offense_defs()
        .filter_map(|def| {
            let stem = def.global_stem()?;
            Some(GlobalDef {
                def,
                global: Sym::new(&text!(stem, "Global")),
                xor: Sym::new(&text!(stem, "XOR")),
                load_index: def.load_index(),
            })
        })
        .collect()
});

/// A min / max pair of one record's attribute: the engine keeps (min,
/// max(max − min, 0)) (`DamageAttributeAbs::LoadFromTable`,
/// `DamageAttributeDur::LoadFromTable` for damage and duration), so a max
/// below the min (absent) is the min. Done per record, before anything is
/// summed: a 25 flat from one source next to 1–2 from another is 26–27.
fn fill_max(fields: &mut Stats) {
    for d in offense_defs() {
        let s = syms(d);
        for (lo, hi) in [(s.min, s.max), (s.duration_min, s.duration_max)] {
            let (Some(lo), Some(hi)) = (lo, hi) else {
                continue;
            };
            let min = fields.val(lo);
            if min > 0.0 && fields.val(hi) < min {
                fields.insert(hi, min);
            }
        }
    }
}

/// Takes a record's global-chance attributes out of its fields
/// ([`GlobalGroup`]); `None` without any.
fn split_global(fields: &mut Stats, chance: f32, owner: u64) -> Option<GlobalGroup> {
    let mut g = GlobalGroup {
        chance,
        // The record's global store keys apart from its ungated DoTs.
        source: dot_source_key(owner, stat!("global")),
        ..Default::default()
    };
    let mut one_of: Vec<(usize, f32, Stats)> = Vec::new();
    for gd in GLOBAL_DEFS.iter() {
        let s = syms(gd.def);
        if fields.val(gd.global) == 0.0 {
            continue;
        }
        let own: Stats = s
            .fields()
            .filter_map(|f| fields.get(&f).map(|v| (f, *v)))
            .collect();
        // An attribute exists when its main value does (min, or modifier).
        let main = s
            .min
            .or(s.modifier)
            .and_then(|f| own.get(&f))
            .copied()
            .unwrap_or(0.0);
        if main == 0.0 {
            continue;
        }
        for f in s.fields() {
            fields.remove(&f);
        }
        if fields.val(gd.xor) != 0.0 {
            let c = s.chance.and_then(|f| own.get(&f)).copied().unwrap_or(0.0);
            one_of.push((gd.load_index, c, own));
        } else {
            g.all.push(own);
        }
    }
    if g.all.is_empty() && one_of.is_empty() {
        return None;
    }
    one_of.sort_by_key(|m| m.0);
    g.one_of = one_of.into_iter().map(|(_, c, f)| (c, f)).collect();
    Some(g)
}

/// The global-chance groups of an item's resolved attributes
/// (`items::resolve::Global`): one per damage store, the item's own tables
/// (base and affixes) being one store and each of its component, relic
/// bonus, augment and ascendant affix another. "One of" attributes keep the
/// store's creation order (the resolver's attribute order).
fn item_global_groups(attrs: &[crate::items::resolve::Attr], owner: u64) -> Vec<GlobalGroup> {
    use crate::items::resolve::Source as S;
    let store = |s: S| match s {
        S::Base | S::Prefix | S::Suffix | S::Modifier => S::Base,
        s => s,
    };
    let label = |s: S| match s {
        S::Relic => stat!("relic"),
        S::RelicBonus => stat!("relicbonus"),
        S::Augment => stat!("augment"),
        S::Ascendant => stat!("ascendant"),
        _ => stat!("base"),
    };
    let mut out: Vec<(S, GlobalGroup)> = Vec::new();
    for a in attrs {
        let Some(gl) = a.global else { continue };
        let key = store(a.source);
        let i = out.iter().position(|g| g.0 == key).unwrap_or_else(|| {
            out.push((
                key,
                GlobalGroup {
                    chance: gl.chance,
                    source: dot_source_key(owner, label(key)),
                    ..Default::default()
                },
            ));
            out.len() - 1
        });
        let g = &mut out[i].1;
        if gl.xor {
            // Its own chance weighs the pick.
            let own = crate::attributes::class_def(a.class)
                .and_then(|d| d.chance)
                .and_then(|c| a.get(c))
                .unwrap_or(0.0);
            g.one_of.push((own, a.values.iter().copied().collect()));
        } else {
            g.all.push(a.values.iter().copied().collect());
        }
    }
    out.into_iter()
        .map(|g| g.1)
        .filter(|g| g.chance > 0.0)
        .collect()
}

/// What [`add_fields`] adds for one record at one level index, cached per record and level index
/// ([`CONTRIBUTIONS`]).
struct Contribution {
    /// Summed into `totals`.
    totals: Vec<(Sym, f32)>,
    /// The chance-gated fields, summed into `gated` ([`add_gated`]).
    gated: Vec<Gated>,
    group: Option<GlobalGroup>,
    owner: u64,
    /// The record's ungated DoTs (their own source, [`push_dot_source`]).
    ungated: Stats,
}

/// Level indices below this are cached (skill levels, pak columns, monster levels); past it the sum is made per call.
type RecordContributions = crate::paged::Paged<Contribution, 16>;

static CONTRIBUTIONS: gd_formats::arz::Side<RecordContributions> = gd_formats::arz::Side::new();

fn contribution(rec: &Record, level_index: usize) -> Contribution {
    let owner = match rec.f32(DOT_SLOT_FIELD) {
        Some(slot) => slot as u64,
        None => anvil_platform::collections::hash_one(rec.name),
    };
    let mut own: Stats = rec
        .fields()
        .iter()
        .filter(|(k, _)| is_total_field(k))
        .filter_map(|(k, _)| level_value(rec, k, level_index).map(|v| (Sym::new(k), v)))
        .collect();
    fill_max(&mut own);
    // Without a global chance the global lists add nothing
    // (`DamageAttributeStore::AddDamageToAccumulator`).
    let chance = own.val(stat!("offensiveGlobalChance"));
    let group = split_global(&mut own, chance, owner).filter(|_| chance > 0.0);
    // Each field's gate, and whether it is one of the record's ungated DoTs, their own source (the
    // chance-gated instances stay in `gated`: `chance_instances` splits them, each rolled per attack).
    let mut ungated = Stats::default();
    let mut totals = Vec::with_capacity(own.len());
    let mut gated = Vec::new();
    for (k, v) in own {
        match gate_of(rec, k, def_of(k), level_index) {
            Some((c, d)) => gated.push(Gated::new(k, d, c, v)),
            None => {
                if is_dot_field(k) {
                    ungated.insert(k, v);
                }
                totals.push((k, v));
            }
        }
    }
    Contribution {
        totals,
        gated,
        group,
        owner,
        ungated,
    }
}

fn add_fields(
    totals: &mut Totals,
    groups: &mut Vec<GlobalGroup>,
    dots: &mut Vec<DotSource>,
    rec: &Record,
    level_index: usize,
) {
    let mut apply = |c: &Contribution| {
        for &(k, v) in &c.totals {
            totals.plain.add(k, v);
        }
        for &g in &c.gated {
            add_gated(&mut totals.gated, g);
        }
        if let Some(g) = &c.group {
            groups.push(g.clone());
        }
        push_dot_source(dots, c.owner, &c.ungated);
    };
    match CONTRIBUTIONS
        .get(rec, RecordContributions::default)
        .and_then(|t| t.get(level_index, || contribution(rec, level_index)))
    {
        Some(c) => apply(c),
        None => apply(&contribution(rec, level_index)),
    }
}

fn finish(
    rules: &Rules,
    acc: &CharAttrAccumulator,
    level: i32,
    totals: Totals,
    attack_speed: f32,
    is_player: bool,
    armed: bool,
) -> Profile {
    let mut sheet = CharacterSheet::compute(acc, level, &rules.formulas);
    if is_player {
        sheet.apply_player_regen(&rules.regen);
    }
    let Totals {
        plain: totals,
        mut gated,
    } = totals;
    sort_gated(&mut gated);
    let t = |k: Sym| totals.val(k);
    let resistances = expand_resistances(t);
    let (mut physical, pierce_ratio) = base_physical(t);
    if !armed {
        // No right-hand weapon: the hand hit's base physical joins the passives' ([`HAND_HIT_DAMAGE`]).
        physical.0 += HAND_HIT_DAMAGE.0;
        physical.1 += HAND_HIT_DAMAGE.1;
    }
    Profile {
        level,
        sheet,
        physical,
        pierce_ratio,
        // The bonus protection of sets, passives and devotions (items' is folded in beforehand, `item_armor`).
        protection: t(stat!("defensiveProtection")) + t(stat!("defensiveBonusProtection")),
        armor_regions: Vec::new(),
        slot_armor: ArrayVec::new(),
        absorption: if t(stat!("defensiveAbsorption")) > 0.0 {
            t(stat!("defensiveAbsorption"))
        } else {
            rules.caps.armor_absorption
        },
        resistances,
        totals,
        gated,
        attack_speed: if attack_speed > 0.0 {
            attack_speed
        } else {
            1.0
        },
        speeds: [1.0; 3],
        base_speeds: [1.0; 3],
        speed_caps: [SpeedCap::default(); 3],
        is_player,
        pet: false,
        conversions: Vec::new(),
        dual: None,
        global_groups: Vec::new(),
        shield: None,
        active_costs: [0.0; 3],
        race: Vec::new(),
        racial: Vec::new(),
        racial_hands: [0; 2],
        req_reduction: crate::items::req_reduction::Reduction::from_acc(acc),
        charged: Vec::new(),
        dot_sources: Vec::new(),
        combat_cache: CombatMemo::default(),
    }
}

/// The base (weapon) physical damage and pierce ratio of a totals reading: `offensivePhysicalMin` / `Max` (a max
/// below the min is the min) and `offensivePierceRatioMin`.
///
/// PORT: the totals sum every ungated source's base physical into one `CombatAttributeDamage_BasePhysical`, with the
/// weapon's ratio. The engine keeps one per source and `CombatAttributeAccumulator::MergePhysicalDamage` merges them
/// into the first with a ratio above 0, in collection order (non-weapons, passives, then weapons); a non-weapon
/// record's own ungated `offensivePierceRatio` (`DamageAttribute_Physical::GetPierceRatio`) is therefore not read (no
/// stock record sets one). Chance-gated instances keep their own ratio ([`gate_of`]).
fn base_physical(t: impl Fn(Sym) -> f32) -> ((f32, f32), f32) {
    let min = t(stat!("offensivePhysicalMin"));
    (
        (min, t(stat!("offensivePhysicalMax")).max(min)),
        t(stat!("offensivePierceRatioMin")),
    )
}

/// Conversions of resolved item attributes (`ConversionAttribute`: the percentage and the damage type names).
fn attr_conversions(attrs: &[crate::items::resolve::Attr]) -> Vec<(CombatType, CombatType, f32)> {
    attrs
        .iter()
        .filter(|a| a.store == crate::items::resolve::StoreKind::Conversion)
        .filter_map(|a| {
            let pct = a.values.first()?.1;
            let c = a.conv?;
            (pct > 0.0).then_some((conversion_type(c.from)?, conversion_type(c.to)?, pct))
        })
        .collect()
}

/// The right-hand weapon (`EquipManager::GetWeaponIdRight`): a shield or a focus only ever sits in the left hand.
fn is_main_hand(i: &crate::items::resolve::ResolvedItem) -> bool {
    i.is_weapon && !matches!(i.class, "WeaponArmor_Shield" | "WeaponArmor_Offhand")
}

fn armor_region(class: &str) -> Option<Region> {
    match class {
        "ArmorProtective_Head" => Some(Region::Head),
        "ArmorProtective_Chest" => Some(Region::Torso),
        "ArmorProtective_Hands" => Some(Region::Arms),
        "ArmorProtective_Legs" => Some(Region::Legs),
        "ArmorProtective_Feet" => Some(Region::Feet),
        "ArmorProtective_Shoulders" => Some(Region::Shoulders),
        _ => None,
    }
}

/// The player ([`player_from_items`]): bio base values (the save's, or the pc record's for a new character), worn
/// items' resolved totals and item-set bonuses. `bio_values` are the base Physique/Cunning/Spirit without spent
/// attribute points, `allocated` every point spent ([`BioStore::allocate`]); base Life / Energy are rebuilt from the
/// attributes ([`BioStore::update_health_and_mana`]); `skills` are learned stat skills
/// (`skills::SkillBook::stat_sources`); `item_dots` the DoT sources of the items and sets ([`ItemSums::dots`]).
#[allow(
    clippy::too_many_arguments,
    reason = "flat build parameters shared by the player constructors"
)]
fn player_inner(
    db: &Database,
    rules: &Rules,
    pc_record: &str,
    level: i32,
    bio_values: Option<[f32; 3]>,
    allocated: AllocatedPoints,
    mut totals: Totals,
    regions: RegionArmor,
    equipment: Vec<&[crate::items::resolve::Attr]>,
    item_sets: Vec<&[crate::items::resolve::Attr]>,
    skills: &[(&Record, usize)],
    dual_melee: bool,
    armed: bool,
    item_dots: Vec<DotSource>,
) -> Option<Profile> {
    let rec = db.get(pc_record)?;
    let mut bio = BioStore::from_record(rec);
    let original = [
        CharAttr::Physique,
        CharAttr::Cunning,
        CharAttr::Spirit,
        CharAttr::Life,
        CharAttr::Energy,
    ]
    .map(|a| bio.base.value[a as usize]);
    if let Some(v) = bio_values {
        for (a, v) in [CharAttr::Physique, CharAttr::Cunning, CharAttr::Spirit]
            .into_iter()
            .zip(v)
        {
            bio.base.value[a as usize] = v;
        }
    }
    bio.allocate(&rules.levels, allocated);
    bio.update_health_and_mana(&rules.rates, original);
    let mut groups = Vec::new();
    let mut dots = item_dots;
    for (sk, li) in skills {
        add_fields(&mut totals, &mut groups, &mut dots, sk, *li);
    }
    let pak = rules.player_pak.and_then(|n| db.get_sym(n));
    if let Some(pak) = pak {
        add_fields(&mut totals, &mut groups, &mut dots, pak, rules.balance);
    }
    // `Player::ContributeMutator*` pass the constant level 1 (column 0), not the character level.
    let mutator_col = 0;
    let mutators: Vec<&Record> = rules
        .mutators_player
        .iter()
        .filter_map(|&n| db.get_sym(n))
        .collect();
    for m in &mutators {
        add_fields(&mut totals, &mut groups, &mut dots, m, mutator_col);
    }
    let slow_cap = rules.caps.player_defense_cap[(rules.balance / 4).min(2)];
    let contributions = Contributions {
        skills,
        item_sets,
        game_balance: pak
            .map(|p| (p, rules.balance))
            .into_iter()
            .chain(mutators.iter().map(|m| (*m, mutator_col)))
            .collect(),
        equipment,
        slow_resistance: crate::stats::slow_resistance(
            totals.plain.val(stat!("defensiveTotalSpeedResistance")),
            slow_cap,
        ),
    };
    let acc = accumulate(&bio, &rules.rates, &contributions);
    let mut p = finish(
        rules,
        &acc,
        level,
        totals,
        rec.f32("characterAttackSpeed").unwrap_or(1.0),
        true,
        armed,
    );
    p.global_groups = groups;
    p.dot_sources = dots;
    p.set_speeds(rules, &acc, &bio.base, SpeedClass::Player, dual_melee);
    {
        use CharAttr::*;
        p.sheet.base = crate::stats::BioBase {
            attributes: [Physique, Cunning, Spirit, Life, Energy].map(|a| bio.base.get(a)),
            regen: [bio.base.get(LifeRegen), bio.base.get(EnergyRegen)],
            original: [original[0], original[1], original[2]],
        };
    }
    p.armor_regions = region_list(&regions);
    p.race = crate::racial::races_of(rec);
    p.racial = crate::racial::of_skills(skills.iter().copied());
    // Passive skills / devotions (`Skill_Passive::CollectPassiveConversionAttributes`).
    for (sk, li) in skills {
        conversions_of_into(sk, *li, &mut p.conversions);
    }
    Some(p)
}

/// A character skill attribute summed over gear and passives (`SkillManager::GetTotalSkillAttribute`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SkillAttr {
    CooldownReduction,
    ManaCostReduction,
    ComboChargeSpendReduction,
}

impl SkillAttr {
    /// The attribute's value and `…Modifier` fields.
    fn keys(self) -> (Sym, Sym) {
        match self {
            Self::CooldownReduction => (
                stat!("skillCooldownReduction"),
                stat!("skillCooldownReductionModifier"),
            ),
            Self::ManaCostReduction => (
                stat!("skillManaCostReduction"),
                stat!("skillManaCostReductionModifier"),
            ),
            Self::ComboChargeSpendReduction => (
                stat!("skillComboChargeSpendReduction"),
                stat!("skillComboChargeSpendReductionModifier"),
            ),
        }
    }
}

/// `SkillAttributeAccumulator::GetValue`: `|v| * (modifier * 0.01) + v` in that f32 order.
pub fn skill_attribute_value(v: f32, modifier: f32) -> f32 {
    v.abs() * (modifier * PCT) + v
}

/// `attr` of `totals`: value + |value| × `<field>Modifier` %.
pub fn skill_attribute(totals: &Stats, attr: SkillAttr) -> f32 {
    let (field, modifier) = attr.keys();
    let v = totals.val(field);
    skill_attribute_value(v, totals.val(modifier))
}

impl Profile {
    /// The character's total of a skill attribute over gear and passives: value + |value|
    /// × `<field>Modifier` % (`Player::CalculateSkillValues`
    /// and the manager part of `Skill::GetTotalSkillAttribute`).
    pub fn skill_attribute(&self, attr: SkillAttr) -> f32 {
        skill_attribute(&self.totals, attr)
    }
}

#[derive(Clone, Default)]
pub struct Hit {
    pub missed: bool,
    pub critical: bool,
    pub miss: Option<combat::MissReason>,
    /// The hit roll's damage multiplier (with the crit damage bonus) and
    /// critical tier (`CalculateDamageModifier`).
    pub multiplier: f32,
    pub tier: u32,
    /// The attack's style (`ParametersCombat.attackStyle`): the sleep wake
    /// (`DurationDamageManager::BeginNewAttack`) runs for every style but
    /// retaliation / debuff / reflection.
    pub kind: AttackKind,
    pub total: f32,
    /// The defender's racial absolute pool after the hit ([`combat::HitResult::racial_left`]).
    pub racial_left: f32,
    /// Instant damage applied to the defender's life, per type and in order
    /// ([`combat::HitResult::applied`]): each is one `Character::SubtractLife`
    /// (overkill included).
    pub applied: Vec<(CombatType, f32)>,
    /// The attack's damage types, bit `1 << type` ([`combat::HitResult::types`]).
    pub types: u64,
    pub damage: f32,
    pub dots: Vec<combat::DotDamage>,
    pub reflex: Vec<(CombatType, f32)>,
    pub influence: combat::Influence,
    pub reflected: Vec<combat::Damage>,
    pub energy_burned: f32,
    /// Life returned to the attacker ([`combat::HitResult::leeched`]): the
    /// leech percent of the life the hit removed, healed as a flat life
    /// bonus (`TakeAttack`'s tail → `Character::TakeBonus`).
    pub leeched: f32,
    pub energy_absorbed: f32,
    pub blocked: bool,
    /// The defender's reflect links' share ([`combat::HitResult::link_copy`],
    /// [`attack_linked`]).
    pub link_copy: Vec<combat::Damage>,
}

/// A hit's scalar outcome, for messages that outlive the hit's lists ([`Hit::summary`]).
#[derive(Clone, Copy, PartialEq)]
pub struct HitSummary {
    pub missed: bool,
    pub critical: bool,
    pub miss: Option<combat::MissReason>,
    pub blocked: bool,
    pub multiplier: f32,
    pub tier: u32,
    pub total: f32,
}

impl Hit {
    /// Overwrites `self` with the hit `r` made (the lists are swapped in, so both keep their capacity).
    fn set(&mut self, r: &mut combat::HitResult, kind: AttackKind, damage: f32) {
        self.missed = r.miss.is_some();
        self.critical = r.roll.multiplier > 1.0;
        self.miss = r.miss;
        self.multiplier = r.roll.multiplier;
        self.tier = r.roll.tier;
        self.kind = kind;
        self.total = r.total;
        self.racial_left = r.racial_left;
        self.damage = damage;
        self.influence = r.influence;
        self.energy_burned = r.energy_burned;
        self.leeched = r.leeched;
        self.energy_absorbed = r.energy_absorbed;
        self.blocked = r.blocked;
        self.types = r.types;
        core::mem::swap(&mut self.applied, &mut r.applied);
        core::mem::swap(&mut self.dots, &mut r.dots);
        core::mem::swap(&mut self.reflex, &mut r.reflex);
        core::mem::swap(&mut self.reflected, &mut r.reflected);
        core::mem::swap(&mut self.link_copy, &mut r.link_copy);
    }

    /// The scalar outcome, for messages that do not carry the lists.
    pub fn summary(&self) -> HitSummary {
        HitSummary {
            missed: self.missed,
            critical: self.critical,
            miss: self.miss,
            blocked: self.blocked,
            multiplier: self.multiplier,
            tier: self.tier,
            total: self.total,
        }
    }

    /// The damage `CombatManager::ApplyDamage` hands `GameEngine::RegisterDamage`:
    /// every applied amount, overkill included.
    pub fn applied_total(&self) -> f32 {
        self.applied.iter().map(|a| a.1).sum()
    }

    /// The largest single life subtraction (`Character::SubtractLife` hands
    /// each amount to `PlayStats::TallyDamageReceived`).
    pub fn largest_applied(&self) -> f32 {
        self.applied.iter().fold(0.0, |m, a| m.max(a.1))
    }

    /// `Character::SubtractLife`'s overkill: an amount that leaves the
    /// life (starting at `life_before`) at or below 0 and is at least `threshold`
    /// (`maxLife * gibThreshold / 100`).
    pub fn overkills(&self, life_before: f32, threshold: f32) -> bool {
        let mut life = life_before;
        self.applied.iter().any(|&(_, v)| {
            life -= v;
            life <= 0.0 && v >= threshold
        })
    }
}

/// An attack's Offensive Ability: the sheet's less the attacker's
/// `OffensiveAbility` debuff, ≥ 0 (`TakeAttack`'s `ParametersCombat` value;
/// `CombatManager::RecordHit` records it).
pub fn debuffed_offensive_ability(p: &Profile, debuffs: &Debuffs) -> f32 {
    (p.sheet.offensive_ability - debuffs.get(CombatType::OffensiveAbility)).max(0.0)
}

/// A defender's Defensive Ability: the sheet's less its `DefensiveAbility`
/// debuff, ≥ 0 (`DesignerCalculateDefensiveAbility`, as `TakeAttack` and
/// `RecordHit` use it).
pub fn debuffed_defensive_ability(p: &Profile, debuffs: &Debuffs) -> f32 {
    (p.sheet.defensive_ability - debuffs.get(CombatType::DefensiveAbility)).max(0.0)
}

/// Debuffs active on a character (`DurationDamageManager` fixed damage:
/// the largest active value per type, `GetFixedDamage`).
#[derive(Clone, Default)]
pub struct Debuffs(pub Vec<(CombatType, f32)>);

impl Debuffs {
    pub fn get(&self, ty: CombatType) -> f32 {
        self.0
            .iter()
            .filter(|d| d.0 == ty)
            .map(|d| d.1)
            .fold(0.0, f32::max)
    }
}

pub struct SkillUse<'a> {
    pub record: &'a Record,
    pub level_index: usize,
    /// Learned modifiers of the skill (record, level index): their fields add
    /// to the skill's own, `weaponDamagePct` included
    /// (`Skill::CollectLocalOffensiveDamageAttributes` →
    /// `AddModifierOffensiveDamageAttributes`, `CollectLocalWeaponDamage`).
    pub mods: &'a [(&'a Record, usize)],
    /// The weapon-pool skill a `Skill_WPAttack` runs under (Fire Strike,
    /// Cadence…): its damage (with its modifiers) adds,
    /// its weapon % multiplies (`Skill_WPAttack::CollectLocalWeaponDamage`).
    pub parent: Option<&'a SkillUse<'a>>,
    /// Scale of the record's own fields (not its modifiers'): Righteous
    /// Fervor's charge multiplier (`Skill_WeaponPool_ChargedScaling::
    /// CollectLocalOffensiveDamageAttributes` / `CollectLocalWeaponDamage`), or a potion
    /// secondary's `Skill::GetPotionScale` / 100 ([`crate::skills::potion_scale`]: its own damage attributes and
    /// `weaponDamagePct` scale, its learned modifiers' attributes do not); 1 otherwise.
    pub scale: f32,
    /// Scale of the whole hit's damage: a projectile burst / ring's range
    /// falloff ([`range_scale`]); 1 otherwise.
    pub damage_scale: f32,
    /// `TakeAttack` combat style of the hit (`ParametersCombat.combatStyle`, as the
    /// skill's `TargetResult` passes it to `CollectCombatParameters`:
    /// weapon attacks melee, projectiles ranged, radius / spell skills style
    /// 0 = [`AttackKind::Direct`] for `Skill_AttackRadius`,
    /// `…RadiusLightning`, `…LineFan`, `…PathCharge`, the projectile
    /// classes).
    pub style: AttackKind,
    /// The combo charge bonus of this use, (100 + multiplier) % (the
    /// `DamageScaleInfo.comboFactor`, applied after the % modifiers); 0 = none.
    pub combo: f32,
    /// The attacker's worn weapons (right, left), when known: a modifier's
    /// `weaponDamagePct` counts only if they suit the modifier itself.
    pub hands: Option<(
        Option<crate::equip::WeaponType>,
        Option<crate::equip::WeaponType>,
    )>,
    /// An item skill (`Skill.isItemSkill`: `SkillManager::AddItemSkills` / `Skill::SetAsItemSkill`, the skills worn
    /// gear grants): `Skill::GetManaCost` takes its cost unreduced ([`skill_energy_cost`]).
    pub item_skill: bool,
}

/// `projectileDamageRange<n>Min/Max/Scale` (n = 1..3) of
/// `Skill_AttackProjectileBurst` / `Skill_AttackProjectileRing` /
/// `SkillSecondary_AttackProjectileRing`: a hit whose projectile travelled
/// a distance in (min, max] deals scale % of its damage (every damage
/// attribute's `ScaleDamage`, the multiplier excepted; the first matching
/// band with a non-zero scale) `Load` / `TargetResult`. None when
/// no band applies.
pub fn range_scale(rec: &Record, distance: f32) -> Option<f32> {
    let bands = match bake::record_bakes(rec) {
        Some(b) => b.bands,
        None => bake::range_bands(rec),
    }?;
    bands.iter().find_map(|&[lo, hi, scale]| {
        ((lo != 0.0 || hi != 0.0) && distance > lo && distance <= hi && scale != 0.0)
            .then_some(scale * 0.01)
    })
}

/// The energy cost of a skill (`Skill::GetManaCost`):
/// `skillManaCost` of the record and its learned modifiers,
/// × (1 − reduction %), floored at 0. The reduction is the skill's own
/// `skillManaCostReduction` (+ |value| × `…Modifier` %) plus the character's
/// total (`GetTotalSkillAttribute`). An item skill (`item_skill`)
/// or a potion (`Skill_ChargePotion`) pays unreduced. `roll(chance)` decides
/// each chance-gated reduction instance (`SkillAttribute::GetTotalValue`
/// rolls a chance inside (0, 100) per call); pass `|_| false`
/// for the plain value the hot slot's usable state shows (it asks without
/// the chance part).
pub fn skill_energy_cost(
    rec: &Record,
    level_index: usize,
    mods: &[(&Record, usize)],
    item_skill: bool,
    char_reduction: f32,
    mut roll: impl FnMut(f32) -> bool,
) -> f32 {
    let uses = || core::iter::once((rec, level_index)).chain(mods.iter().copied());
    let cost: f32 = uses().map(|(r, li)| bake_of(r, li).mana[0]).sum();
    if item_skill || bake_of(rec, level_index).charge_potion {
        return cost;
    }
    let mut rolled = |value: usize, chance: usize| -> f32 {
        uses()
            .map(|(r, li)| {
                let b = bake_of(r, li);
                let c = b.mana[chance];
                if c > 0.0 && c < 100.0 && !roll(c) {
                    0.0
                } else {
                    b.mana[value]
                }
            })
            .sum()
    };
    let v = rolled(1, 2);
    let m = rolled(3, 4);
    let cut = skill_attribute_value(v, m) + char_reduction;
    (cost * (1.0 - cut * PCT)).max(0.0)
}

impl<'a> SkillUse<'a> {
    pub fn new(record: &'a Record, level_index: usize) -> Self {
        Self {
            record,
            level_index,
            mods: &[],
            parent: None,
            scale: 1.0,
            damage_scale: 1.0,
            style: AttackKind::Melee,
            combo: 0.0,
            hands: None,
            item_skill: false,
        }
    }
    fn f(&self, k: Sym) -> f32 {
        self.own(k) + self.parent.as_ref().map_or(0.0, |p| p.f(k))
    }
    fn own(&self, k: Sym) -> f32 {
        bake_of(self.record, self.level_index).field(k) * self.scale
            + self
                .mods
                .iter()
                .map(|(r, li)| bake_of(r, *li).field(k))
                .sum::<f32>()
    }
    /// [`skill_energy_cost`] of this use: its record and learned modifiers
    /// (the weapon-pool parent's cost is not paid again).
    pub fn energy_cost(&self, char_reduction: f32, roll: impl FnMut(f32) -> bool) -> f32 {
        skill_energy_cost(
            self.record,
            self.level_index,
            self.mods,
            self.item_skill,
            char_reduction,
            roll,
        )
    }
    /// Whether the use has a `skillManaCost` (the cost of an attack without one is 0 whatever `item_skill` says).
    pub fn costs_energy(&self) -> bool {
        core::iter::once((self.record, self.level_index))
            .chain(self.mods.iter().copied())
            .any(|(r, li)| bake_of(r, li).mana[0] != 0.0)
    }
    /// `weaponDamagePct`: share of the attacker's weapon (and gear flat)
    /// damage the skill deals. A record without the field has 0 (
    /// `SkillProfile::GetWeaponDamagePct` / `Skill::CollectLocalWeaponDamage`,
    /// for `Skill_AttackWeapon*` and `Skill_WPAttack*` too); a 0 parent
    /// leaves the child's % unchanged, a non-zero one multiplies it
    /// (`Skill_WPAttack::CollectLocalWeaponDamage`). Port stand-in:
    /// a `Skill_WeaponPool_*` used as the hit's own record counts 100 (the
    /// game's default attack it rides on has its own %).
    pub(crate) fn weapon_pct(&self) -> f32 {
        // Modifiers add theirs × `GetPotionScale` (1 outside potions) only
        // when the weapons suit the modifier (`Skill::
        // CollectWeaponDamageFromModifiers`: its `QualifyingWeapon` and
        // `QualifyingHandState`).
        let b = bake_of(self.record, self.level_index);
        let v = b.weapon_pct * self.scale
            + self
                .mods
                .iter()
                .filter_map(|(r, li)| {
                    let m = bake_of(r, *li);
                    self.hands
                        .is_none_or(|(rh, lh)| m.qualifies(r, rh, lh))
                        .then_some(m.weapon_pct)
                })
                .sum::<f32>();
        let own = if v > 0.0 {
            v
        } else if b.weapon_pool {
            100.0
        } else {
            0.0
        };
        // A parent without a weapon % leaves it unchanged.
        let parent = self
            .parent
            .as_ref()
            .map(|p| p.weapon_pct())
            .filter(|p| *p > 0.0)
            .map_or(1.0, |p| p * PCT);
        own * parent
    }
    /// `retaliationDamagePct` of the skill at its level plus its modifiers'
    /// at theirs (`Skill::CollectLocalRetaliationDamagePercent` →
    /// `CollectRetaliationDamagePctFromModifiers`).
    /// `Skill::CollectCombatParameters` (Ashes of Malmouth on):
    /// above 0 the attack's retaliation accumulator gets the
    /// skill's own retaliation attributes and then the character's
    /// (`SkillManager::CollectAvailableRetaliationAttributes`: equipment,
    /// sets, skills but the attacking one), every value × % / 100, and the
    /// character's retaliation modifiers; that part goes through the attack's
    /// conversions and `Process` (no attribute scaling, the racial / combo
    /// `DamageScaleInfo`) and joins the attack's damage, so it lands with the
    /// attack's hit roll and the defender's defences.
    pub(crate) fn retaliation_pct(&self) -> f32 {
        bake_of(self.record, self.level_index).retaliation_pct
            + self
                .mods
                .iter()
                .map(|(r, li)| bake_of(r, *li).retaliation_pct)
                .sum::<f32>()
    }
    /// `offensiveDamageMultModifier` of the skill, its modifiers and its
    /// parent: one multiplier per record, max(1 + %, 0) each.
    fn damage_mult(&self) -> f32 {
        let f = |v: f32| (1.0 + v * PCT).max(0.0);
        let own = f(bake_of(self.record, self.level_index).damage_mult * self.scale);
        let mods = self
            .mods
            .iter()
            .map(|(r, li)| f(bake_of(r, *li).damage_mult))
            .product::<f32>();
        own * mods * self.parent.as_ref().map_or(1.0, |p| p.damage_mult())
    }
    /// Damage conversions of the skill, its modifiers and its parent
    /// (`Skill_WPAttack::CollectLocalConversionAttributes`: own,
    /// `AddModifierConversionAttributes`, then the parent's).
    fn conversions(&self) -> Vec<(CombatType, CombatType, f32)> {
        let mut v = Vec::new();
        self.conversions_into(&mut v);
        v
    }
    /// [`conversions`](Self::conversions) appended into a caller-held buffer, in the same order.
    fn conversions_into(&self, out: &mut Vec<(CombatType, CombatType, f32)>) {
        out.extend_from_slice(&bake_of(self.record, self.level_index).conversions);
        for (r, li) in self.mods {
            out.extend_from_slice(&bake_of(r, *li).conversions);
        }
        if let Some(p) = &self.parent {
            p.conversions_into(out);
        }
    }
}

type GroupMods = Vec<(Sym, f32)>;

/// One chance-weighted global attribute's dense damage values on the sheet ([`global_parts`]): its owner key and its
/// values with its own chance fields set to the weight the store gives it.
type GroupDmg = (u64, Box<[SlotVals; OFFENSE_SLOTS]>);

/// Per-attack buffers (the damage list, the global groups' modifier sums and damage sources, the chance-gated
/// modifiers, the skill's conversions, the retaliation part, the conversion buffers, the hit result): one per
/// thread, taken empty and returned cleared, so a nested or parallel attack never shares buffers and no value
/// survives an attack.
#[derive(Default)]
struct AttackScratch {
    damage: Vec<combat::Damage>,
    group_mods: GroupMods,
    gated: Vec<(usize, f32)>,
    group_damage: Vec<GroupDmg>,
    convs: Vec<combat::Conversion>,
    retaliation: Vec<combat::Damage>,
    convert: combat::ConvertScratch,
    result: combat::HitResult,
}

#[thread_local]
static ATTACK_SCRATCH: Cell<Option<AttackScratch>> = Cell::new(None);

/// Takes this thread's attack scratch, leaving an empty one (a nested call gets
/// fresh buffers and returns them; the outer call restores its own).
fn take_scratch() -> AttackScratch {
    ATTACK_SCRATCH.take().unwrap_or_default()
}

fn put_scratch(s: AttackScratch) {
    ATTACK_SCRATCH.set(Some(s));
}

/// The "one of" attribute a group's pick lands on (`DamageAttributeStore::AddDamageToAccumulator`: one roll
/// `rand × Σ chances`, the running sum of the attributes' own chances in list order reaching it).
fn pick_one_of(g: &GlobalGroup, rng: &mut Rng) -> Option<usize> {
    let target = rng.unit() * g.one_of.iter().map(|m| m.0).sum::<f32>();
    let mut acc = 0.0;
    g.one_of.iter().position(|m| {
        acc += m.0;
        target <= acc
    })
}

/// Global-chance groups ([`GlobalGroup`]): the modifier attributes that apply to this attack
/// (`DamageAttributeStore::AddModifierToAccumulator`, its own group roll and pick) join the totals (× their chance
/// weight on the sheet). The sheet (`display`) also builds the damage attributes here, as sources of their own
/// (their chance field set to the weight the sheet gives them), each with its attribute's owner key; in play
/// [`collect_damage`] rolls its own pass over the damage attributes.
fn global_parts(
    atk: &Profile,
    rng: &mut Rng,
    display: bool,
    group_mods: &mut GroupMods,
    group_damage: &mut Vec<GroupDmg>,
) {
    let chance_weight = |c: f32| if c > 0.0 && c < 100.0 { c * 0.01 } else { 1.0 };
    group_mods.clear();
    group_damage.clear();
    let mut add =
        |attrs: &CachedAttrs, dense: &[SlotVals; OFFENSE_SLOTS], weight: f32, owner: u64| {
            // Sheet weight: the global chance for "all", the own chance for the pick.
            let w = if display { chance_weight(weight) } else { 1.0 };
            for &(f, v) in &attrs.mods {
                let idx = match group_mods.iter().position(|x| x.0 == f) {
                    Some(i) => i,
                    None => {
                        group_mods.push((f, 0.0));
                        group_mods.len() - 1
                    }
                };
                group_mods[idx].1 += v * w;
            }
            if display && (!attrs.dmg.is_empty() || !attrs.chance.is_empty()) {
                let mut dense = *dense;
                for (i, s) in SLOTS.iter().enumerate() {
                    if s.chance.is_some_and(|cf| attrs.chance.contains(&cf)) {
                        dense[i].0[SV_CHANCE] = weight;
                    }
                }
                group_damage.push((owner, Box::new(dense)));
            }
        };
    for (g, cg) in atk.global_groups.iter().zip(&atk.combat_cache().groups) {
        let pick = if display {
            (!g.one_of.is_empty()).then_some(0)
        } else if !cg.has_mods || g.chance < rng.unit() * 100.0 {
            continue;
        } else if cg.one_of_mods {
            pick_one_of(g, rng)
        } else {
            None
        };
        for (i, a) in cg.all.iter().enumerate() {
            add(a, &cg.all_dmg[i], g.chance, cg.owners[i]);
        }
        if let Some(p) = pick {
            add(
                &cg.one_of[p],
                &cg.one_of_dmg[p],
                g.one_of[p].0,
                cg.owners[cg.all.len() + p],
            );
        }
    }
}

/// Chance-gated modifiers ([`Gated`], [`gate_of`]) that apply to this attack. The sheet's damage accumulator
/// (`Player::CalculateDamageValues(true)`, `SetModifyProcs`) weighs each by chance / 100 for a chance strictly between
/// 0 and 100 (`DamageAttributeAbsMod::AddModifierToAccumulator`, `GetChanceMultiplier`); its modifier rows read the
/// totals without them. A skill tooltip's store text (`tooltip`) has no accumulator: none apply. Flat damage
/// instances roll in `collect_damage` / `retaliation_parts`, not here.
fn gated_mods(
    atk: &Profile,
    rng: &mut Rng,
    display: bool,
    tooltip: bool,
    out: &mut Vec<(usize, f32)>,
) {
    out.clear();
    if tooltip {
        return;
    }
    for (i, (_, chance, v)) in atk.combat_cache().gated.iter().enumerate() {
        if display {
            out.push((i, *v * (*chance * 0.01)));
        } else if rng.unit() * 100.0 < *chance {
            out.push((i, *v));
        }
    }
}

#[derive(Default)]
struct TypeFields {
    /// [`hit_mod`]: the `OffenseModifier` fields of the type (and, for cold /
    /// fire / lightning, `Elemental`'s), table order.
    hit: Vec<Sym>,
    /// [`dot_mod`]: the `OffenseDurationModifier` (modifier, duration
    /// modifier) fields of the type.
    dot: Vec<(Option<Sym>, Option<Sym>)>,
    /// `retaliation_modifier_of`: `RetaliationModifier` modifier fields.
    ret_hit: Vec<Sym>,
    /// `retaliation_modifier_of` (DoT): `RetaliationDurationModifier`
    /// modifier fields.
    ret_dot: Vec<Sym>,
    /// [`modify_retaliation`]: `RetaliationDurationModifier` duration
    /// modifier fields.
    ret_dot_duration: Vec<Sym>,
}

fn type_fields(ty: CombatType) -> &'static TypeFields {
    static TABLE: LazyLock<Vec<TypeFields>> = LazyLock::new(|| {
        use crate::attributes::{AttrFamily as F, family};
        (0..=CombatType::ALL.len())
            .map(|id| {
                let Some(ty) = CombatType::from_id(id as u8) else {
                    return TypeFields::default();
                };
                let of = |d: &&crate::attributes::FieldDef| d.combat_type() == Some(ty);
                TypeFields {
                    hit: family(F::OffenseModifier)
                        .filter(|d| {
                            of(d)
                                || (ty.is_elemental()
                                    && d.combat_type() == Some(CombatType::Elemental))
                        })
                        .filter_map(|d| {
                            let s = syms(d);
                            s.value.or(s.modifier)
                        })
                        .collect(),
                    dot: family(F::OffenseDurationModifier)
                        .filter(of)
                        .map(|d| {
                            let s = syms(d);
                            (s.modifier, s.duration_modifier)
                        })
                        .collect(),
                    ret_hit: family(F::RetaliationModifier)
                        .filter(of)
                        .filter_map(|d| syms(d).modifier)
                        .collect(),
                    ret_dot: family(F::RetaliationDurationModifier)
                        .filter(of)
                        .filter_map(|d| syms(d).modifier)
                        .collect(),
                    ret_dot_duration: family(F::RetaliationDurationModifier)
                        .filter(of)
                        .filter_map(|d| syms(d).duration_modifier)
                        .collect(),
                }
            })
            .collect()
    });
    &TABLE[ty as usize]
}

/// A hit type's % modifier from an attribute source. `offensiveElementalModifier` adds its % as cold, fire and
/// lightning modifiers (`DamageAttributeAbsMod_Elemental::AddModifierToAccumulator`), so it also raises the thirds of
/// an Elemental damage; `offensiveTotalDamageModifier` goes to every hit type and DoT type
/// (`DamageAttributeAbsMod_TotalDamageModifier::AddModifierToAccumulator`).
fn hit_mod(get: impl Fn(Sym) -> f32, ty: CombatType) -> f32 {
    use CombatType as T;
    let total = if matches!(
        ty,
        T::Physical
            | T::Pierce
            | T::Cold
            | T::Fire
            | T::Acid
            | T::Lightning
            | T::Vitality
            | T::Chaos
            | T::Aether
    ) {
        get(stat!("offensiveTotalDamageModifier"))
    } else {
        0.0
    };
    total + type_fields(ty).hit.iter().map(|&f| get(f)).sum::<f32>()
}

/// A DoT type's (value %, duration %) from an attribute source.
fn dot_mod(get: impl Fn(Sym) -> f32, ty: CombatType) -> (f32, f32) {
    use CombatType as T;
    let mut m = if matches!(
        ty,
        T::Physical
            | T::Cold
            | T::Fire
            | T::Acid
            | T::Lightning
            | T::Vitality
            | T::Chaos
            | T::Aether
            | T::Bleeding
    ) {
        get(stat!("offensiveTotalDamageModifier"))
    } else {
        0.0
    };
    let mut dm = 0.0;
    for &(modifier, duration) in &type_fields(ty).dot {
        m += modifier.map_or(0.0, &get);
        dm += duration.map_or(0.0, &get);
    }
    (m, dm)
}

/// The character's own damage modifiers as its attacks get them on the
/// sheet's display accumulator (no skill): a hit type's %, a DoT type's
/// value % and duration % (`Player::CollectDamageModifiers` /
/// `CollectDamageDurationModifiers` → `CombatAttributeAccumulator::
/// GetTotalDamageModifierType` (type, hit / DoT) / `GetTotalDurationModifierType`,
/// over the accumulator `CalculateDamageModifiers` fills). That accumulator never gets
/// `CombatDisplayAccumulator::SetModifyProcs`, so a chance-gated modifier counts nothing there
/// (`GetChanceMultiplier` 0), unlike on the damage rows ([`gated_mods`]).
pub struct DisplayModifiers<'a> {
    profile: &'a Profile,
    group_mods: GroupMods,
}

impl<'a> DisplayModifiers<'a> {
    pub fn new(atk: &'a Profile) -> Self {
        let mut rng = Rng(0);
        let mut group_mods = GroupMods::default();
        let mut group_damage = Vec::new();
        global_parts(atk, &mut rng, true, &mut group_mods, &mut group_damage);
        DisplayModifiers {
            profile: atk,
            group_mods,
        }
    }
    fn get(&self, k: Sym) -> f32 {
        self.profile.totals.val(k)
            + self
                .group_mods
                .iter()
                .find(|x| x.0 == k)
                .map_or(0.0, |x| x.1)
    }
    pub fn hit(&self, ty: CombatType) -> f32 {
        hit_mod(|k| self.get(k), ty)
    }
    pub fn dot(&self, ty: CombatType) -> (f32, f32) {
        dot_mod(|k| self.get(k), ty)
    }
}

/// The processed damage list of one attack ([`attack_linked`] up to the defender side), its mana-burn ratio and crit
/// damage bonus (fraction); also what the sheet's DPS reads (`Skill::CollectCombatParameters`, [`display_damage`]).
///
/// `display` is the sheet's accumulator (`CombatDisplayAccumulator`, procs included): nothing rolls against chance; an
/// attribute or modifier with a chance strictly between 0 and 100 counts × chance / 100, others in full.
/// `tooltip`: a skill tooltip's store text (`DamageAttributeStore::ProcessText`): only the skill's full (≥ 100 %)
/// conversions apply, not the character's. `racial_pct`: the racial bonus against the target ([`racial_damage`]; 0 on
/// the sheet and tooltips).
#[allow(
    clippy::too_many_arguments,
    reason = "hot combat helper; flat scalars avoid a context struct"
)]
fn collect_damage(
    rules: &Rules,
    atk: Attacker<'_>,
    skill: &Option<SkillUse>,
    rng: &mut Rng,
    atk_debuffs: &Debuffs,
    display: bool,
    tooltip: bool,
    racial_pct: f32,
) -> (Vec<combat::Damage>, f32, f32) {
    let mut sc = take_scratch();
    let cache = atk.profile.combat_cache();
    let chance_weight = |c: f32| if c > 0.0 && c < 100.0 { c * 0.01 } else { 1.0 };
    use CombatType as T;
    let ad = |ty| atk_debuffs.get(ty);
    let out_red = outgoing_reduction(atk_debuffs);
    global_parts(
        atk.profile,
        rng,
        display,
        &mut sc.group_mods,
        &mut sc.group_damage,
    );
    let t = |k: Sym| atk.total(k) + sc.group_mods.iter().find(|x| x.0 == k).map_or(0.0, |x| x.1);
    // Damage multipliers (`offensiveDamageMultModifier`, e.g. a gear skill
    // modifier's -30 %) scale the damage after the other modifiers
    // (`CombatAttributeAccumulator::ModifyDamage` applies type 61 last;
    // `CombatAttribute_DamageMultiplier::Execute` covers every damage type
    // but pierce ratio, mana burn, disruption and % current life).
    // Every source adds its own multiplier attribute, applied one after the
    // other as max(1 + %, 0) (`DamageAttributeAbsMod_DamageMultiplier::
    // AddModifierToAccumulator`, `ModifyDamage`); the profile's
    // gear total counts as one source here (its sources are summed).
    let mult = (1.0 + t(stat!("offensiveDamageMultModifier")) * PCT).max(0.0)
        * skill.as_ref().map_or(1.0, |s| s.damage_mult());
    let total_mod = mult * skill.as_ref().map_or(1.0, |s| s.damage_scale.max(0.0));
    let weapon_scale = skill.as_ref().map_or(1.0, |s| s.weapon_pct() * PCT);
    let loc = skill.as_ref().map(|s| s.local(tooltip));
    let vars = CombatVars {
        strength: atk.profile.sheet.physique,
        dexterity: atk.profile.sheet.cunning,
        intelligence: atk.profile.sheet.spirit,
        character_level: atk.profile.level as f32,
        max_life: atk.profile.sheet.life,
        ..Default::default()
    };
    let scaling = AttackerScaling {
        formulas: &rules.formulas,
        vars,
    };
    gated_mods(atk.profile, rng, display, tooltip, &mut sc.gated);
    // The skill's own modifiers (its record, its modifiers, its parent) and
    // the character's: `Skill::CollectCombatParameters` applies the skill's
    // (`ModifyDamage`) before the skill's and the character's conversions,
    // the character's after them, so only the skill's travel with converted
    // damage (`combat::convert_damage`).
    let local_hit = |ty: CombatType| loc.as_ref().map_or(0.0, |l| l.hit[ty as usize]);
    let local_dot = |ty: CombatType| loc.as_ref().map_or((0.0, 0.0), |l| l.dot[ty as usize]);
    let player = |f: Sym| {
        t(f) + sc
            .gated
            .iter()
            .filter(|&&(i, _)| cache.gated[i].0 == f)
            .map(|&(_, v)| v)
            .sum::<f32>()
    };
    let modifier = |ty: CombatType| local_hit(ty) + hit_mod(player, ty);
    sc.damage.clear();
    let damage = &mut sc.damage;
    let (mut physical, pierce_ratio) = atk.base_physical();
    if atk.hands.is_some() && !display {
        // A `LeftHandHit` swing names no right-hand weapon, so the hand hit's base physical joins the left
        // weapon's (the sheet's left-hand accumulator has none).
        physical.0 += HAND_HIT_DAMAGE.0;
        physical.1 += HAND_HIT_DAMAGE.1;
    }
    if weapon_scale > 0.0 && physical.1 > 0.0 {
        let (min, max) = (
            physical.0 * total_mod * weapon_scale,
            physical.1 * total_mod * weapon_scale,
        );
        damage.push(combat::Damage::Weapon(WeaponDamage::roll(
            min,
            max,
            pierce_ratio,
            1.0,
            rng,
        )));
    }
    // Typed hit damage: weapon-like base (`offensiveBaseXMin/Max`, e.g. an
    // Aether dagger) and flat bonuses (`offensiveXMin/Max`), each with its
    // `offensiveXModifier` % and optional `offensiveXChance`; the attacker's
    // scaled by the weapon %, the skill's at full value.
    // One source's offense attributes, read from its dense [`SlotVals`] in [`SLOTS`] order (OffenseBase + Offense
    // hits, then OffenseDuration DoTs / debuffs, then OffenseCrowdControl): the interleaved `rng.unit()` draws and
    // f32 operations follow that order. `instance_weight`: a chance-gated instance already rolled (or weighted, on
    // the sheet); `None` rolls each attribute's own chance. `owner`: the source's DoT slot key base
    // ([`dot_source_key`]); `collect_dots`: false for the summed gear source (its damage DoTs come per owner from
    // `dot_sources`, in play and on the sheet).
    let collect_source = |vals: &[SlotVals; OFFENSE_SLOTS],
                          scale: f32,
                          skip_base_physical: bool,
                          instance_weight: Option<f32>,
                          rng: &mut Rng,
                          damage: &mut Vec<combat::Damage>,
                          owner: u64,
                          collect_dots: bool| {
        if scale <= 0.0 {
            return;
        }
        for (s, v) in SLOTS.iter().zip(vals.iter()) {
            // Base physical (`offensivePhysicalMin/Max`) is weapon-style damage: the attacker's is
            // dealt above, a chance-gated instance's below; the summed sources skip it (no roll).
            if s.kind == SlotKind::Hit && skip_base_physical && s.base_physical {
                continue;
            }
            let min = v.0[SV_MIN];
            if min <= 0.0 {
                continue;
            }
            let ty = s.ty;
            let max = if v.0[SV_MAX] >= min { v.0[SV_MAX] } else { min };
            let mut weight = 1.0;
            if let Some(w) = instance_weight {
                weight = w;
            } else if v.0[SV_CHANCE] > 0.0 {
                let c = v.0[SV_CHANCE];
                if s.kind == SlotKind::Cc {
                    // Crowd control rolls its chance even on the sheet (no display weight).
                    if rng.unit() * 100.0 > c {
                        continue;
                    }
                } else if display {
                    weight = chance_weight(c);
                } else if rng.unit() * 100.0 > c {
                    continue;
                }
            }
            match s.kind {
                SlotKind::Hit => {
                    let k = total_mod * scale * weight;
                    match ty {
                        // Life leech: % of the life removed, healed on the attacker.
                        // `DamageAttributeAbs_LifeLeech::AddDamageToAccumulator`: the weapon % is
                        // capped at 1; `Process` takes the outgoing reduction, no attribute scaling,
                        // no racial / combo scale; the type-61 multiplier applies.
                        T::LifeLeech => {
                            let k = total_mod * scale.min(1.0) * weight;
                            let red = |x: f32| {
                                (x - (x.abs() * out_red.total_pct * PCT + out_red.total_abs))
                                    .max(0.0)
                            };
                            damage.push(combat::Damage::LifeLeech {
                                value: red(min * k + (max - min) * k * rng.unit()),
                                min: red(min * k),
                                max: red(max * k),
                            });
                        }
                        // % current life: the skill's scale applies uncapped, no type-61 multiplier
                        // and no reduction (`..._PercentLife::Process`).
                        T::PercentCurrentLife => {
                            let k = skill.as_ref().map_or(1.0, |s| s.damage_scale.max(0.0))
                                * scale
                                * weight;
                            damage.push(combat::Damage::PercentCurrentLife {
                                value: min * k + (max - min) * k * rng.unit(),
                                min: min * k,
                                max: max * k,
                            });
                        }
                        // Fear / confusion / taunt / convert: no weapon scale
                        // (`CombatAttributeInfluenceDamage_*`; the roll × `GetChanceMultiplier`, 1 in
                        // play). Fear `Execute` adds a fixed-duration entry at >= 1 s; taunt, convert
                        // and disruption become the hit's `combat::Influence`.
                        T::Fear | T::Confusion | T::Taunt | T::Convert => {
                            let secs = (min + (max - min) * rng.unit()) * weight;
                            damage.push(combat::Damage::Reflex { ty, secs });
                        }
                        // Disruption seconds scale as % current life does.
                        T::Disruption => {
                            let k = skill.as_ref().map_or(1.0, |s| s.damage_scale.max(0.0))
                                * scale
                                * weight;
                            let secs = (min + (max - min) * rng.unit()) * k;
                            damage.push(combat::Damage::Reflex { ty, secs });
                        }
                        // `DamageAttribute_Physical::AddDamageToAccumulator`: a record's own
                        // `offensivePhysicalMin/Max` (a skill's: no skill record sets a pierce ratio) is a
                        // `CombatAttributeDamage_BasePhysical` too, so the armor takes it like a weapon's.
                        CombatType::Physical if s.base_physical => {
                            damage.push(combat::Damage::Weapon(WeaponDamage::roll(
                                min * k,
                                max * k,
                                0.0,
                                1.0,
                                rng,
                            )));
                        }
                        _ => {
                            if ty == CombatType::Elemental {
                                for h in
                                    combat::HitDamage::roll_elemental(min * k, max * k, 1.0, rng)
                                {
                                    damage.push(combat::Damage::Hit(h));
                                }
                            } else {
                                damage.push(combat::Damage::Hit(combat::HitDamage::roll(
                                    ty,
                                    min * k,
                                    max * k,
                                    1.0,
                                    rng,
                                )));
                            }
                        }
                    }
                }
                SlotKind::Dot => {
                    // Damage over time and debuffs (`offensiveSlowX…`, per second for
                    // `DurationMin/Max` seconds); damage types scale with the total damage modifier
                    // and the weapon %, debuff values do not.
                    let dmin = v.0[SV_DMIN];
                    let dmax = if v.0[SV_DMAX] >= dmin {
                        v.0[SV_DMAX]
                    } else {
                        dmin
                    };
                    let dur = dmin + (dmax - dmin) * rng.unit();
                    if dur <= 0.0 {
                        continue;
                    }
                    let dmg = s.dot == DotKind::Damage;
                    if s.dot == DotKind::Skip || (dmg && !collect_dots) {
                        continue;
                    }
                    let k = if dmg { total_mod * scale * weight } else { 1.0 };
                    let val = min * k + (max - min) * k * rng.unit();
                    damage.push(combat::Damage::Dot(combat::DotDamage {
                        ty,
                        dps: [val, min * k, max * k],
                        duration: dur,
                        base_duration: dur,
                        modifier: 0.0,
                        duration_modifier: 0.0,
                        scale_by_attributes: dmg,
                        hit_multiplier: 1.0,
                        source: dot_source_key(owner, s.fmin),
                    }));
                }
                SlotKind::Cc => {
                    // Crowd control (`offensiveStun/Freeze/…Min/Max` seconds): its `offensiveXModifier` % is
                    // added by `CombatAttributeAbsDamage::Process` with the rest of the processing, below.
                    let secs = (min + (max - min) * rng.unit()) * weight;
                    damage.push(combat::Damage::Reflex { ty, secs });
                }
            }
        }
    };
    // The gear source: the summed `totals` (the off-hand reading on a dual wielder's off-hand
    // swing). Its damage DoTs come per owner below, in play and on the sheet alike (`collect_dots`).
    let gear_vals = if atk.hands.is_some() {
        cache.gear_off.as_ref().unwrap()
    } else {
        &cache.gear
    };
    collect_source(gear_vals, weapon_scale, true, None, rng, damage, 0, false);
    // The skill's own damage (its record, learned modifiers and parent at their levels). With no
    // skill every field is 0, so the source rolls nothing — skipped.
    if let Some(l) = loc.as_ref() {
        collect_source(&l.dense, 1.0, false, None, rng, damage, l.owner, true);
    }
    // The global-chance groups' damage stores: the sheet's chance-weighted attributes (`global_parts`); in play
    // `DamageAttributeStore::AddDamageToAccumulator`'s pass: the group roll, every "all" attribute's own value
    // rolls, then the "one of" pick and the picked attribute's rolls.
    if display {
        for (owner, vals) in &sc.group_damage {
            collect_source(vals, weapon_scale, true, None, rng, damage, *owner, true);
        }
    } else {
        for (g, cg) in atk.profile.global_groups.iter().zip(&cache.groups) {
            if !cg.has_dmg || g.chance < rng.unit() * 100.0 {
                continue;
            }
            for (i, vals) in cg.all_dmg.iter().enumerate() {
                if !cg.all[i].dmg.is_empty() {
                    collect_source(
                        vals,
                        weapon_scale,
                        true,
                        None,
                        rng,
                        damage,
                        cg.owners[i],
                        true,
                    );
                }
            }
            if cg.one_of_has_dmg
                && let Some(p) = pick_one_of(g, rng)
                && !cg.one_of[p].dmg.is_empty()
            {
                let owner = cg.owners[cg.all.len() + p];
                collect_source(
                    &cg.one_of_dmg[p],
                    weapon_scale,
                    true,
                    None,
                    rng,
                    damage,
                    owner,
                    true,
                );
            }
        }
    }
    // The gear's and passives' DoTs per owning source (item instance / record): distinct owners
    // stack in the defender's DotManager, the same owner's re-application keeps max.
    // A dual wielder's swing deals its hand's weapon's DoTs, not the other hand's. The sheet's accumulator
    // (`CombatDisplayAccumulator`) holds one entry per source too (`SkillManager::
    // CollectAvailableOffensiveDamageAttributes`), each with its own duration: `Player::CollectDamageValues`
    // sums the entries of the row's duration (`CombatAttributeDurDamage::GetMinMaxDamage`), so two sources'
    // equal-duration DoTs add their damage and keep that duration.
    {
        let (hand_ds, hand_dense): (&[DotSource], &[[SlotVals; OFFENSE_SLOTS]]) =
            match atk.profile.dual.as_ref() {
                Some(h) if atk.hands.is_some() => (&h.off_dots, &cache.off_dots),
                Some(h) => (&h.main_dots, &cache.main_dots),
                None => (&[], &[]),
            };
        for (ds, vals) in atk
            .profile
            .dot_sources
            .iter()
            .zip(cache.dots.iter())
            .chain(hand_ds.iter().zip(hand_dense.iter()))
        {
            collect_source(vals, weapon_scale, true, None, rng, damage, ds.owner, true);
        }
    }
    // The character's chance-gated instances ([`Gated`], [`gate_of`]): one roll each, as the engine's
    // per-source attribute instances (`DamageAttributeAbs::AddDamageToAccumulator`).
    if weapon_scale > 0.0 {
        let instances = match &cache.offense_instances_off {
            Some(off) if atk.hands.is_some() => off,
            _ => &cache.offense_instances,
        };
        for inst in instances {
            let c = inst.chance;
            let weight = if display {
                chance_weight(c)
            } else if rng.unit() * 100.0 > c {
                continue;
            } else {
                1.0
            };
            let get = |k: Sym| inst.fields.val(k);
            // A gated `offensivePhysicalMin/Max` (`DamageAttribute_Physical`) is base physical
            // damage of its own: `DamageAttribute_Physical::AddDamageToAccumulator` adds a
            // `CombatAttributeDamage_BasePhysical` of its min / max × the chance multiplier × the
            // scale, with the pierce ratio of its own record (`offensivePierceRatio`,
            // `DamageAttribute_Physical::GetPierceRatio`, kept per instance by [`gate_of`]).
            let ((min, max), _) = base_physical(get);
            if min > 0.0 {
                let k = total_mod * weapon_scale * weight;
                damage.push(combat::Damage::Weapon(WeaponDamage::roll(
                    min * k,
                    max * k,
                    get(stat!("offensivePierceRatio")),
                    1.0,
                    rng,
                )));
            }
            collect_source(
                &inst.dense,
                weapon_scale,
                true,
                Some(weight),
                rng,
                damage,
                inst.owner,
                true,
            );
        }
    }
    // `CombatAttributeAccumulator::MergePhysicalDamage`, after everything is collected and before the conversions (a
    // skill tooltip's store text, `DamageAttributeStore::ProcessText`, has no accumulator).
    if !tooltip {
        combat::merge_physical(damage);
    }
    // Damage conversion on the flat values (`ConversionAttributeAccumulator::
    // Apply` → `CombatAttributeAccumulator::ConvertDamage`), then each
    // damage's % modifiers and processing (in this order: the accumulator
    // converts before `Process`).
    // Mana burn: a plain % of energy (its `…RatioAdder` raises the damage
    // ratio instead); no attribute scaling (it uses
    // `CombatAttributeAbsDamage::Process`, whose attribute scaling only
    // covers type 4).
    for d in damage.iter_mut() {
        match d {
            combat::Damage::Weapon(w) => w.physical_modifier = local_hit(T::Physical),
            combat::Damage::Hit(h) if h.ty == T::ManaBurn => {}
            combat::Damage::Hit(h) => h.modifier = local_hit(h.ty),
            combat::Damage::Dot(dot) => {
                let (m, dm) = local_dot(dot.ty);
                dot.modifier = if dot.scale_by_attributes { m } else { 0.0 };
                dot.duration_modifier = dm;
            }
            _ => {}
        }
    }
    sc.convs.clear();
    if let Some(s) = skill.as_ref() {
        s.conversions_into(&mut sc.convs);
    }
    if tooltip {
        sc.convs.retain(|c| c.2 >= 100.0);
    }
    let player_convs: &[_] = if tooltip {
        &[]
    } else {
        &atk.profile.conversions
    };
    combat::convert_damage_with(damage, &[&sc.convs, player_convs], &mut sc.convert);
    // `DamageScaleInfo`: the racial bonus (`DamageScaleInfo.racialBonus`, (100 + %) % when above 0) and the combo
    // charges (`DamageScaleInfo.comboFactor`).
    let combo_scale = DamageScale(
        if racial_pct > 0.0 {
            100.0 + racial_pct
        } else {
            0.0
        },
        skill.as_ref().map_or(0.0, |s| s.combo),
    );
    for d in damage.iter_mut() {
        match d {
            combat::Damage::Weapon(w) => {
                w.physical_modifier += hit_mod(player, T::Physical);
                // The weapon's pierce part takes the pierce modifier unscaled by a physical conversion:
                // `BasePhysical` holds a physical and a pierce modifier, and `ScaleModifiers` scales only the
                // physical one.
                w.pierce_modifier = modifier(T::Pierce);
                w.process(
                    &scaling,
                    &out_red,
                    combo_scale,
                    if weapon_scale > 0.0 {
                        ad(T::OffensiveReduction)
                    } else {
                        0.0
                    },
                );
            }
            // Mana burn, crowd control, influence and disruption are `CombatAttributeAbsDamage`s with its
            // `Process` (modifier %, the racial / combo scale, the outgoing reduction): no attribute scaling, which
            // only covers type 4.
            combat::Damage::Hit(h) if h.ty == T::ManaBurn => {
                h.scale_by_attributes = false;
                h.process(&scaling, &out_red, combo_scale);
            }
            combat::Damage::Hit(h) => {
                h.modifier += hit_mod(player, h.ty);
                h.process(&scaling, &out_red, combo_scale);
            }
            combat::Damage::Dot(dot) => {
                let (m, dm) = dot_mod(player, dot.ty);
                let dmg = dot.scale_by_attributes;
                if dmg {
                    dot.modifier += m;
                }
                dot.duration_modifier += dm;
                let red = if dmg {
                    out_red
                } else {
                    ReductionInfo::default()
                };
                dot.process(&scaling, &red, combo_scale);
            }
            combat::Damage::Reflex { ty, secs } => {
                let mut h = combat::HitDamage {
                    ty: *ty,
                    value: *secs,
                    min: *secs,
                    max: *secs,
                    modifier: modifier(*ty),
                    scale_by_attributes: false,
                };
                h.process(&scaling, &out_red, combo_scale);
                *secs = h.value;
            }
            _ => {}
        }
    }
    // `retaliationDamagePct`: the attack adds that % of the character's
    // retaliation (see [`SkillUse::retaliation_pct`]).
    let ret_pct = if display {
        0.0
    } else {
        skill.as_ref().map_or(0.0, |s| s.retaliation_pct())
    };
    if ret_pct > 0.0 {
        let get = |k: Sym| t(k) + skill.as_ref().map_or(0.0, |s| s.f(k));
        retaliation_damage(
            atk.profile,
            skill.as_ref(),
            get,
            ret_pct * PCT,
            rng,
            &[&sc.convs, player_convs],
            &mut sc.retaliation,
        );
        process_retaliation(
            &mut sc.retaliation,
            &AttackerScaling {
                formulas: &rules.formulas,
                vars: CombatVars::default(),
            },
            &out_red,
            combo_scale,
        );
        damage.append(&mut sc.retaliation);
    }
    let mana_burn_ratio = t(stat!("offensiveManaBurnDamageRatio"))
        + loc.as_ref().map_or(0.0, |l| l.mana_burn_ratio)
        + modifier(T::ManaBurn);
    // `Skill::CollectCombatParameters`: the skill's and
    // the character's type-59 modifiers sum into `ParametersCombat.critDamageBonus`,
    // stored as a fraction (`DamageAttributeAbsMod_CritDamageModifier`
    // × 0.01); `TakeAttack` adds it to the crit multiplier.
    let crit_damage_bonus = (player(stat!("offensiveCritDamageModifier"))
        + loc.as_ref().map_or(0.0, |l| l.crit_damage_modifier))
        * PCT;
    let damage = core::mem::take(damage);
    put_scratch(sc);
    (damage, mana_burn_ratio, crit_damage_bonus)
}

/// A skill record's combo fields at a level index: `skillComboChargeLevel` and `skillComboChargeDuration` in ms.
pub(crate) fn combo_fields(rec: &Record, li: usize) -> (i32, f32) {
    let b = bake_of(rec, li);
    (b.combo_level, b.combo_duration_ms)
}

/// The racial bonus `[%, absolute]` of an attack on a target of these races:
/// the skill's own and its modifiers' at their level,
/// plus the character's unless the skill has `excludeRacialDamage`.
pub fn racial_damage(atk: &Attacker, skill: &Option<SkillUse>, target: &[Sym]) -> [f32; 2] {
    let mut pct = [0.0; 2];
    if let Some(s) = skill {
        for (r, li) in core::iter::once((s.record, s.level_index)).chain(s.mods.iter().copied()) {
            if let Some((races, p)) = &bake_of(r, li).racial
                && races.iter().any(|r| target.contains(r))
            {
                pct[0] += p[0];
                pct[1] += p[1];
            }
        }
    }
    if !skill
        .as_ref()
        .is_some_and(|s| bake_of(s.record, s.level_index).exclude_racial)
    {
        let racial = &atk.profile.racial;
        let [right, left] = atk.profile.racial_hands.map(|n| n as usize);
        let (all, hands) = racial.split_at(racial.len() - right - left);
        let (right, left) = hands.split_at(right);
        let hand = if atk.hands.is_some() { left } else { right };
        let r = crate::racial::damage_against(all.iter().chain(hand), target);
        pct[0] += r[0];
        pct[1] += r[1];
    }
    pct
}

/// One hit of `atk` on `def` (current life `life`), the single attack entry
/// point: weapon / gear damage × the skill's weapon %, the skill's own
/// damage, all with the attacker's % modifiers ([`collect_damage`]), through
/// `take_attack`. `skill: None` is a plain weapon attack.
///
/// - `atk_debuffs` / `def_debuffs`: the debuffs active on the attacker (its
///   damage reductions, the `ReductionInfo` of its outgoing damage, OA loss
///   and fumble chance) and on the defender (DA loss, armor and resistance
///   reductions). "Reduced target's Physical Damage" (`OffensiveReduction`)
///   is a flat amount taken off every weapon damage part, only for attacks
///   with a weapon damage % (`Skill::CollectCombatParameters` passes it to
///   `ProcessDamage`, which only `CombatAttributeDamage_BasePhysical::Process`
///   uses).
/// - `def_energy`: the defender's current energy (`None`: full). Mana burn
///   takes at most what is left of it (`CombatAttributeAbsDamage_ManaBurn::
///   Execute`) and its damage follows the energy
///   actually burned.
/// - `absorb`: the defender's damage-absorbing buffs (their pools run down in
///   place).
/// - `link_absorb`: `GetReflectLinkDamageReduction` (the defender's reflect
///   links' summed `damageAbsorptionPercent`), giving [`Hit::link_copy`]. The
///   links' own damage cut (`Skill_AttackSpellReflectLink::ModifyDamage`) is
///   one `absorb` entry per link.
#[allow(
    clippy::too_many_arguments,
    reason = "flat combat inputs; hot path avoids a param struct"
)]
pub fn attack_linked(
    rules: &Rules,
    atk: Attacker<'_>,
    def: &Profile,
    life: &mut f32,
    def_energy: Option<f32>,
    block_cooldown_ms: &mut i32,
    rng: &mut Rng,
    skill: &Option<SkillUse>,
    atk_debuffs: &Debuffs,
    def_debuffs: &Debuffs,
    absorb: &mut [combat::Absorb],
    link_absorb: f32,
    out: &mut Hit,
    projectile_fumbled: bool,
) {
    use CombatType as T;
    let ad = |ty| atk_debuffs.get(ty);
    let [racial_pct, racial_abs] = racial_damage(&atk, skill, &def.race);
    let (damage, mana_burn_ratio, crit_damage_bonus) = collect_damage(
        rules,
        atk,
        skill,
        rng,
        atk_debuffs,
        false,
        false,
        racial_pct,
    );
    let mut sc = take_scratch();
    let mut attack = combat::Attack {
        kind: skill.as_ref().map_or(AttackKind::Melee, |s| s.style),
        offensive_ability: debuffed_offensive_ability(atk.profile, atk_debuffs),
        fumble_chance: ad(T::Fumble),
        projectile_fumbled,
        unblockable: false,
        crit_damage_bonus,
        // `ParametersCombat.manaCost` = `Skill::GetManaCost` (
        // `Skill::CollectCombatParameters`): the cost the
        // defender's energy absorption feeds on.
        energy_cost: skill.as_ref().map_or(0.0, |s| {
            s.energy_cost(
                atk.profile.skill_attribute(SkillAttr::ManaCostReduction),
                |c| rng.unit() * 100.0 <= c,
            )
        }),
        mana_burn_ratio,
        racial_damage: racial_abs,
        damage,
    };
    let mut d = defender(rules, def, *life, def_debuffs);
    if let Some(e) = def_energy {
        d.energy = e.min(d.energy_max).max(0.0);
    }
    d.absorb = absorb;
    d.link_absorb = link_absorb;
    d.block_cooldown_ms = *block_cooldown_ms;
    [d.racial_reduction, d.racial_defense] =
        crate::racial::defense_against(&def.racial, &atk.profile.race);
    combat::take_attack(&rules.formulas, &mut attack, &mut d, rng, &mut sc.result);
    *block_cooldown_ms = d.block_cooldown_ms;
    sc.damage = core::mem::take(&mut attack.damage);
    sc.damage.clear();
    let damage = (*life - d.life).max(0.0);
    *life = d.life.max(0.0);
    // Reflected debuffs (`CombatAttributeDurFixedDamage`, the only reflected
    // attributes flagged for the cap) scale by at most the reflector's
    // `Player::GetReflectCap` % (`ScaleDamage(pct, cap)`;
    // monsters have none).
    if def.is_player
        && rules.caps.player_reflect_cap > 0.0
        && sc.result.reflect_pct > rules.caps.player_reflect_cap
    {
        let k = rules.caps.player_reflect_cap / sc.result.reflect_pct;
        for dm in &mut sc.result.reflected {
            if let combat::Damage::Dot(dot) = dm
                && !is_dot_damage(dot.ty)
            {
                dot.dps.iter_mut().for_each(|x| *x *= k);
            }
        }
    }
    out.set(&mut sc.result, attack.kind, damage);
    put_scratch(sc);
}

/// `Skill_AttackSpellReflectLink::ReflectLinkDamage`:
/// a link's part of [`Hit::link_copy`]: every attribute scaled
/// by the skill's `damageAbsorptionReflectPercent`, the ones flagged for the
/// reflect cap (the debuffs, as in [`attack_linked`]) by at most the
/// reflector's `Player::GetReflectCap` (`playerReflectCap`; monsters: none).
/// The caster then attacks the link's target with it as a style-6 attack
/// (`Character::AttackTarget`), i.e. [`reflect`].
pub fn link_reflection(
    rules: &Rules,
    reflector: &Profile,
    copy: &[combat::Damage],
    reflect_pct: f32,
    out: &mut Vec<combat::Damage>,
) {
    let cap = rules.caps.player_reflect_cap;
    out.clear();
    out.extend(copy.iter().cloned().map(|mut d| {
        let pct = match &d {
            combat::Damage::Dot(dot)
                if !is_dot_damage(dot.ty) && reflector.is_player && cap > 0.0 =>
            {
                reflect_pct.min(cap)
            }
            _ => reflect_pct,
        };
        d.scale(pct);
        d
    }));
}

/// `CombatManager::ReflectCombatDamage`: the
/// reflected damage hits the original attacker as a style-6 attack (always
/// lands; `TakeAttack` scales it by 1 − the attacker's uncapped
/// `defensivePercentReflectionResistance` %, at least 0; never reflected again). `damage` is the attack's list, consumed
/// (the caller reuses its capacity); `out` is the hit made; `false` when `damage` is empty
/// (`out` untouched).
#[allow(
    clippy::too_many_arguments,
    reason = "flat combat inputs; hot path avoids a param struct"
)]
pub fn reflect(
    rules: &Rules,
    reflector: &Profile,
    attacker: &Profile,
    attacker_life: &mut f32,
    damage: &mut Vec<combat::Damage>,
    rng: &mut Rng,
    attacker_debuffs: &Debuffs,
    out: &mut Hit,
) -> bool {
    if damage.is_empty() {
        return false;
    }
    let mut attack = combat::Attack {
        kind: AttackKind::Reflection,
        offensive_ability: reflector.sheet.offensive_ability,
        fumble_chance: 0.0,
        projectile_fumbled: false,
        unblockable: true,
        crit_damage_bonus: 0.0,
        energy_cost: 0.0,
        mana_burn_ratio: 0.0,
        racial_damage: 0.0,
        damage: core::mem::take(damage),
    };
    let mut d = defender(rules, attacker, *attacker_life, attacker_debuffs);
    [d.racial_reduction, d.racial_defense] =
        crate::racial::defense_against(&attacker.racial, &reflector.race);
    let mut sc = take_scratch();
    combat::take_attack(&rules.formulas, &mut attack, &mut d, rng, &mut sc.result);
    *damage = core::mem::take(&mut attack.damage);
    let dealt = (*attacker_life - d.life).max(0.0);
    *attacker_life = d.life.max(0.0);
    out.set(&mut sc.result, AttackKind::Reflection, dealt);
    out.critical = false;
    out.reflected.clear();
    out.link_copy.clear();
    put_scratch(sc);
    true
}

/// The defender side of a hit: resistances, armor, `defensiveXDuration`,
/// and the debuffs on it (DA, armor and resistance reductions). The
/// profile-derived parts come from [`CombatCache`].
fn defender<'a>(rules: &Rules, def: &'a Profile, life: f32, def_debuffs: &Debuffs) -> Defender<'a> {
    use CombatType as T;
    let dd = |ty| def_debuffs.get(ty);
    let res_red = ReductionInfo {
        total_pct: dd(T::TotalResistanceReductionPercent),
        total_abs: dd(T::TotalResistanceReductionAbsolute),
        physical_pct: dd(T::PhysicalResistanceReductionPercent),
        physical_abs: dd(T::PhysicalResistanceReductionAbsolute),
        elemental_pct: dd(T::ElementalResistanceReductionPercent),
        elemental_abs: dd(T::ElementalResistanceReductionAbsolute),
    };
    let diff = (rules.balance / 4).min(2);
    let cap = if def.is_player {
        rules.caps.player_defense_cap[diff]
    } else if def.pet {
        // `Pet::GetDefenseAttributeCap` ([`Profile::pet`]).
        rules.caps.player_pet_defense_cap[diff]
    } else {
        // `Monster::GetDefenseAttributeCap` reads
        // `monsterDefenseCap` at the difficulty.
        rules.caps.monster_defense_cap[diff]
    };
    let cache = def.combat_cache();
    Defender {
        defensive_ability: debuffed_defensive_ability(def, def_debuffs),
        // `CanIDodgeAttack` / `CanIDeflectProjectile`:
        // character attributes 27 / 28, percent.
        dodge: def.sheet.dodge,
        deflect: def.sheet.deflect,
        defenses: &cache.defenses,
        resistance_cap: cap,
        resistance_reduction: res_red,
        armor_reduction: dd(T::DefensiveReduction),
        // `CombatManager::TakeAttack`: `(DDM.GetFixedDamage(61) + 100) +
        // accumulator.GetTotalDefenseType(61)` (the defender's `negativeDamageMult`,
        // `DefenseAttributeMisc_NegativeDamageMultiplier::AddToAccumulator`).
        // `negativeDamageMultChance` is not rolled (no stock record sets it).
        damage_taken_pct: 100.0 + dd(T::DamageMultiplier) + cache.negative_damage_mult,
        // `GetTotalDefenseType(63)` of the unprocessed defenses: no cap, only the `max(1 - x, 0)` floor.
        reflection_resist: cache.reflection_resist,
        // The player's `playerReflectCap` applies to reflected debuffs only.
        reflect: cache.reflect,
        // The shield block (`TakeAttack`: the left hand's shield, defense
        // types 55 `defensiveBlockModifier` / 56 `defensiveBlockAmountModifier`,
        // character attribute 25 shortens the recovery).
        shield: def.shield,
        absorb: &mut [],
        link_absorb: 0.0,
        block_cooldown_ms: 0,
        block_recovery_reduction: def.sheet.block_recovery_reduction,
        block_modifier: cache.block_modifier,
        block_amount_modifier: cache.block_amount_modifier,
        // Against the attacker's races, set per attack.
        racial_reduction: 0.0,
        racial_defense: 0.0,
        // `TakeAttack` tail: character attribute 26, percent of the
        // attack's energy cost.
        energy_absorption: def.sheet.energy_absorption,
        // Full unless the caller passes the current energy ([`attack_linked`]).
        energy: def.sheet.energy,
        energy_max: def.sheet.energy,
        life,
    }
}

/// The profile-derived defenses of [`defender`] ([`CombatCache`]): resistances (with the `defensiveCrowdControl`
/// split, a 0 entry for each of the ten damage types a Character holds), armor pieces and `defensiveXDuration`
/// entries. Debuff reads are per hit (`TakeAttack`).
fn build_defenses(def: &Profile) -> Vec<Defense> {
    use crate::attributes::{AttrFamily, family};
    use CombatType as T;
    let mut defenses: Vec<Defense> = Vec::new();
    for &(ty, value) in &def.resistances {
        // `DefenseAttributeAbs_CrowdControl::AddToAccumulator`:
        // `defensiveCrowdControl` (type 54) becomes four
        // restricted defenses — stun, freeze, petrify, trap — merged into
        // ones already held (`AddDefense`).
        let types: &[CombatType] = if ty == T::CrowdControl {
            &[T::Stun, T::Freeze, T::Petrify, T::Trap]
        } else {
            core::slice::from_ref(&ty)
        };
        for &t in types {
            let held = defenses.iter_mut().find_map(|d| match d {
                Defense::Resistance { ty, value, .. } if *ty == t => Some(value),
                _ => None,
            });
            match held {
                Some(v) => *v += value,
                None => defenses.push(crate::sheet::resistance_defense(def, t, value)),
            }
        }
    }
    // `DefenseAttributeStore_Character::Load` reads every typical defense with `LoadFromTable(.., true)`, which keeps
    // an absent or zero field as a 0 entry: a Character always holds the ten damage resistances, so a flat or %
    // resistance reduction acts on a 0 % one (negative resistance).
    for t in T::ALL_RESISTANCES {
        let missing = !defenses
            .iter()
            .any(|d| matches!(d, Defense::Resistance { ty, .. } if *ty == t));
        if missing {
            defenses.push(crate::sheet::resistance_defense(def, t, 0.0));
        }
    }
    let cache_mods = |k: Sym| def.totals.val(k);
    let pmod = cache_mods(stat!("defensiveProtectionModifier"));
    let amod = cache_mods(stat!("defensiveAbsorptionModifier"));
    for (r, p) in &def.armor_regions {
        defenses.push(Defense::Armor {
            region: Some(*r),
            protection: *p,
            absorption: def.absorption,
            protection_modifier: pmod,
            absorption_modifier: amod,
        });
    }
    if def.protection > 0.0 {
        defenses.push(Defense::Armor {
            region: None,
            protection: def.protection,
            absorption: def.absorption,
            protection_modifier: pmod,
            absorption_modifier: amod,
        });
    }
    // `defensiveXDuration`: shorter DoTs/debuffs of that type.
    for dd in family(AttrFamily::DefenseDuration) {
        let (Some(f), Some(ty)) = (syms(dd).value, dd.combat_type()) else {
            continue;
        };
        let v = def.totals.val(f);
        if v != 0.0 {
            defenses.push(Defense::DurationResistance {
                ty,
                value: v,
                modifier: 0.0,
                cap_bonus: crate::sheet::resistance_cap_bonus(def, ty),
            });
        }
    }
    defenses
}

fn outgoing_reduction(debuffs: &Debuffs) -> ReductionInfo {
    use CombatType as T;
    let ad = |ty| debuffs.get(ty);
    ReductionInfo {
        total_pct: ad(T::TotalDamageReductionPercent),
        total_abs: ad(T::TotalDamageReductionAbsolute),
        physical_pct: ad(T::PhysicalDamageReductionPercent),
        elemental_pct: ad(T::ElementalDamageReductionPercent),
        ..Default::default()
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "flat build parameters, no builder"
)]
pub fn player_from_items(
    db: &Database,
    idb: &Database,
    rules: &Rules,
    pc_record: &str,
    level: i32,
    bio: Option<[f32; 3]>,
    allocated: AllocatedPoints,
    items: &[&crate::items::ResolvedItem],
    skills: &[(&Record, usize)],
) -> Option<Profile> {
    // Base weapon damage comes from the main weapon only, and a shield's flat damage fields (base
    // `offensivePhysicalMin`, affixes, components) never reach the main hand's attacks (module docs).
    let main = items.iter().position(|i| i.sums(db).main_hand);
    // Only matching one-handed weapon categories form a dual-wield pair.
    // The melee-only speed cap must not apply to a pair of pistols.
    let main_type = main.and_then(|n| items[n].sums(db).weapon_type);
    let dual_melee = main_type.is_some_and(crate::equip::WeaponType::one_handed_melee);
    let off = items.iter().enumerate().position(|(n, i)| {
        if Some(n) == main {
            return false;
        }
        let ty = i.sums(db).weapon_type;
        if dual_melee {
            ty.is_some_and(crate::equip::WeaponType::one_handed_melee)
        } else {
            main_type == Some(crate::equip::WeaponType::Ranged1h)
                && ty == Some(crate::equip::WeaponType::Ranged1h)
        }
    });
    let dual_melee = dual_melee && off.is_some();
    // The sheet's left-hand accumulator exists for any weapon in the left hand, whatever its category
    // (`Player::CalculateDamageValues` collects `SkillManager::CollectAvailableOffensiveDamageAttributes` for the
    // left weapon id; `CharacterWindow::CombineHandDamage` with `SkillManager::IsLeftHandWeapon`); only the
    // dual-wield speed rules above need a matching pair.
    let left = items
        .iter()
        .enumerate()
        .position(|(n, i)| Some(n) != main && i.sums(db).main_hand);
    let mut hands = HandFlats::default();
    let mut extra_armor = 0.0;
    let mut slot_armor = ArrayVec::new();
    debug_assert!(items.len() <= WORN_SLOTS);
    // Each entry's DoT sources ([`ItemSums::dots`]): a shield deals none, and a dual wielder's weapons keep
    // theirs for their own hand.
    let mut item_dots: Vec<DotSource> = Vec::new();
    // The items' fields, then the sets' and the items' general armor, summed in that order. Armor pieces protect
    // their body region only (hit regions, `combatRegion*Chance`); the rest of the protection is general.
    let mut totals = Totals::default();
    let mut regions: RegionArmor = [None; REGION_SLOTS];
    for (n, i) in items.iter().enumerate() {
        let sums = i.sums(db);
        extra_armor += sums.extra_armor;
        if let Some(r) = sums.region
            && sums.extra_armor > 0.0
        {
            slot_armor.push((r, sums.extra_armor));
        }
        if Some(n) == main && left.is_some() {
            hands.main_dots.clone_from(&sums.dots);
            hands.main.clone_from(&sums.flat.plain);
            hands.main_gated.clone_from(&sums.flat.gated);
        } else if Some(n) == left {
            hands.off.clone_from(&sums.flat.plain);
            hands.off_gated.clone_from(&sums.flat.gated);
            // The off-hand's DoTs are its hand's alone (the flat swap).
            hands.off_dots.clone_from(&sums.dots);
        } else {
            item_dots.extend(sums.dots.iter().cloned());
        }
        for (k, v) in &sums.rest.plain {
            add_item_field(&mut totals.plain, &mut regions, sums.region, k, *v);
        }
        for &g in &sums.rest.gated {
            add_gated(&mut totals.gated, g);
        }
        if Some(n) != left {
            for (k, &v) in &sums.flat.plain {
                // A non-weapon's flat physical (`DamageAttribute_Physical`) is a base physical that merges into the
                // main weapon's (`Character::GetEquipArmorDamageAttributes`); only a weapon's stays in its hand.
                if Some(n) != main
                    && (k == stat!("offensivePierceRatioMin")
                        || (i.is_weapon
                            && (k == stat!("offensivePhysicalMin")
                                || k == stat!("offensivePhysicalMax"))))
                {
                    continue;
                }
                add_item_field(&mut totals.plain, &mut regions, sums.region, k, v);
            }
            for &g in &sums.flat.gated {
                add_gated(&mut totals.gated, g);
            }
        }
    }
    let sets = crate::items::sets::active_sets(idb, items);
    let set_sums: Vec<(u64, AttrSums)> = sets
        .iter()
        .map(|set| {
            let owner = anvil_platform::collections::hash_one(set.record);
            (owner, AttrSums::of(&set.bonus, owner))
        })
        .collect();
    for (_, sums) in &set_sums {
        for (k, &v) in &sums.totals.plain {
            add_item_field(&mut totals.plain, &mut regions, None, k, v);
        }
        for &g in &sums.totals.gated {
            add_gated(&mut totals.gated, g);
        }
        item_dots.extend(sums.dots.iter().cloned());
    }
    // The items' component / augment armor entries (general armor), after the sets.
    if extra_armor != 0.0 {
        totals.plain.add(stat!("defensiveProtection"), extra_armor);
    }
    let mut p = player_inner(
        db,
        rules,
        pc_record,
        level,
        bio,
        allocated,
        totals,
        regions,
        items.iter().map(|i| i.attrs.as_slice()).collect(),
        sets.iter().map(|s| &*s.bonus).collect(),
        skills,
        dual_melee,
        main.is_some(),
        item_dots,
    )?;
    p.slot_armor = slot_armor;
    p.global_groups.extend(
        items
            .iter()
            .flat_map(|i| i.sums(db).groups.iter().cloned())
            .chain(set_sums.iter().flat_map(|s| s.1.groups.iter().cloned())),
    );
    for i in items {
        p.conversions.extend(i.sums(db).conversions.iter().copied());
    }
    for (_, sums) in &set_sums {
        p.conversions.extend(sums.conversions.iter().copied());
    }
    if main.is_some() && left.is_some() {
        p.dual = Some(Box::new(hands));
    }
    p.shield = worn_shield(db, items.iter().copied());
    // Weapon-class items join only their hand's hits ([`Profile::racial_hands`]): the non-weapons, then the right
    // weapons, then the left (a left weapon that is not the dual partner never swings).
    for hand in [None, Some(false), Some(true)] {
        let start = p.racial.len();
        for (n, i) in items.iter().enumerate() {
            if hand == i.is_weapon.then_some(Some(n) == left) {
                p.racial.extend(i.sums(db).racial.iter().cloned());
            }
        }
        if let Some(l) = hand {
            p.racial_hands[l as usize] = (p.racial.len() - start) as u32;
        }
    }
    Some(p)
}

const REGION_SLOTS: usize = Region::Shoulders as usize + 1;

/// A profile's armor per body region while it is summed: indexed by `Region as usize`, `None` for a region without
/// an entry.
type RegionArmor = [Option<f32>; REGION_SLOTS];

/// The regions with an entry, in `Region` order ([`Profile::armor_regions`]).
fn region_list(armor: &RegionArmor) -> Vec<(Region, f32)> {
    use Region as R;
    [
        R::FullyProtected,
        R::Unprotected,
        R::Head,
        R::Torso,
        R::Arms,
        R::Legs,
        R::Feet,
        R::Shoulders,
    ]
    .into_iter()
    .filter_map(|r| armor[r as usize].map(|v| (r, v)))
    .collect()
}

/// Adds one field of a worn item (or set) into a player's totals: an armor piece's protection goes to its body region
/// (`region`), the rest to the totals.
fn add_item_field(
    totals: &mut Stats,
    regions: &mut RegionArmor,
    region: Option<Region>,
    k: Sym,
    v: f32,
) {
    if let Some(r) = region
        && k == stat!("defensiveProtection")
    {
        *regions[r as usize].get_or_insert(0.0) += v;
    } else {
        totals.add(k, v);
    }
}

/// The worn shield's block stats (its record's fields,
/// `WeaponArmor_Shield::Load`).
fn worn_shield<'a>(
    db: &Database,
    mut items: impl Iterator<Item = &'a crate::items::ResolvedItem>,
) -> Option<combat::Shield> {
    let i = items.find(|i| i.sums(db).shield)?;
    db.get(&i.item.base_name).map(combat::Shield::from_record)
}
