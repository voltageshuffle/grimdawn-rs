//! Player skills: mastery bars and class skills, the rules for spending skill
//! points, and which learned skills feed the character's stats.
//!
//! Data: a mastery's `_classtree_classNN.dbr` (`SkillTree`, `skillName1..N`,
//! the mastery bar first) lists its skills; a skill's `skillTier` needs mastery
//! level `skillMasteryTierLevel[tier - 1]` (`gameengine.dbr`, read by
//! `SkillProfile::LoadProfile` / `GameEngine::GetSkillMasteryTierLevels`);
//! `skillMaxLevel` caps it.
//! Parents (`SkillManager::CreateAndLoadSkill`):
//! loading a tree in order, a mastery clears the current base skill, any
//! other skill that is neither a `Skill_Modifier` (transmuters and
//! `Skill_ProjectileModifier` derive from it) nor a `SkillSecondary` becomes
//! it; a modifier's base is its `subSkillName` when set, else the current
//! base, and a secondary's the current base (`Skill::AddBaseSkill` list),
//! whose secondary list (`Skill.secondarySkills`) it joins: that list is what
//! `Skill::GetSecondarySkills` returns. Gear skill modifiers
//! that are secondaries go to a second list (`Skill.itemSecondarySkills`,
//! `Skill::AddToItemSecondarySkills` from `SkillManager::
//! AddItemSkillModifiers`); `Skill::ActivateSecondarySkills`
//! runs both, the sheet's skill rollovers read only the first. A
//! skill with base skills can take points only while one of them has a
//! level (`Skill::IsBaseSkillEnabled`, checked by the skill
//! window in GrimDawn.exe); one without (e.g. right after the mastery)
//! always can. Masteries allowed
//! = 1 from player level 2, 2 from level 10 (`masteryIncrementLevel`
//! 1;10, one step per level-up in `SkillManager::UpdateMasteriesAllowed`
//! from `Character::ReceiveExperience`). Stats: [`SkillBook::stat_sources`]
//! (masteries, passives, switched-on toggles with their buff records, and
//! their modifiers, any `Skill_Modifier` class, transmuters included); every other skill acts when cast. A class
//! counts through the passive collectors its vtable really overrides, the rest being `Skill`'s empty ones: a
//! `Skill_OnHitAttackRadius` (Vindictive Flame, Counterstrike) has the character, skill, retaliation, retaliation
//! modifier, defense and racial defense ones only, so its own `offensive*` hit damage never reaches the sheet's
//! damage rows ([`without_offense`]); `Skill_BuffRadius(Toggled)` only the character one; `SkillSecondary_PetModifier`
//! and the `Skill_Transmuter` / `Skill_Modifier` of a skill that is no stat source none (a pet's modifier or aura
//! reaches the owner only as a buff while that pet exists; a transmuter's `skillManaCostReduction` is its skill's own).
//! A passive, a mastery bar and a modifier count only while `Skill::IsSkillEnabled`, the availability
//! `Skill::SetAvailability` leaves (`Skill::Update` stores it for the main player): its weapon requirements
//! (`QualifyingWeapon`, `QualifyingHandState`; Shield Training, the two-hander and dual-wield passives) must
//! hold for the worn weapons ([`SkillBook::hands`]). A skill's level is `Skill::GetCurrentLevel`: the points
//! spent plus the item bonus levels, capped at `max(skillUltimateLevel, skillMaxLevel)`, 0 while no point is
//! spent; the bonuses (`SkillManager::SetSkillLevelAugment`, `SetMasteryAugment`, `SetAllSkillAugment`) call
//! the virtual `Skill::IncrementAugmentedSkillLevel` of every skill object they reach, but `Skill_Mastery`'s
//! slot is an empty stub: a mastery bar never takes an item bonus (its `characterStrength` ... come from
//! the points spent, index level − 1, however many "+ all skills" the gear has). Item augments read `augmentSkillName1..6` and
//! `augmentMasteryName1..3` (`ItemSkillAugment::Load`).
//!
//! [`SkillTrees`] holds the class trees and what is derived from them (bases,
//! modifier parents, potion parents, enumerations, tier levels); every rule that needs a
//! tree takes it. A skill class's constructor facts are one table ([`skill_class`]).
use crate::anim::AnimType;
use crate::equip::WeaponType;
use crate::prelude::*;
use anvil_platform::borrow::Cow;
use anvil_platform::sync::LazyLock;
use anvil_platform::text;
use gd_formats::arz::{Derived, Record, Side};
use gd_formats::sym::Sym;
use gd_formats::sym::{SymMap, SymSet};
use gd_formats::vfs::Database;

/// The class tree record paths of classes 1..=10, in class order.
pub(crate) static CLASS_TREE_PATHS: LazyLock<[String; 10]> = LazyLock::new(|| {
    core::array::from_fn(|i| {
        let n = i + 1;
        format!(
            "records/skills/playerclass",
            Zeros(n, 2),
            "/_classtree_class",
            Zeros(n, 2),
            ".dbr"
        )
    })
});

pub fn class_trees(db: &Database) -> Vec<(u32, String)> {
    (1..=10u32)
        .filter_map(|n| {
            let path = &CLASS_TREE_PATHS[n as usize - 1];
            db.get(path).map(|_| (n, path.clone()))
        })
        .collect()
}

static SKILL_NAME_KEYS: LazyLock<[String; 64]> =
    LazyLock::new(|| core::array::from_fn(|i| format!("skillName", i + 1)));

/// The first of [`tree_skills`] (the mastery bar), without listing the rest.
pub(crate) fn tree_mastery(db: &Database, tree: &str) -> Option<Sym> {
    let r = db.get(tree)?;
    SKILL_NAME_KEYS.iter().find_map(|k| r.str(k)).map(Sym::new)
}

pub fn tree_skills(db: &Database, tree: &str) -> Vec<Sym> {
    let Some(r) = db.get(tree) else {
        return Vec::new();
    };
    SKILL_NAME_KEYS
        .iter()
        .filter_map(|k| r.str(k).map(Sym::new))
        .collect()
}

/// The record holding a skill's display data (icon, name, max level, tier):
/// buff and pet skills keep it in `buffSkillName` / `petSkillName`.
pub fn display_record_ref<'a>(db: &'a Database, skill: &str) -> Option<&'a Record> {
    let first = db.get(skill)?;
    let has =
        |r: &Record| r.str("skillDisplayName").is_some() || r.str("skillUpBitmapName").is_some();
    let mut r = first;
    // Pet modifiers → pet skill → its buff: follow up to three links.
    for _ in 0..3 {
        if has(r) {
            return Some(r);
        }
        // Walks `buffSkillName` / `petSkillName` links to the record holding a field (not the profile lookup).
        let Some(next) = ["buffSkillName", "petSkillName"]
            .iter()
            .find_map(|k| r.str(k).and_then(|p| db.get(p)))
        else {
            break;
        };
        r = next;
    }
    Some(if has(r) { r } else { first })
}

/// The record a skill's `SkillProfile` (duration, radius, cost, cooldown,
/// values, sounds) is loaded from: a buff wrapper's `buffSkillName`, else the
/// skill's own. Game.dll: the `Load` of `Skill_BuffRadius`
/// (`Skill_BuffRadiusToggled` inherits it), `Skill_BuffOther`
/// (`Skill_ChargedBuffOther` inherits it), `Skill_AttackBuff`
/// (`Skill_AttackBuffRadius::Load` calls it),
/// `Skill_AttackProjectileDebuf`, `SkillSecondary_BuffSelfDuration`,
/// `SkillSecondary_OnHitBuffRadius`, `SkillSecondary_BuffRadius`
/// and `SkillSecondary_PetModifier` read `buffSkillName`, load that table and
/// run `Skill::LoadResources` on it instead of their own, so
/// `GetCooldownTime`, `skillActiveDuration` etc. of the skill object (the
/// wrapper, however it was cast: hot slot, proc, item) are the buff record's.
/// The wrappers' own records carry only `instantCast` / `pointBlank` (stock
/// data). A skill record that is no wrapper is its own profile.
pub fn profile_name(rec: &Record) -> Option<&str> {
    const WRAPPERS: &[&str] = &[
        "Skill_BuffRadius",
        "Skill_BuffRadiusToggled",
        "Skill_BuffOther",
        "Skill_ChargedBuffOther",
        "Skill_AttackBuff",
        "Skill_AttackBuffRadius",
        "Skill_AttackProjectileDebuf",
        "SkillSecondary_BuffSelfDuration",
        "SkillSecondary_OnHitBuffRadius",
        "SkillSecondary_BuffRadius",
        "SkillSecondary_PetModifier",
    ];
    WRAPPERS
        .contains(&rec.class)
        .then(|| rec.str("buffSkillName"))
        .flatten()
}

/// The record [`profile_name`] names for skill `skill` (its own when it is no
/// wrapper or the buff record is missing). A `SkillSecondary_PetModifier`'s
/// profile is its pet skill's (`SkillSecondary_PetModifier::Load`:
/// `petSkillName`, then that table's `buffSkillName` when set,
/// loaded as the modifier's own).
pub fn profile_record_ref<'a>(db: &'a Database, skill: &str) -> Option<&'a Record> {
    let r = db.get(skill)?;
    if r.class == "SkillSecondary_PetModifier"
        && let Some(pet) = r.str("petSkillName").and_then(|p| db.get(p))
    {
        return Some(
            pet.str("buffSkillName")
                .and_then(|b| db.get(b))
                .unwrap_or(pet),
        );
    }
    Some(profile_name(r).and_then(|b| db.get(b)).unwrap_or(r))
}

/// `SkillProfile::GetSkillDependancies` of `skill`'s profile record: the
/// `skillDependancy` names and `skillDependancyAll` (all must be learned, else
/// any one). What [`SkillBook::dependency_unmet`] tests.
pub(crate) fn skill_dependencies<'a>(
    db: &'a Database,
    skill: &str,
) -> (impl Iterator<Item = &'static str> + use<'a>, bool) {
    let rec = profile_record_ref(db, skill);
    (
        rec.into_iter().flat_map(|r| r.strs_iter("skillDependancy")),
        rec.is_some_and(|r| r.bool("skillDependancyAll")),
    )
}

/// A skill attribute summed over the skill's record and its modifiers
/// (`Skill::GetSkillModifierData`): `key` at the skill's level plus each modifier's
/// at its own. No % part (`GetTotalSkillAttribute` covers only the 5
/// skill-wide stats).
pub fn summed_attribute(rec: &Record, li: usize, mods: &[(&Record, usize)], key: &str) -> f32 {
    let lf = |r: &Record, l: usize| crate::stats::level_value(r, key, l).unwrap_or(0.0);
    lf(rec, li) + mods.iter().map(|(r, l)| lf(r, *l)).sum::<f32>()
}

/// `Skill::GetPetLimit`: the modifier-summed
/// `petLimit` (0 = unlimited); `petBurstSpawn` sums the same way
/// (`SkillProfile_Modifiers.petBurstSpawn`).
pub fn pet_limit(rec: &Record, li: usize, mods: &[(&Record, usize)]) -> f32 {
    summed_attribute(rec, li, mods, "petLimit")
}

/// Seconds a summon of `skill` at `level_index` lives, None = forever
/// (`Skill::GetSpawnObjectTimeToLive`): the skill's `spawnObjectsTimeToLive` at its level plus that of each
/// of its modifiers at theirs (`mods`: record, level index, learned; the
/// learned list `Skill.modifiers` and the gear's `Skill.itemModifiers`, both summed by
/// `GetSkillModifierData`), in whole ms; then each learned
/// `Skill_SpawnPetTransmuter`'s `modSpawnObjectsTimeToLive` at the skill's
/// level, when not 0, replaces it (the last one wins). Only a time > 0 is
/// set (`Skill_SpawnPet::SpawnPet`: `if (ttl > 0) SetLifetime`).
pub fn spawn_time_to_live(
    db: &Database,
    skill: &Record,
    level_index: usize,
    mods: &[(Sym, usize, bool)],
) -> Option<f32> {
    let level_f =
        |r: &Record, k: &str, li: usize| crate::stats::level_value(r, k, li).unwrap_or(0.0);
    let mut secs = level_f(skill, "spawnObjectsTimeToLive", level_index);
    let mut replaced = None;
    for (m, li, learned) in mods {
        let Some(r) = db.get_sym(*m) else {
            continue;
        };
        secs += level_f(r, "spawnObjectsTimeToLive", *li);
        if *learned && r.class == "Skill_SpawnPetTransmuter" {
            let t = (level_f(r, "modSpawnObjectsTimeToLive", level_index) * 1000.0) as i32;
            if t != 0 {
                replaced = Some(t);
            }
        }
    }
    let ms = replaced.unwrap_or((secs * 1000.0) as i32);
    (ms > 0).then_some(ms as f32 / 1000.0)
}

/// Whether a summon class asks `Skill::GetWeightedSpawnObject` and
/// `Skill::AddModifierPetChanges` for its pet (their only callers:
/// `Skill_SpawnPet::SpawnPet` (with the classes using it),
/// `Skill_TargetedSpawnPet::SpawnPet` and
/// `SkillSecondary_TargetedSpawnPet::SpawnPet`). The others take
/// `spawnObjects` alone: `Skill_MonsterGenerator::SkillSpawnObject`
/// (its stock `spawnObjectWeights` are dead data), the
/// projectile / chaos / lightning spawners' `SpawnPet`.
pub(crate) fn spawn_picks_weighted(class: &str) -> bool {
    !matches!(
        class,
        "Skill_MonsterGenerator"
            | "Skill_AttackProjectileSpawnPet"
            | "Skill_AttackSpellChaosSpawnPet"
            | "Skill_AttackRadiusLightningSpawnPet"
    )
}

/// The record one summon of `skill` at `level_index` spawns:
/// - With [`spawn_picks_weighted`], `Skill::GetWeightedSpawnObject`:
///   the lists `spawnObjects{,2,3,4}` whose
///   `spawnObjectWeights{,2,3,4}` at the level (integers, the last entry past
///   the end, missing 0) is not 0 and whose name at the level is not empty
///   take part with their weights summed in that order; `roll(total)` (the
///   engine's two Park–Miller steps from a fresh seed, `% total`) picks the
///   first whose running sum exceeds it. None take part: `spawnObjects` at
///   the level.
/// - Then `Skill::AddModifierPetChanges`: the `petChanges` of
///   every enabled `SkillSecondary_PetModifier` among the skill's learned
///   secondaries (`Skill.secondarySkills`, `secondaries`, in their order;
///   `SkillSecondary_PetModifier::CollectModifierPetChanges`) joined into one list, and only
///   when that gives none the gear-granted ones' (`Skill.itemSecondarySkills`, `item_secondaries`:
///   a legendary's `modifierSkillName`); not empty, it replaces the pick by
///   its entry at the level (the last past the end): the legendary pet
///   variants (Mortar Trap b, Thermite Mine c, ...).
///
/// Every list name is `Skill::GetSpawnObject{,2,3,4}`: the skill's entry,
/// then each enabled modifier's `modSpawnObjects{,2,3,4}` at the skill's level
/// (`Skill_Modifier::GetModifierSpawnObject1`…`4`), learned ones before gear
/// ones, the last non-empty one winning. `mods` is `SkillLinks::mods_of`.
pub fn spawn_object(
    db: &Database,
    skill: &Record,
    level_index: usize,
    mods: &[(Sym, usize)],
    secondaries: &[Sym],
    item_secondaries: &[Sym],
    roll: impl FnOnce(u32) -> u32,
) -> Option<&'static str> {
    const MOD_KEYS: [[&str; 2]; 4] = [
        ["spawnObjects", "modSpawnObjects"],
        ["spawnObjects2", "modSpawnObjects2"],
        ["spawnObjects3", "modSpawnObjects3"],
        ["spawnObjects4", "modSpawnObjects4"],
    ];
    let at = |k: &str| {
        let mut name = crate::stats::level_str(skill, k, level_index);
        if let Some([_, mk]) = MOD_KEYS.iter().find(|p| p[0] == k) {
            for (m, _) in mods {
                let Some(r) = db.get_sym(*m) else {
                    continue;
                };
                if let Some(s) = crate::stats::level_str(r, mk, level_index) {
                    name = Some(s);
                }
            }
        }
        name
    };
    let mut pick = None;
    if spawn_picks_weighted(skill.class) {
        let mut total = 0u32;
        let mut entries = Vec::new();
        const KEYS: [[&str; 2]; 4] = [
            ["spawnObjectWeights", "spawnObjects"],
            ["spawnObjectWeights2", "spawnObjects2"],
            ["spawnObjectWeights3", "spawnObjects3"],
            ["spawnObjectWeights4", "spawnObjects4"],
        ];
        for [weights, objects] in KEYS {
            let w = crate::stats::level_value(skill, weights, level_index).unwrap_or(0.0) as i32;
            if w == 0 {
                continue;
            }
            if let Some(name) = at(objects) {
                total = total.wrapping_add(w as u32);
                entries.push((total, name));
            }
        }
        if !entries.is_empty() && total > 0 {
            let r = roll(total);
            pick = entries.into_iter().find(|(cum, _)| r < *cum).map(|e| e.1);
        }
    }
    let mut pick = pick.or_else(|| at("spawnObjects"));
    if spawn_picks_weighted(skill.class) {
        let changes_of = |list: &[Sym]| -> Vec<&'static str> {
            list.iter()
                .filter_map(|m| db.get_sym(*m))
                .filter(|r| r.class == "SkillSecondary_PetModifier")
                .flat_map(|r| r.strs_iter("petChanges"))
                .collect()
        };
        let mut changes = changes_of(secondaries);
        if changes.is_empty() {
            changes = changes_of(item_secondaries);
        }
        if let Some(&c) = changes.get(level_index.min(changes.len().saturating_sub(1))) {
            pick = Some(c);
        }
    }
    pick
}

/// Skill slots a creature record loads: `Monster::Load` calls `SkillManager::LoadSkills` for `skillName1..34`.
const CREATURE_SKILL_SLOTS: usize = 34;

/// A creature record's loaded skills as (slot, name), slots from 1: `SkillManager::LoadSkills` stops at the first
/// empty `skillNameN`, so later slots (stock traps' `traps_innate1`, the rune modifiers) never load.
pub fn loaded_skills(rec: &Record) -> impl Iterator<Item = (usize, &str)> {
    SKILL_NAME_KEYS[..CREATURE_SKILL_SLOTS]
        .iter()
        .enumerate()
        .map_while(|(i, k)| rec.str(k).filter(|n| !n.is_empty()).map(|n| (i + 1, n)))
}

/// The slot of skill `name` among the record's [`loaded_skills`]; 0: not loaded (no level).
pub fn loaded_skill_slot(rec: &Record, name: &str) -> usize {
    loaded_skills(rec)
        .find(|(_, n)| n.eq_ignore_ascii_case(name))
        .map_or(0, |(i, _)| i)
}

/// A pet's skills with their levels: the [`loaded_skills`] of its record at `skillLevel{n}` (a number or an
/// equation of `charLevel`), `mods` (skill, level) naming the owner's pet modifiers' pet skills overriding it.
pub(crate) fn pet_skill_levels(pet: &Record, level: i32, mods: &[(Sym, u32)]) -> Vec<(Sym, u32)> {
    let lvl = level as f32;
    loaded_skills(pet)
        .map(|(i, n)| {
            let name = Sym::new(n);
            (name, pet_skill_level(pet, i, name, lvl, mods))
        })
        .collect()
}

pub fn pet_skill_level(
    pet: &Record,
    slot: usize,
    name: Sym,
    level: f32,
    mods: &[(Sym, u32)],
) -> u32 {
    if let Some((_, l)) = mods.iter().find(|(s, _)| *s == name) {
        return *l;
    }
    skill_level_eq(pet, slot, level).max(0.0) as u32
}

/// One slot's `skillLevel{slot}` at `char_level`: a number or an equation in
/// `charLevel` (`SkillManager::LoadSkills`); 0 when absent or unparsable.
/// The caller truncates.
pub(crate) fn skill_level_eq(rec: &Record, slot: usize, char_level: f32) -> f32 {
    let read = |key: &str| match rec.get(key).and_then(|v| v.first()) {
        Some(gd_formats::arz::RawValue::Str(s)) => gd_rules::expr::Expr::parse(s)
            .map_or(0.0, |e| {
                e.eval(&|n| n.eq_ignore_ascii_case("charLevel").then_some(char_level))
            }),
        Some(v) => v.as_f32().unwrap_or(0.0),
        None => 0.0,
    };
    let Some(i) = slot.checked_sub(1) else {
        return 0.0;
    };
    if i >= SKILL_LEVEL_KEYS.len() {
        return read(&text!("skillLevel", slot));
    }
    match LEVELS.get(rec, || skill_levels(rec)) {
        Some(cache) => match &cache[i] {
            SkillLevel::Num(v) => *v,
            SkillLevel::Eq(e) => e.as_ref().map_or(0.0, |e| {
                e.eval(&|n| n.eq_ignore_ascii_case("charLevel").then_some(char_level))
            }),
            SkillLevel::Absent => 0.0,
        },
        None => read(&SKILL_LEVEL_KEYS[i]),
    }
}

/// A record's `skillLevelN` ([`LEVELS`]): a number, an equation in
/// `charLevel`, or absent.
static LEVELS: gd_formats::arz::Side<Box<[SkillLevel; 64]>> = gd_formats::arz::Side::new();

enum SkillLevel {
    Absent,
    Num(f32),
    /// `None`: a parse error (reads 0).
    Eq(Option<gd_rules::expr::Expr>),
}

static SKILL_LEVEL_KEYS: LazyLock<[String; 64]> =
    LazyLock::new(|| core::array::from_fn(|i| format!("skillLevel", i + 1)));

fn skill_levels(rec: &Record) -> Box<[SkillLevel; 64]> {
    Box::new(core::array::from_fn(|i| {
        match rec.get(&SKILL_LEVEL_KEYS[i]).and_then(|v| v.first()) {
            Some(gd_formats::arz::RawValue::Str(s)) => {
                SkillLevel::Eq(gd_rules::expr::Expr::parse(s).ok())
            }
            Some(v) => SkillLevel::Num(v.as_f32().unwrap_or(0.0)),
            None => SkillLevel::Absent,
        }
    }))
}

/// Whether a pet bonus record reaches a pet of `pet_types` (`petTypeNames` of both).
pub fn pet_bonus_applies(bonus: &Record, pet_types: &[&str]) -> bool {
    let mut want = bonus.strs_iter("petTypeNames").peekable();
    want.peek().is_none()
        || pet_types.is_empty()
        || want.any(|w| pet_types.iter().any(|p| p.eq_ignore_ascii_case(w)))
}

/// The `Skill_Modifier` family by class name: `Skill_Modifier`, `Skill_*Modifier` and
/// `Skill_*Transmuter` (RTTI: `Skill_Transmuter`, `Skill_SpawnPetTransmuter`,
/// `Skill_ProjectileModifier`, `Skill_ProjectileTransmuter`); the potion modifiers
/// ([`is_potion_class`]) are among them. No secondaries.
pub(crate) fn is_skill_modifier_class(class: &str) -> bool {
    class == "Skill_Modifier"
        || (class.starts_with("Skill_")
            && (class.ends_with("Transmuter") || class.ends_with("Modifier")))
}

/// A skill that attaches to a base skill when a tree loads: the [`is_skill_modifier_class`]
/// family and the secondaries ([`is_secondary_class`]).
pub fn is_modifier_class(class: &str) -> bool {
    is_skill_modifier_class(class) || is_secondary_class(class)
}

/// `SkillManager::IsGlobalSkillTypeAndAllowed`'s class list: only these skill classes (the weapon pool, item and
/// potion skills are not among them) can pass a shapeshift form's `allowedSkillTypes` gate, whether it lists
/// types or not. Sorted for `binary_search`.
const GLOBAL_CLASSES: [&str; 107] = [
    "SkillBuff_BuffImmobilize",
    "SkillBuff_Contageous",
    "SkillBuff_Debuf",
    "SkillBuff_DebufFreeze",
    "SkillBuff_DebufRadius",
    "SkillBuff_DebufTrap",
    "SkillBuff_DispelMagic",
    "SkillBuff_Passive",
    "SkillBuff_PassiveCharged",
    "SkillBuff_PassiveEndless",
    "SkillBuff_PassiveShield",
    "SkillSecondary_AttackProjectileAreaEffect",
    "SkillSecondary_AttackProjectileOrbiting",
    "SkillSecondary_AttackRadius",
    "SkillSecondary_Bonus",
    "SkillSecondary_BuffAttackRadiusDuration",
    "SkillSecondary_BuffRadius",
    "SkillSecondary_BuffSelfDuration",
    "SkillSecondary_ChainBonus",
    "SkillSecondary_ChainLightning",
    "SkillSecondary_ForkLightning",
    "SkillSecondary_OnHitBuffRadius",
    "SkillSecondary_OnKillAttackRadius",
    "SkillSecondary_PetModifier",
    "SkillSecondary_PetSpawn",
    "SkillSecondary_Tether",
    "Skill_AttackBuff",
    "Skill_AttackBuffRadius",
    "Skill_AttackChain",
    "Skill_AttackPathCharge",
    "Skill_AttackPattern",
    "Skill_AttackProjectile",
    "Skill_AttackProjectileAreaEffect",
    "Skill_AttackProjectileBurst",
    "Skill_AttackProjectileChain",
    "Skill_AttackProjectileDebuf",
    "Skill_AttackProjectileDrop",
    "Skill_AttackProjectileFan",
    "Skill_AttackProjectileMultiHit",
    "Skill_AttackProjectileOrbiting",
    "Skill_AttackProjectileRing",
    "Skill_AttackProjectileSpawnPet",
    "Skill_AttackRadius",
    "Skill_AttackRadiusDisengage",
    "Skill_AttackRadiusGrow",
    "Skill_AttackRadiusLeap",
    "Skill_AttackRadiusLightning",
    "Skill_AttackRadiusLightning2",
    "Skill_AttackRadiusLightningSpawnPet",
    "Skill_AttackRadiusSpin",
    "Skill_AttackRadiusTeleport",
    "Skill_AttackSpell",
    "Skill_AttackSpellBeam",
    "Skill_AttackSpellChaos",
    "Skill_AttackSpellChaosSpawnPet",
    "Skill_AttackSpellCone",
    "Skill_AttackSpellDrain",
    "Skill_AttackSpellReflectLink",
    "Skill_AttackSpellTeleport",
    "Skill_AttackSpellTeleportSelf",
    "Skill_AttackWave",
    "Skill_AttackWeapon",
    "Skill_AttackWeaponBlink",
    "Skill_AttackWeaponCharge",
    "Skill_BuffAttackRadiusDuration",
    "Skill_BuffAttackRadiusLightning",
    "Skill_BuffAttackRadiusToggled",
    "Skill_BuffOther",
    "Skill_BuffRadius",
    "Skill_BuffRadiusToggled",
    "Skill_BuffSelfColossus",
    "Skill_BuffSelfDuration",
    "Skill_BuffSelfInvulnerable",
    "Skill_BuffSelfShield",
    "Skill_BuffSelfSick",
    "Skill_BuffSelfToggled",
    "Skill_ChargePotion",
    "Skill_DefensiveGround",
    "Skill_DefensiveLine",
    "Skill_DefensiveWall",
    "Skill_DispelMagic",
    "Skill_Evade",
    "Skill_Kick",
    "Skill_Mastery",
    "Skill_Modifier",
    "Skill_MonsterGenerator",
    "Skill_Move",
    "Skill_OnHitAttackRadius",
    "Skill_OnHitBuffSelf",
    "Skill_Passive",
    "Skill_PassiveDualWieldWeapon",
    "Skill_PassiveOnCritBuffSelf",
    "Skill_PassiveOnHitBuffSelf",
    "Skill_PassiveOnHitBuffShield",
    "Skill_PassiveOnLifeBuffSelf",
    "Skill_PassiveShield",
    "Skill_PetAttack",
    "Skill_ProjectileModifier",
    "Skill_ProjectileTransmuter",
    "Skill_RefreshCooldown",
    "Skill_RefreshCooldownModifier",
    "Skill_Shapeshift",
    "Skill_SpawnMiniPet",
    "Skill_SpawnPet",
    "Skill_SpawnPetTransmuter",
    "Skill_TargetedSpawnPet",
    "Skill_Transmuter",
];

/// `IsGlobalSkillTypeAndAllowed`: the class is a global one and the form's `allowed` list is empty or names it
/// (case-insensitive).
pub fn global_skill_allowed(class: &str, allowed: &[String]) -> bool {
    GLOBAL_CLASSES.binary_search(&class).is_ok()
        && (allowed.is_empty() || allowed.iter().any(|a| a.eq_ignore_ascii_case(class)))
}

/// `SkillSecondary` and its subclasses (`SkillSecondary_*`): a base skill's
/// separate effects (`Skill.secondarySkills`), not damage
/// modifiers.
pub fn is_secondary_class(class: &str) -> bool {
    class.starts_with("SkillSecondary")
}

/// The potion classes (`Skill_PotionContainer`, `Skill_PotionModifier`): the player's potion
/// trees, not the class trees.
pub(crate) fn is_potion_class(class: &str) -> bool {
    class.starts_with("Skill_Potion")
}

/// A skill the skill tooltip shows as a modifier of its parent (the `...Mod` tags, no learned
/// modifiers of its own): the [`is_skill_modifier_class`] family but the potion modifiers, and
/// `SkillSecondary_PetModifier`.
pub(crate) fn is_tooltip_modifier_class(class: &str) -> bool {
    (is_skill_modifier_class(class) && !is_potion_class(class))
        || class == "SkillSecondary_PetModifier"
}

/// Base skills of every tree entry, in tree order
/// (`SkillManager::CreateAndLoadSkill`). Also the rule
/// for a monster's `skillName1..N` (`SkillManager::LoadSkills`
/// calls `CreateAndLoadSkill` in that order: a `SkillSecondary`
/// joins the last ordinary skill's `Skill.secondarySkills`).
pub fn tree_bases(db: &Database, skills: &[Sym]) -> Vec<Option<Sym>> {
    let mut last: Option<Sym> = None;
    skills
        .iter()
        .map(|&sk| {
            let rec = db.get_sym(sk);
            let class = rec.as_ref().map(|r| r.class).unwrap_or("");
            if class == "Skill_Mastery" {
                last = None;
                None
            } else if is_modifier_class(class) {
                let sub = (!is_secondary_class(class))
                    .then(|| {
                        rec.as_ref()
                            .and_then(|r| r.str("subSkillName").map(Sym::new))
                    })
                    .flatten();
                sub.or(last)
            } else {
                last = Some(sk);
                None
            }
        })
        .collect()
}

/// Mastery level each `skillTier` needs.
pub(crate) fn tier_levels(db: &Database) -> Vec<u32> {
    db.get("records/game/gameengine.dbr")
        .map(|r| {
            r.f32s("skillMasteryTierLevel")
                .into_iter()
                .map(|f| f as u32)
                .collect()
        })
        .filter(|v: &Vec<u32>| !v.is_empty())
        .unwrap_or_else(|| vec![1, 5, 10, 15, 20, 25, 32, 40, 50])
}

pub fn masteries_allowed(player_level: i32) -> usize {
    if player_level >= 10 {
        2
    } else if player_level >= 2 {
        1
    } else {
        0
    }
}

/// A skill class's hot slot flags `(IsPrimary, IsSecondary, IsAutoToggle)`:
/// `Skill::IsPrimary` / `IsSecondary` (`Skill.isPrimary` / `Skill.isSecondary`) are set by each
/// class's constructor (a subclass overrides its base), `IsAutoToggle`
/// (`Skill::IsAutoToggle`; `SkillActivatedBuffSelf.autoToggle`, the flag
/// `AutoActivateNow` needs) is on for every `SkillActivatedBuffSelf`
/// unless the class clears it. Game.dll constructors; classes not listed
/// (passives, modifiers, transmuters, buffs, secondary skills, masteries,
/// the `Skill_WPAttack…` pool attacks, `Skill_Kick`) are neither.
pub fn hot_slot_flags(rec: &Record) -> (bool, bool, bool) {
    let i = skill_class(rec);
    (i.primary, i.secondary, i.auto_toggle)
}

/// What a skill targets (`SkillTargetType`, `SkillActivated.targetType` read by
/// `Skill::GetTargetType`), set by each class's constructor, a
/// subclass keeping its base's. Game.dll constructors.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TargetType {
    /// 0: `Skill_MonsterGenerator`, and classes that set none (passive
    /// modifiers, `Skill_Kick`, ...).
    None,
    /// 1: `SkillActivatedBuffSelf` and its subclasses (self / radius buffs,
    /// toggles, potions, `Skill_RefreshCooldown`, `Skill_Shapeshift`).
    Caster,
    /// 2: weapon and spell attacks (`SkillActivatedWeapon`,
    /// `SkillActivatedSpell`, the weapon pool), summons, passives.
    Enemy,
    /// 3: `Skill_BuffOther`, `Skill_ChargedBuffOther`, `Skill_GiveBonus`.
    Ally,
    /// 4: leaps, path charges, teleports, `Skill_DispelMagic`, `Skill_Evade`,
    /// `Skill_PetAttack`.
    Location,
}

pub fn target_type(rec: &Record) -> TargetType {
    skill_class(rec).target
}

/// Whether disruption puts the skill on cooldown (`Skill.disruptable`, read by `Skill::ApplyDisruptionCooldownTime`).
/// The constructors set it: `Skill::Skill` 0, `SkillActivated` (every active skill, the
/// default attacks too), `SkillBuff_Passive`, `SkillSecondary` and the odd specials (`Skill_BuffOther`,
/// `Skill_GiveBonus`, `Skill_Kick`, `Skill_Move`, `Skill_PetAttack`, ...) 1; these stock classes end at 0 (their own
/// constructor's 0, or a base without the flag: `Skill_Passive`, modifiers, transmuters, buffs and debuffs a skill
/// applies), resolved over the RTTI parents. A record's `ignoreDisruption` clears it (`Skill::LoadResources`).
/// The default attacks never meet it: `SkillManager::LoadDefaultSkills` keeps them out of the four lists
/// `ApplyCooldownDamage` walks.
pub fn disruptable(rec: &Record) -> bool {
    skill_class(rec).disruptable
}

/// How a skill gets to its target (`Skill_MoveType`, `Skill::GetMoveType` = `Skill.moveType`), set by the
/// constructors of these final classes, 1 for every other (Game.dll constructors, names from
/// `Skill::GetMoveTypeStateString`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MoveType {
    /// 1 `MoveToUseSkill`.
    MoveTo,
    /// 2 `ChargeToUseSkill`: `Skill_AttackPathCharge`.
    Charge,
    /// 3 `JumpToUseSkill`: `Skill_AttackRadiusLeap`.
    Leap,
    /// 4 `UseSkill`: `Skill_AttackRadiusTeleport`.
    Teleport,
    /// 5 `JumpToUseSkill`: `Skill_AttackRadiusDisengage`.
    Disengage,
    /// 6 `MoveAndUseSkill`: `Skill_AttackRadiusSpin`.
    MoveAndUse,
    /// 7 `EvadeTo`: `Skill_Evade`.
    Evade,
}

pub fn move_type(rec: &Record) -> MoveType {
    skill_class(rec).move_type
}

fn class_move_type(class: &str) -> MoveType {
    let is = |c: &str| class.eq_ignore_ascii_case(c);
    if is("Skill_AttackPathCharge") {
        MoveType::Charge
    } else if is("Skill_AttackRadiusLeap") {
        MoveType::Leap
    } else if is("Skill_AttackRadiusTeleport") {
        MoveType::Teleport
    } else if is("Skill_AttackRadiusDisengage") {
        MoveType::Disengage
    } else if is("Skill_AttackRadiusSpin") {
        MoveType::MoveAndUse
    } else if is("Skill_Evade") {
        MoveType::Evade
    } else {
        MoveType::MoveTo
    }
}

impl MoveType {
    /// `Skill::MoveToPointSkill`: move types 2 to 5 and 7.
    pub fn to_point(self) -> bool {
        !matches!(self, MoveType::MoveTo | MoveType::MoveAndUse)
    }
}

/// The distance profile of `Skill::GetGamepadRange` (and overrides): the skill's
/// own (`GetRange`, None) except `Skill_AttackRadiusSpin` / `Skill_TargetedSpawnPet` (`GameEngine.shortRangeProfile`,
/// the Short profile's range) and `Skill_AttackPathCharge` (`GameEngine.longRangeProfile`, Long).
pub fn gamepad_range_profile(class: &str) -> Option<&'static str> {
    let is = |c: &str| class.eq_ignore_ascii_case(c);
    if is("Skill_AttackRadiusSpin") || is("Skill_TargetedSpawnPet") {
        Some("Short")
    } else if is("Skill_AttackPathCharge") {
        Some("Long")
    } else {
        None
    }
}

/// A skill's `targetingMode` (`SkillProfile.targetingMode`, `SkillProfile::GetTargetingMode`),
/// read from its profile record (a wrapper's `buffSkillName`
/// record, [`profile_record_ref`]).
///
/// Game.dll `SkillProfile::LoadProfile` (`SkillProfile::LoadTargetingMode`) and
/// `ResolveEnum_TargetingMode`: the exact strings `Default` 0, `Point` 1,
/// `Object` 2, `Target` 3; anything else (a missing key, the templates'
/// list `Default;Point;Object;Target`)
/// is `Default`. Readers (every one checks 1 or 3 only, so `Object` acts as
/// `Default`; no Grim Dawn.exe reader):
/// - the player's request ([`request_aim`]) and its out-of-range check
///   ([`refused_out_of_range`]);
/// - `Skill_BuffAttackRadiusDrop` / `SkillSecondary_…` `ActivateNow` /
///   `Update` (`Skill_BuffAttackRadiusDrop::StartDrop` / `Skill_BuffAttackRadiusDrop::Update`): `Point` drops around
///   the cast point (put on the floor, kept in range and on the path mesh), any
///   other mode around the caster's current coordinates, every interval;
/// - `Skill_AttackSpellTeleportSelf::ActivateNow`: `Target`
///   with a target lands short of it (`CharacterMovementManager::
///   GetPointAwayFromGoal`: caster + target radius before it,
///   along the path), else on the point;
/// - `Skill_TargetedSpawnPet::ActivateNow`, its secondary's
///   (`SkillSecondary_TargetedSpawnPet::ActivateNow`) and `Skill_AttackProjectileSpawnPet::TargetInformation`:
///   any mode but `Point` with a target blocks the target's
///   footprint before picking spawn spots;
/// - `Skill_AttackProjectileBurst::ActivateNow` and
///   `Skill_WPAttack_ProjectileBurst::ExecuteRangedAttack`:
///   `Target` aims at the target's `Target` attach point, else its feet.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TargetingMode {
    Default,
    Point,
    Object,
    Target,
}

pub fn targeting_mode(profile: &Record) -> TargetingMode {
    match profile.str("targetingMode").unwrap_or("") {
        "Point" => TargetingMode::Point,
        "Object" => TargetingMode::Object,
        "Target" => TargetingMode::Target,
        _ => TargetingMode::Default,
    }
}

/// How the player's request aims a skill (the foe under the cursor or the
/// ground point).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RequestAim {
    /// The class has its own `GetValidTarget`: the target as aimed by the
    /// [`TargetType`].
    AsAimed,
    /// The target is dropped: the cast goes to the point.
    Point,
    /// A valid foe (a breakable or a hostile character) must be the target,
    /// else the request is refused.
    Foe,
}

/// Game.dll `SkillActivatedSpell::GetValidTarget`
/// (the `GetValidTarget` of the classes below; only the player's
/// `ControllerPlayerState::DefaultRequestSkillAction` and
/// `DefaultRequestInstantSkillAction` call it, a false return refuses the
/// request): `targetingMode` `Point`, `skillProjectileTargetGroundOnly` or
/// activation mode 1 (`Skill.activationMode`, of these classes only
/// `Skill_DefensiveWall`'s) clear the target and pass; otherwise
/// `Skill::GetValidRangedTarget` with radius 0 passes only for
/// a target `Skill::ValidateEnemy` accepts (a `Destructible`,
/// or a foe by faction). So a `Default` / `Target` spell needs a foe under
/// the cursor; a `Point` one goes to the ground point even over a foe. Monsters and pets
/// never ask.
pub fn request_aim(rec: &Record, profile: &Record) -> RequestAim {
    let i = skill_class(rec);
    if !i.spell {
        return RequestAim::AsAimed;
    }
    if targeting_mode(profile) == TargetingMode::Point
        || profile.bool("skillProjectileTargetGroundOnly")
        || i.defensive_wall
    {
        RequestAim::Point
    } else {
        RequestAim::Foe
    }
}

/// Whether a ranged skill requested beyond its range is refused rather than
/// cast at its range along the line.
///
/// Game.dll `ControllerPlayerStateUseSkill::OnBegin`:
/// with a range profile (`Skill::GetRangeProfile`, `Skill.rangeProfile`) and the
/// target beyond the skill's distance, `targetingMode` `Target` sets the
/// `Idle` state (nothing is cast or paid); any other mode drops the target
/// and moves the point to the range along the line.
pub fn refused_out_of_range(profile: &Record) -> bool {
    targeting_mode(profile) == TargetingMode::Target
}

/// Whether a hot slot's skill is used at once when its button is clicked
/// (`true`) or arms the slot for a target click (`false`).
///
/// Game.dll `HotSlotOptionSkill::Activate`: the
/// skill's activation mode (`Skill.activationMode`) 1 or 2 requests the skill at the
/// player's coordinates whatever the press; any other mode, from the
/// button, asks for a target (`PlayerHotSlotCtrl::ActivateHotSlot` keeps the
/// slot armed). The mode, set by the constructors (a subclass keeping its
/// base's): 1 for `SkillActivatedBuffSelf` and its subclasses but
/// `Skill_Teleport` (0), `Skill_AttackRadius`, `Skill_AttackProjectileRing`,
/// `Skill_DefensiveWall` and the `Skill_SpawnPet` family; 3 for
/// `Skill_PetAttack`; 0 else. The loaders change it: `instantCast` → 2 in
/// `Skill_AttackRadius::Load`, `SkillActivatedBuffSelf::LoadResources`
/// (`Skill_BuffRadius::Load` too) and `Skill_SpawnPet::LoadResources`;
/// `Skill_AttackBuffRadius::Load`: `pointBlank` → 1, `instantCast` → 2;
/// `Skill_DefensiveLine::Load` → 0.
pub fn used_at_once(rec: &Record, instant_cast: bool, point_blank: bool) -> bool {
    let i = skill_class(rec);
    if i.defensive_line {
        return false;
    }
    if i.attack_buff_radius {
        return point_blank || instant_cast;
    }
    i.at_once || (instant_cast && i.instant_loader)
}

/// Whether a held hot slot key repeats the skill (`Skill::IsRepeatable`
/// = `Skill.repeatable`, read by `HotSlotOptionSkill::IsRepeatable`
/// for the skill, potion and evade options; the scroll option's
/// is false).
///
/// Game.dll: `Skill::Skill` sets it to 1, no loader writes it, and
/// these constructors set it to 0 (their subclasses keep it): the
/// `Skill_BuffSelfToggled` / `Skill_BuffRadius` / `Skill_BuffAttackRadiusToggled`
/// families, `Skill_AttackBuff` (`Skill_AttackBuffRadius`), `Skill_DefensiveWall`
/// (`…Ground`, `…Line`), `Skill_SpawnPet` (and its pet / mirage subclasses),
/// `Skill_ChargePotion`, `Skill_GiveBonus`, `Skill_BuffOther`
/// (`Skill_ChargedBuffOther`), `Skill_DispelMagic`, `Skill_RefreshCooldown`,
/// `Skill_OnHitBuffSelf`, `Skill_OnHitAttackRadius`, the passive on-hit / on-life
/// buffs, `Skill_OnDeathSpawnActor` and the buff / radius secondaries.
pub fn repeatable(rec: &Record) -> bool {
    skill_class(rec).repeatable
}

/// The skill classes whose `Skill::ChainsAtEnd` answers 1 (Game.dll: the weapon-attack family, the weapon
/// pools and the `Skill_AttackProjectile` family; every other class's slot is `return 0`). The action matrix reads
/// it (`AttackAction::QueryActionPermission`): a skill of this kind requested during another one's
/// cast waits for its "End" even past `AllowInterrupt`, and is dropped while another skill request is queued.
pub fn chains_at_end(rec: &Record) -> bool {
    skill_class(rec).chains_at_end
}

/// What the rules read of a skill record's class, set by its constructor (a subclass keeping its base's),
/// baked once per record ([`skill_class`]).
#[derive(Clone, Copy, PartialEq)]
pub struct SkillClassInfo {
    pub primary: bool,
    pub secondary: bool,
    pub auto_toggle: bool,
    /// `SkillActivatedBuffSelf` or a subclass (Game.dll RTTI): the skills whose running cost
    /// `actor::active_cost` counts and whose tooltip says "auto-toggled" (`Skill::IsAutoToggle`).
    pub buff_self: bool,
    pub target: TargetType,
    /// [`disruptable`]: the class's flag and no `ignoreDisruption` on the record.
    pub disruptable: bool,
    pub repeatable: bool,
    pub chains_at_end: bool,
    /// [`request_aim`]: the class has `SkillActivatedSpell::GetValidTarget`.
    pub spell: bool,
    /// [`used_at_once`]: the constructor sets activation mode 1.
    pub at_once: bool,
    /// [`used_at_once`]: the loader turns `instantCast` into activation mode 2.
    pub instant_loader: bool,
    /// `Skill_DefensiveWall` ([`request_aim`]).
    pub defensive_wall: bool,
    /// `Skill_DefensiveLine` ([`used_at_once`]).
    pub defensive_line: bool,
    /// `Skill_AttackBuffRadius` ([`used_at_once`]).
    pub attack_buff_radius: bool,
    pub move_type: MoveType,
    /// `crate::anim::class_animation`: type and whether it runs at the attack speed; `None` for passive classes.
    pub anim: Option<(AnimType, bool)>,
    /// `crate::anim::class_attack_turns`.
    pub attack_turns: bool,
    /// `crate::combo::class_takes_multiplier`.
    pub takes_multiplier: bool,
}

/// One class's table entry; `None` / `false` where the class is in no list.
#[derive(Clone, Copy, Default)]
struct ClassEntry {
    hot: Option<(bool, bool, bool)>,
    buff_self: bool,
    target: Option<TargetType>,
    never_disrupt: bool,
    once: bool,
    chains: bool,
    spell: bool,
    at_once: bool,
    instant_loader: bool,
}

/// [`SkillClassInfo`] of the record's class, baked on first use.
pub fn skill_class(rec: &Record) -> Derived<'_, SkillClassInfo> {
    static BAKED: Side<SkillClassInfo> = Side::new();
    BAKED.get_or_fresh(rec, || {
        SkillClassInfo::of_class(rec.class, rec.i32("ignoreDisruption").unwrap_or(0) != 0)
    })
}

impl SkillClassInfo {
    /// The info of a bare class (case-insensitive tables, case-sensitive animation matches).
    pub fn of_class(class: &str, ignore_disruption: bool) -> Self {
        let mut i = class_table_info(class);
        i.disruptable &= !ignore_disruption;
        i.defensive_wall = class.eq_ignore_ascii_case("Skill_DefensiveWall");
        i.defensive_line = class.eq_ignore_ascii_case("Skill_DefensiveLine");
        i.attack_buff_radius = class.eq_ignore_ascii_case("Skill_AttackBuffRadius");
        i.move_type = class_move_type(class);
        i.anim = crate::anim::class_animation(class);
        i.attack_turns = crate::anim::class_attack_turns(class);
        i.takes_multiplier = crate::combo::class_takes_multiplier(class);
        i
    }
}

fn class_table_info(class: &str) -> SkillClassInfo {
    static TABLE: LazyLock<SymMap<ClassEntry>> = LazyLock::new(|| {
        let mut m = SymMap::<ClassEntry>::default();
        fn mark(m: &mut SymMap<ClassEntry>, list: &[&str], f: impl Fn(&str, &mut ClassEntry)) {
            for &c in list {
                f(c, m.entry(Sym::new(c)).or_default());
            }
        }
        // Earlier lists win (`get_or_insert`), as in the engine's checks.
        mark(&mut m, HOT_BOTH, |_, e| {
            e.hot.get_or_insert((true, true, false));
        });
        mark(&mut m, HOT_SECONDARY, |_, e| {
            e.hot.get_or_insert((false, true, false));
        });
        mark(&mut m, HOT_AUTO, |_, e| {
            e.hot.get_or_insert((false, true, true));
        });
        mark(&mut m, TARGET_ALLY, |_, e| {
            e.target.get_or_insert(TargetType::Ally);
        });
        mark(&mut m, TARGET_LOCATION, |_, e| {
            e.target.get_or_insert(TargetType::Location);
        });
        mark(&mut m, BUFF_SELF, |c, e| {
            e.buff_self = true;
            e.target.get_or_insert(TargetType::Caster);
            // `Skill_Teleport` sets activation mode 0 but keeps the loader.
            e.at_once = c != "Skill_Teleport";
            e.instant_loader = true;
        });
        mark(&mut m, TARGET_NONE, |_, e| {
            e.target.get_or_insert(TargetType::None);
        });
        mark(&mut m, SPAWN_PETS, |_, e| {
            e.at_once = true;
            e.instant_loader = true;
        });
        mark(&mut m, &["Skill_AttackRadius"], |_, e| {
            e.at_once = true;
            e.instant_loader = true;
        });
        mark(
            &mut m,
            &["Skill_AttackProjectileRing", "Skill_DefensiveWall"],
            |_, e| {
                e.at_once = true;
            },
        );
        mark(&mut m, NEVER_DISRUPTED, |_, e| e.never_disrupt = true);
        mark(&mut m, NOT_REPEATABLE, |_, e| e.once = true);
        mark(&mut m, CHAINS_AT_END, |_, e| e.chains = true);
        mark(&mut m, SPELLS, |_, e| e.spell = true);
        m
    });
    // The table interns its classes: force it before looking `class` up.
    let table = &*TABLE;
    let e = Sym::get(class)
        .and_then(|s| table.get(&s))
        .copied()
        .unwrap_or_default();
    let skill = class.starts_with("Skill");
    let (primary, secondary, auto_toggle) = e.hot.unwrap_or_default();
    SkillClassInfo {
        primary,
        secondary,
        auto_toggle,
        buff_self: e.buff_self,
        target: e.target.unwrap_or(if skill {
            TargetType::Enemy
        } else {
            TargetType::None
        }),
        disruptable: skill && !e.never_disrupt,
        repeatable: !e.once,
        chains_at_end: e.chains,
        spell: e.spell,
        at_once: e.at_once,
        instant_loader: e.instant_loader,
        defensive_wall: false,
        defensive_line: false,
        attack_buff_radius: false,
        move_type: MoveType::MoveTo,
        anim: None,
        attack_turns: false,
        takes_multiplier: true,
    }
}

const HOT_BOTH: &[&str] = &[
    "Skill_AttackChain",
    "Skill_AttackInherent",
    "Skill_AttackLine",
    "Skill_AttackPathCharge",
    "Skill_AttackProjectile",
    "Skill_AttackProjectileBurst",
    "Skill_AttackProjectileChain",
    "Skill_AttackProjectileDebuf",
    "Skill_AttackProjectileMultiHit",
    "Skill_AttackProjectileOrbiting",
    "Skill_AttackRadius",
    "Skill_AttackRadiusLeap",
    "Skill_AttackRadiusLightning",
    "Skill_AttackRadiusLightning2",
    "Skill_AttackRadiusLightningSpawnPet",
    "Skill_AttackRadiusTeleport",
    "Skill_AttackSpell",
    "Skill_AttackSpellChaos",
    "Skill_AttackSpellChaosSpawnPet",
    "Skill_AttackSpellReflectLink",
    "Skill_AttackWave",
    "Skill_AttackWeapon",
    "Skill_AttackWeaponBlink",
    "Skill_AttackWeaponCharge",
    "Skill_AttackWeaponRangedSpread",
    "Skill_E3FauxAttack",
    "Skill_Move",
    "Skill_OrmenosChainLaser",
    "Skill_PetAttack",
    "Skill_TyphonSkillTransfer",
    "Skill_WeaponPool_BasicAttack",
    "Skill_WeaponPool_ChargedFinale",
    "Skill_WeaponPool_ChargedLinear",
    "Skill_WeaponPool_ChargedScaling",
    "Skill_WeaponPool_Default",
];

const HOT_SECONDARY: &[&str] = &[
    "Skill_AktaiosLightOfRa",
    "Skill_AktaiosMirage",
    "Skill_AttackBuff",
    "Skill_AttackBuffRadius",
    "Skill_AttackLineFan",
    "Skill_AttackPattern",
    "Skill_AttackProjectileAreaEffect",
    "Skill_AttackProjectileDrop",
    "Skill_AttackProjectileFan",
    "Skill_AttackProjectileRing",
    "Skill_AttackProjectileSpawnPet",
    "Skill_AttackRadiusDisengage",
    "Skill_AttackRadiusGrow",
    "Skill_AttackRadiusSpin",
    "Skill_AttackSpellBeam",
    "Skill_AttackSpellCone",
    "Skill_AttackSpellDrain",
    "Skill_AttackSpellTeleport",
    "Skill_AttackSpellTeleportSelf",
    "Skill_AttackTelekinesis",
    "Skill_BuffAttackRadiusDuration",
    "Skill_BuffAttackRadiusLightning",
    "Skill_BuffOther",
    "Skill_BuffSelfColossus",
    "Skill_BuffSelfDuration",
    "Skill_BuffSelfImmobilize",
    "Skill_BuffSelfInvulnerable",
    "Skill_BuffSelfShield",
    "Skill_BuffSelfSick",
    "Skill_CerberusGeysers",
    "Skill_ChargePotion",
    "Skill_ChargedBuffOther",
    "Skill_CharonGeysers",
    "Skill_DefensiveGround",
    "Skill_DefensiveLine",
    "Skill_DefensiveWall",
    "Skill_DispelMagic",
    "Skill_DropProjectileTelekinesis",
    "Skill_Evade",
    "Skill_GiveBonus",
    "Skill_RefreshCooldown",
    "Skill_Shapeshift",
    "Skill_SpawnMiniPet",
    "Skill_SpawnPet",
    "Skill_SpawnPetMonster",
    "Skill_SpawnQuestPet",
    "Skill_TargetedSpawnPet",
    "Skill_TurretFireControl",
];

/// [`hot_slot_flags`]: secondary, auto-toggled (`SkillActivatedBuffSelf`'s default kept).
const HOT_AUTO: &[&str] = &[
    "Skill_BuffAttackRadiusToggled",
    "Skill_BuffRadius",
    "Skill_BuffRadiusToggled",
    "Skill_BuffSelfToggled",
    "Skill_OnHitAttackRadius",
    "Skill_OnHitBuffSelf",
    "Skill_Teleport",
    "SkillActivatedBuffSelf",
];

const BUFF_SELF: &[&str] = &[
    "SkillActivatedBuffSelf",
    "Skill_BuffAttackRadiusLightning",
    "Skill_BuffAttackRadiusDuration",
    "Skill_BuffAttackRadiusToggled",
    "Skill_BuffRadius",
    "Skill_BuffRadiusToggled",
    "Skill_BuffSelfColossus",
    "Skill_BuffSelfDuration",
    "Skill_BuffSelfImmobilize",
    "Skill_BuffSelfInvulnerable",
    "Skill_BuffSelfShield",
    "Skill_BuffSelfSick",
    "Skill_BuffSelfToggled",
    "Skill_ChargePotion",
    "Skill_OnHitAttackRadius",
    "Skill_OnHitBuffSelf",
    "Skill_RefreshCooldown",
    "Skill_Shapeshift",
    "Skill_Teleport",
];

const TARGET_ALLY: &[&str] = &[
    "Skill_BuffOther",
    "Skill_ChargedBuffOther",
    "Skill_GiveBonus",
];

const TARGET_LOCATION: &[&str] = &[
    "Skill_AttackPathCharge",
    "Skill_AttackRadiusDisengage",
    "Skill_AttackRadiusLeap",
    "Skill_AttackRadiusTeleport",
    "Skill_DispelMagic",
    "Skill_Evade",
    "Skill_PetAttack",
];

/// [`target_type`] `None`: classes whose constructors leave it to a base without one (the passive /
/// modifier families and the odd specials).
const TARGET_NONE: &[&str] = &[
    "Skill_MonsterGenerator",
    "Skill_Kick",
    "Skill_Move",
    "Skill_MeleeModifier",
    "Skill_MeleeModifierRadius",
    "Skill_Modifier",
    "Skill_Transmuter",
    "Skill_OnDeathSpawnActor",
    "Skill_PassiveOnHitBuffSelf",
    "Skill_PassiveOnCritBuffSelf",
    "Skill_PassiveOnHitBuffShield",
    "Skill_PassiveOnLifeBuffSelf",
    "Skill_PlayAttackAnimation",
    "Skill_PotionModifier",
    "Skill_PotionContainer",
    "Skill_ProjectileModifier",
    "Skill_ProjectileTransmuter",
    "Skill_RefreshCooldownModifier",
    "Skill_SpawnMegalesiosSpirit",
    "Skill_SpawnPetTransmuter",
    "SkillActivated_Suicide",
];

const SPAWN_PETS: &[&str] = &[
    "Skill_SpawnPet",
    "Skill_SpawnMiniPet",
    "Skill_SpawnPetMonster",
    "Skill_SpawnQuestPet",
    "Skill_AktaiosMirage",
];

/// [`disruptable`]: the stock classes that end at 0.
const NEVER_DISRUPTED: &[&str] = &[
    "SkillBuff_BuffImmobilize",
    "SkillBuff_Contageous",
    "SkillBuff_Debuf",
    "SkillBuff_DebufFreeze",
    "SkillBuff_DebufProjectile",
    "SkillBuff_DebufRadius",
    "SkillBuff_DebufTrap",
    "SkillBuff_DispelMagic",
    "Skill_BuffSelfImmobilize",
    "Skill_ChargePotion",
    "Skill_Evade",
    "Skill_Mastery",
    "Skill_MeleeModifierRadius",
    "Skill_Modifier",
    "Skill_MonsterGenerator",
    "Skill_OnDeathSpawnActor",
    "Skill_Passive",
    "Skill_PassiveDualWieldWeapon",
    "Skill_PassiveOnCritBuffSelf",
    "Skill_PassiveOnHitBuffSelf",
    "Skill_PassiveOnHitBuffShield",
    "Skill_PassiveOnLifeBuffSelf",
    "Skill_PassiveShield",
    "Skill_PotionContainer",
    "Skill_PotionModifier",
    "Skill_ProjectileModifier",
    "Skill_ProjectileTransmuter",
    "Skill_RefreshCooldownModifier",
    "Skill_SpawnPetTransmuter",
    "Skill_Transmuter",
];

/// [`repeatable`]: the classes that set it to 0.
const NOT_REPEATABLE: &[&str] = &[
    "Skill_BuffSelfToggled",
    "Skill_BuffSelfDuration",
    "Skill_BuffSelfColossus",
    "Skill_BuffSelfImmobilize",
    "Skill_BuffSelfInvulnerable",
    "Skill_BuffSelfShield",
    "Skill_BuffSelfSick",
    "Skill_Shapeshift",
    "Skill_BuffRadius",
    "Skill_BuffRadiusToggled",
    "Skill_BuffAttackRadiusToggled",
    "Skill_BuffAttackRadiusDuration",
    "Skill_BuffAttackRadiusLightning",
    "Skill_AttackBuff",
    "Skill_AttackBuffRadius",
    "Skill_DefensiveWall",
    "Skill_DefensiveGround",
    "Skill_DefensiveLine",
    "Skill_SpawnPet",
    "Skill_SpawnMiniPet",
    "Skill_SpawnPetMonster",
    "Skill_SpawnQuestPet",
    "Skill_AktaiosMirage",
    "Skill_ChargePotion",
    "Skill_GiveBonus",
    "Skill_BuffOther",
    "Skill_ChargedBuffOther",
    "Skill_DispelMagic",
    "Skill_RefreshCooldown",
    "Skill_OnHitBuffSelf",
    "Skill_OnHitAttackRadius",
    "Skill_PassiveOnHitBuffSelf",
    "Skill_PassiveOnCritBuffSelf",
    "Skill_PassiveOnHitBuffShield",
    "Skill_PassiveOnLifeBuffSelf",
    "Skill_OnDeathSpawnActor",
    "SkillSecondary_BuffSelfDuration",
    "SkillSecondary_OnHitBuffRadius",
    "SkillSecondary_BuffRadius",
];

const CHAINS_AT_END: &[&str] = &[
    "SkillActivatedWeapon",
    "SkillActivatedWeaponPool",
    "Skill_AttackWeapon",
    "Skill_AttackWeaponBlink",
    "Skill_AttackWeaponCharge",
    "Skill_AttackWeaponRangedSpread",
    "Skill_AttackInherent",
    "Skill_AttackPathCharge",
    "Skill_AttackProjectile",
    "Skill_AttackProjectileBurst",
    "Skill_AttackProjectileChain",
    "Skill_AttackProjectileDebuf",
    "Skill_AttackProjectileOrbiting",
    "Skill_AttackProjectileSpawnPet",
    "Skill_WPAttack",
    "Skill_WPAttack_AttackWave",
    "Skill_WPAttack_BasicAttack",
    "Skill_WPAttack_ProjectileBurst",
    "Skill_WPAttack_RadialCrit",
    "Skill_WPAttack_Radius",
    "Skill_WeaponPool_BasicAttack",
    "Skill_WeaponPool_ChargedFinale",
    "Skill_WeaponPool_ChargedLinear",
    "Skill_WeaponPool_ChargedScaling",
    "Skill_WeaponPool_Default",
];

const SPELLS: &[&str] = &[
    "SkillActivatedSpell",
    "Skill_AttackSpell",
    "Skill_AttackPattern",
    "Skill_E3FauxAttack",
    "Skill_AttackProjectileMultiHit",
    "Skill_TyphonSkillTransfer",
    "Skill_TurretFireControl",
    "Skill_TargetedSpawnPet",
    "Skill_OrmenosChainLaser",
    "Skill_DefensiveLine",
    "Skill_DefensiveGround",
    "Skill_DefensiveWall",
    "Skill_CharonGeysers",
    "Skill_AttackTelekinesis",
    "Skill_AttackSpellTeleportSelf",
    "Skill_AttackSpellTeleport",
    "Skill_AttackRadiusLightningSpawnPet",
    "Skill_AttackRadiusLightning2",
    "Skill_AttackRadiusLightning",
    "Skill_AttackProjectileChain",
    "Skill_AttackProjectileSpawnPet",
    "Skill_AttackProjectileOrbiting",
    "Skill_AttackProjectileDrop",
    "Skill_AttackProjectileDebuf",
    "Skill_AttackProjectileBurst",
    "Skill_AttackProjectile",
    "Skill_AttackChain",
    "Skill_AttackBuff",
    "Skill_AktaiosLightOfRa",
    "Skill_CerberusGeysers",
    "Skill_AttackProjectileAreaEffect",
    "Skill_DropProjectileTelekinesis",
];

/// Skills switched on and off from the hotbar: the toggled auras and the
/// on-hit retaliation skills (`Skill_OnHitAttackRadius` derives
/// from `SkillActivatedBuffSelf` like `Skill_BuffSelfToggled`, its
/// `ActivateNow` flips its on flag, its passive attributes —
/// `characterManaLimitReserve` among them — count only while on, sharing
/// `Skill_BuffAttackRadiusToggled::CollectPassiveCharAttributes`).
pub fn is_toggle(class: &str) -> bool {
    class.ends_with("Toggled") || class == "Skill_OnHitAttackRadius"
}

/// A toggle whose weapons and hand state must qualify to be on: `Skill_BuffSelfToggled` and
/// `Skill_BuffRadiusToggled` (`AutoActivateNow`, and `Update` / `UpdateSkillController` stop them). The damage
/// auras (`Skill_BuffAttackRadiusToggled`, `Skill_OnHitAttackRadius`) never test them. Learned and item skills alike.
pub fn toggle_needs_weapons(class: &str) -> bool {
    is_toggle(class)
        && class != "Skill_BuffAttackRadiusToggled"
        && class != "Skill_OnHitAttackRadius"
}

pub(crate) fn tree_enumeration(db: &Database, skills: &[Sym]) -> Option<u32> {
    let r = db.get_sym(*skills.first()?)?;
    let n = r
        .str("MasteryEnumeration")?
        .strip_prefix("SkillClass")?
        .parse::<u32>()
        .ok()?;
    Some(n.saturating_sub(1))
}

/// A class tree with what the raise / refund rules read of it.
#[derive(Clone)]
pub struct ClassTree {
    pub path: String,
    pub class: u32,
    pub skills: Vec<Sym>,
    pub bases: Vec<Option<Sym>>,
    /// [`tree_enumeration`]: the [`SkillTrees::mastery_enumeration`] of the tree's skills.
    pub enumeration: Option<u32>,
}

impl ClassTree {
    pub fn mastery(&self) -> Option<Sym> {
        self.skills.first().copied()
    }

    pub fn contains(&self, skill: Sym) -> bool {
        self.skills.contains(&skill)
    }

    /// `skill`'s base skills: one per place it appears in the tree that has one.
    pub(crate) fn bases_of(&self, skill: Sym) -> impl Iterator<Item = Sym> + '_ {
        self.skills
            .iter()
            .zip(&self.bases)
            .filter(move |(s, _)| **s == skill)
            .filter_map(|(_, b)| *b)
    }
}

/// Every class tree ([`class_trees`] order) and what is derived from them.
#[derive(Clone)]
pub struct SkillTrees {
    pub trees: Vec<ClassTree>,
    pub tiers: Vec<u32>,
    /// Parent skill of every modifier in the class trees: its first base skill in tree order.
    pub parents: SymMap<Sym>,
    pub potion_parents: SymMap<Sym>,
}

fn load_trees(db: &Database) -> Vec<ClassTree> {
    class_trees(db)
        .into_iter()
        .map(|(class, path)| {
            let skills = tree_skills(db, &path);
            ClassTree {
                bases: tree_bases(db, &skills),
                enumeration: tree_enumeration(db, &skills),
                class,
                skills,
                path,
            }
        })
        .collect()
}

fn parents_of(trees: &[ClassTree]) -> SymMap<Sym> {
    let mut parent = SymMap::default();
    for t in trees {
        for (&sk, &base) in t.skills.iter().zip(&t.bases) {
            if let Some(b) = base {
                parent.entry(sk).or_insert(b);
            }
        }
    }
    parent
}

/// The potion modifiers' and containers' potion (path → the potion's path): the player
/// record's `customPotionTree1/2`, each entry that is a modifier or potion class belonging to the
/// tree's last other entry, the potion (`Player::Load` → `SkillManager::LoadSkills`; the potion's
/// `Skill.modifiers` like any learned modifier).
fn potion_parents(db: &Database) -> SymMap<Sym> {
    let mut parents = SymMap::default();
    let Some(pc) = db.get("records/creatures/pc/malepc01.dbr") else {
        return parents;
    };
    for key in ["customPotionTree1", "customPotionTree2"] {
        let Some(tree) = pc.str(key) else { continue };
        let mut base: Option<Sym> = None;
        for sk in tree_skills(db, tree) {
            let class = db.get_sym(sk).map(|r| r.class).unwrap_or_default();
            if is_potion_class(class) || is_modifier_class(class) {
                if let Some(b) = base {
                    parents.entry(sk).or_insert(b);
                }
            } else {
                base = Some(sk);
            }
        }
    }
    parents
}

impl SkillTrees {
    pub fn load(db: &Database) -> Self {
        let trees = load_trees(db);
        Self {
            parents: parents_of(&trees),
            potion_parents: potion_parents(db),
            tiers: tier_levels(db),
            trees,
        }
    }

    pub fn tree(&self, path: &str) -> Option<&ClassTree> {
        self.trees
            .iter()
            .find(|t| t.path.eq_ignore_ascii_case(path))
    }

    pub(crate) fn mastery_tree(&self, mastery: Sym) -> Option<&ClassTree> {
        self.trees.iter().find(|t| t.mastery() == Some(mastery))
    }

    /// The parent of modifier `skill` ([`Self::parents`]); with `potions` the potion trees' too
    /// (the class trees' first).
    pub fn parent(&self, skill: Sym, potions: bool) -> Option<Sym> {
        self.parents
            .get(&skill)
            .or_else(|| potions.then(|| self.potion_parents.get(&skill)).flatten())
            .copied()
    }

    /// `Skill_Mastery::Load`'s `MasteryEnumeration` (`SkillClassNN` → NN − 1, `Skill_Mastery.masteryEnumeration`)
    /// of the mastery whose class tree holds `skill` (the tree's first skill is the mastery
    /// bar); None outside every tree (an item or devotion skill).
    pub fn mastery_enumeration(&self, skill: Sym) -> Option<u32> {
        self.trees
            .iter()
            .filter(|t| t.contains(skill))
            .find_map(|t| t.enumeration)
    }

    /// The trees whose mastery bar has a point: the character's masteries.
    pub fn learned<'a>(&'a self, book: &'a SkillBook) -> impl Iterator<Item = &'a ClassTree> {
        self.trees
            .iter()
            .filter(|t| t.mastery().is_some_and(|m| book.level(m) > 0))
    }

    pub fn masteries(&self, book: &SkillBook) -> usize {
        self.learned(book).count()
    }

    /// The mastery level `skill`'s tier needs (`Skill::GetMasteryLevelRequirement`:
    /// `skillTier` of the display record, else the skill's, default 1).
    pub(crate) fn tier_requirement(&self, db: &Database, skill: Sym) -> u32 {
        let tier = display_record_ref(db, skill.as_str())
            .and_then(|d| d.i32("skillTier"))
            .or_else(|| db.get_sym(skill).and_then(|r| r.i32("skillTier")))
            .unwrap_or(1)
            .max(1) as usize;
        self.tiers.get(tier - 1).copied().unwrap_or(1)
    }
}

/// What `Skill::ExclusiveSkillCheck` compares between an
/// exclusive skill coming on and the manager's current exclusive skill:
/// the level `Skill.level` (`SetSkillLevel`: the points spent, no item
/// bonus), then the mastery's enumeration (`Skill.masteryId` →
/// `Skill_Mastery.masteryEnumeration`), then the augmented level `Skill.augmentedLevel`
/// (`SetAugmentedSkillLevel`: the item bonus levels; `GetCurrentLevel` is
/// the two summed, capped).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ExclusiveRank {
    pub level: u32,
    pub mastery: Option<u32>,
    pub augment: u32,
}

impl ExclusiveRank {
    /// `ExclusiveSkillCheck`: may `self` come on while `current` runs? Only
    /// when its level is higher; on equal levels the higher mastery; on
    /// equal masteries the higher augment. A missing mastery on either side
    /// ends an equal-level check with "no".
    pub fn beats(&self, current: &ExclusiveRank) -> bool {
        if self.level != current.level {
            return self.level > current.level;
        }
        match (self.mastery, current.mastery) {
            (Some(a), Some(b)) if a != b => a > b,
            (Some(_), Some(_)) => self.augment > current.augment,
            _ => false,
        }
    }
}

/// Weapon charges: `Skill_AttackWeaponCharge` and its one subclass
/// `Skill_AttackWeaponBlink` (RTTI: Blink's `classInfo` parent).
/// The player's out-of-range use of one goes to "ChargeToUseSkill" instead
/// of "MoveToUseSkill" (`ControllerPlayerState::DefaultRequestSkillAction`
/// tests `IsKindOf(Skill_AttackWeaponCharge)`).
pub fn is_weapon_charge(class: &str) -> bool {
    matches!(
        class,
        "Skill_AttackWeaponCharge" | "Skill_AttackWeaponBlink"
    )
}

/// Learned skills: (record, level). [`Self::stamp`] is the content stamp the UI
/// rebuild gates compare; `PartialEq` compares the content fields only (not
/// the stamp), as the fallback on a stamp mismatch.
#[derive(Clone, Default)]
pub struct SkillBook {
    pub skills: Vec<(Sym, u32)>,
    /// Toggled skills that are off (save: `skill_active` 0):
    /// newly learned, stopped by weapons, death or a use; the player's auto
    /// toggle switches them on again.
    pub inactive: SymSet,
    /// Toggled skills a dispel stopped (not saved): off like
    /// [`Self::inactive`] until the character's auto toggle turns them on
    /// again.
    pub dispelled: SymSet,
    /// Bonus levels from equipment, per skill record.
    pub bonus: SymMap<u32>,
    /// Locked skills (save `unk_205`): potion modifiers until
    /// unlocked (`potions`).
    pub locked: SymSet,
    /// Potion containers' unlock levels (save `sublevel`).
    pub unlock: SymMap<u32>,
    /// The worn gear's pet modifiers ([`gear_pet_modifiers`]: pet skill, level), set by
    /// [`Self::with_item_bonuses`].
    pub gear_pet_mods: Vec<(Sym, u32)>,
    /// The worn items' and sets' skill grants ([`item_skill_grants`]), set by
    /// [`Self::with_item_bonuses`].
    pub item_grants: Vec<ItemSkillGrant>,
    /// The weapons in the right and left hand, set by [`Self::with_item_bonuses`] from the worn items: what
    /// [`Self::stat_sources`] tests a passive's weapon requirements against.
    pub hands: (Option<WeaponType>, Option<WeaponType>),
    /// Content stamp: the port's fast hash ([`anvil_platform::collections::hash_one`])
    /// of every content field, computed once when a book is built
    /// ([`Self::finish`], the mutating methods) and refreshed after an in-place
    /// mutation batch ([`Self::touched`]). UI rebuild gates short-circuit
    /// equality on it (`a.stamp == b.stamp || a == b`): equal stamps mean equal
    /// content — the standard version-stamp tradeoff, accepting the negligible
    /// 64-bit collision risk — while different stamps fall back to the deep
    /// content compare (`PartialEq` ignores this field), so a stale stamp can
    /// only cost time, never an update.
    pub stamp: u64,
}

/// Content equality: every field but [`SkillBook::stamp`] — a stamp mismatch
/// (different mutation histories, stale stamp) must not defeat the fallback
/// the gates' [`SkillBook::same`] takes.
impl PartialEq for SkillBook {
    fn eq(&self, other: &Self) -> bool {
        self.skills == other.skills
            && self.inactive == other.inactive
            && self.dispelled == other.dispelled
            && self.bonus == other.bonus
            && self.locked == other.locked
            && self.unlock == other.unlock
            && self.gear_pet_mods == other.gear_pet_mods
            && self.item_grants == other.item_grants
            && self.hands == other.hands
    }
}

/// An item's records that carry skill bonuses, grants and modifiers: base, affixes, modifier,
/// component, its completion bonus, augment, ascendant affix.
fn item_records(it: &gd_formats::save::item::Item) -> [gd_formats::name::Name; 8] {
    [
        it.base_name,
        it.prefix_name,
        it.suffix_name,
        it.modifier_name,
        it.relic_name,
        it.relic_bonus,
        it.augment_name,
        it.ascendant_name,
    ]
}

const MODIFIER_NAME_KEYS: [&str; 8] = [
    "modifierSkillName1",
    "modifierSkillName2",
    "modifierSkillName3",
    "modifierSkillName4",
    "modifierSkillName5",
    "modifierSkillName6",
    "modifierSkillName7",
    "modifierSkillName8",
];

/// The pet skills the worn gear's `SkillSecondary_PetModifier`s raise: (`petSkillName`, 1)
/// per `modifierSkillName{n}` of an item's records ([`item_records`]; stock: legendaries and ascendant
/// affixes): `SkillManager::AddItemSkillModifiers` gives an item's modifier skills level 1 and
/// `UpdatePetSkill` then sets the pet skill to that level, like a learned one's.
pub(crate) fn gear_pet_modifiers(
    db: &Database,
    items: &[gd_formats::save::item::Item],
) -> Vec<(Sym, u32)> {
    items
        .iter()
        .flat_map(item_records)
        .filter(|n| !n.is_empty())
        .filter_map(|n| db.get(n.as_str()))
        .flat_map(|r| MODIFIER_NAME_KEYS.iter().filter_map(move |k| r.str(k)))
        .filter_map(|m| {
            let mr = db.get(m)?;
            (mr.class == "SkillSecondary_PetModifier")
                .then(|| mr.str("petSkillName").map(|p| (Sym::new(p), 1)))?
        })
        .collect()
}

/// Skill bonuses (record, levels), mastery bonuses, the all-skills bonus.
pub type SkillBonuses = (Vec<(Sym, u32)>, Vec<(Sym, u32)>, u32);

/// `augmentSkillName{n}`, `augmentSkillLevel{n}`, `augmentMasteryName{n}`, `augmentMasteryLevel{n}`
/// for n = 1..=6; `ItemSkillAugment::Load` reads six skill slots and three mastery slots, so the mastery names
/// and levels of slots 4..=6 are never read ([`MASTERY_SLOTS`]).
static AUGMENT_KEYS: LazyLock<[[String; 4]; 6]> = LazyLock::new(|| {
    core::array::from_fn(|i| {
        let n = i + 1;
        [
            format!("augmentSkillName", n),
            format!("augmentSkillLevel", n),
            format!("augmentMasteryName", n),
            format!("augmentMasteryLevel", n),
        ]
    })
});

/// The mastery augment slots `ItemSkillAugment::Load` reads.
pub(crate) const MASTERY_SLOTS: usize = 3;

/// Skill bonuses of one item ([`item_records`]):
/// `augmentSkillName/Level{n}`, `augmentMasteryName/Level{n}` and
/// `augmentAllLevel` → (skill bonuses, mastery bonuses, all-skills bonus).
pub fn item_skill_bonuses(db: &Database, item: &gd_formats::save::item::Item) -> SkillBonuses {
    let (mut skills, mut masteries, mut all) = (Vec::new(), Vec::new(), 0);
    for rec in item_records(item) {
        if rec.is_empty() {
            continue;
        }
        let Some(r) = db.get(rec.as_str()) else {
            continue;
        };
        for (i, [skill_name, skill_level, mastery_name, mastery_level]) in
            AUGMENT_KEYS.iter().enumerate()
        {
            if let (Some(s), Some(l)) = (r.str(skill_name), r.i32(skill_level)) {
                skills.push((Sym::new(s), l.max(0) as u32));
            }
            if i < MASTERY_SLOTS
                && let (Some(m), Some(l)) = (r.str(mastery_name), r.i32(mastery_level))
            {
                masteries.push((Sym::new(m), l.max(0) as u32));
            }
        }
        all += r.i32("augmentAllLevel").unwrap_or(0).max(0) as u32;
    }
    (skills, masteries, all)
}

/// The equipped items' skill bonuses together ([`item_skill_bonuses`] of each)
/// and the worn sets' at their piece counts
/// ([`crate::items::sets::set_skill_bonuses`]).
pub fn item_augments(db: &Database, items: &[gd_formats::save::item::Item]) -> SkillBonuses {
    let (mut skills, mut masteries, mut all) = (Vec::new(), Vec::new(), 0);
    for it in items {
        let (sk, ms, a) = item_skill_bonuses(db, it);
        skills.extend(sk);
        masteries.extend(ms);
        all += a;
    }
    let (sk, ms, a) = crate::items::sets::set_skill_bonuses(db, items);
    skills.extend(sk);
    masteries.extend(ms);
    all += a;
    (skills, masteries, all)
}

/// The character sheet's skill bonus rows: the all-skills bonus and each
/// class's mastery bonus in class order 1..=10 (Soldier ... Berserker), keyed
/// by the class's mastery record (`Character::GetTotalAllLevelAugment` /
/// `GetTotalMasteryLevelAugment(mastery)`: a map of mastery name →
/// summed `augmentMasteryLevel`, the all-skills bonus under its own key).
pub fn sheet_augments(
    db: &Database,
    trees: &SkillTrees,
    items: &[gd_formats::save::item::Item],
) -> (u32, [u32; 10]) {
    let (_, ms, all) = item_augments(db, items);
    let mut out = [0u32; 10];
    for t in &trees.trees {
        let Some(mastery) = t.mastery() else { continue };
        out[(t.class - 1) as usize] = ms.iter().filter(|(m, _)| *m == mastery).map(|m| m.1).sum();
    }
    (all, out)
}

#[derive(Clone, PartialEq, core::hash::Hash)]
pub struct ItemSkillGrant {
    pub skill: Sym,
    /// `itemSkillAutoController` (none: a hot slot / toggle skill).
    pub controller: Option<&'static str>,
    pub level: u32,
    /// The granting item (index into the worn items); none for a set's.
    pub item: Option<usize>,
}

/// Every skill the worn items grant: each item's records in order ([`item_records`]; level
/// `itemSkillLevelEq` with `itemLevel` = the item's `itemLevel`, 1 when it is empty or does not parse:
/// `ItemSkillAugment::Load` never reads `itemSkillLevel` for the level), then the worn sets'
/// ([`crate::items::sets::set_skills`]).
pub fn item_skill_grants(
    db: &Database,
    items: &[gd_formats::save::item::Item],
) -> Vec<ItemSkillGrant> {
    let mut out = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let mut item_level = None;
        for name in item_records(it) {
            if name.is_empty() {
                continue;
            }
            let Some(r) = db.get(name.as_str()) else {
                continue;
            };
            let Some(skill) = r.str("itemSkillName") else {
                continue;
            };
            let item_level = *item_level.get_or_insert_with(|| {
                db.get(&it.base_name)
                    .and_then(|b| b.f32("itemLevel"))
                    .unwrap_or(1.0)
            });
            let lv = r
                .str("itemSkillLevelEq")
                .and_then(|s| {
                    crate::stats::record_expr_slots(r, "itemSkillLevelEq", s, &|n| {
                        n.eq_ignore_ascii_case("itemLevel").then_some(0)
                    })
                })
                .map(|e| e.eval_slots(&[item_level]))
                .unwrap_or(1.0);
            out.push(ItemSkillGrant {
                skill: Sym::new(skill),
                controller: r.str("itemSkillAutoController"),
                level: lv.max(1.0) as u32,
                item: Some(i),
            });
        }
    }
    out.extend(
        crate::items::sets::set_skills(db, items)
            .into_iter()
            .map(|s| ItemSkillGrant {
                skill: s.skill,
                controller: s.controller,
                level: s.level,
                item: None,
            }),
    );
    out
}

/// Level of `skill` among `grants` ([`item_skill_grants`]): the highest; 0 when none grants it.
pub fn granted_level(grants: &[ItemSkillGrant], skill: Sym) -> u32 {
    grants
        .iter()
        .filter(|g| g.skill == skill)
        .map(|g| g.level)
        .max()
        .unwrap_or(0)
}

/// `Skill::GetPotionScale` of a `SkillSecondary` as a multiplier (1 = 100): 100 + the parent's `modifierPotency` +
/// `potionTransfusion` when above 0, over 100. The parent is the skill whose tree entry the secondary follows
/// ([`SkillTrees::parent`]; `SkillManager::CreateAndLoadSkill` pushes the current base skill into the secondary's
/// `Skill.parents`, which in a potion tree is the potion), read as its `GetSkillData`: the profile at its level
/// plus every learned modifier. 1 for every other skill and every skill whose parent has no potency. It scales the
/// secondary's own offensive damage attributes and `weaponDamagePct` (`Skill::CollectLocalOffensiveDamageAttributes`,
/// `Skill::CollectLocalWeaponDamage`) and the `skillActivePercentLifeCost` of the buff it applies (`SkillBuff::Update`).
/// The buff's owner is the wrapper that applied it (`SkillBuff.parentSkillId`), not the buff record: several wrappers
/// (the health and energy potion's modifiers) share one `buffSkillName`, so callers pass the wrapper.
pub fn potion_scale(db: &Database, trees: &SkillTrees, book: &SkillBook, skill: Sym) -> f32 {
    let Some(r) = db.get_sym(skill) else {
        return 1.0;
    };
    if !is_secondary_class(r.class) {
        return 1.0;
    }
    let Some(parent) = trees.parent(skill, true) else {
        return 1.0;
    };
    let Some(prof) = profile_record_ref(db, parent.as_str()) else {
        return 1.0;
    };
    let li = book.effective_level(db, parent).max(1) as usize - 1;
    let v = |rec: &Record, li: usize, k: &str| crate::stats::level_value(rec, k, li).unwrap_or(0.0);
    let (mut transfusion, mut potency) = (
        v(prof, li, "potionTransfusion"),
        v(prof, li, "modifierPotency"),
    );
    for (m, mli) in book.modifiers_of(db, trees, parent) {
        if let Some(mr) = db.get_sym(m) {
            transfusion += v(mr, mli, "potionTransfusion");
            potency += v(mr, mli, "modifierPotency");
        }
    }
    let x = transfusion + potency;
    if x > 0.0 { (100.0 + x) * 0.01 } else { 1.0 }
}

/// The classes whose own stats count while learned (and enabled): [`SkillBook::stat_sources`].
pub const STAT: [&str; 5] = [
    "Skill_Mastery",
    "Skill_Passive",
    "Skill_BuffSelfToggled",
    "Skill_BuffRadiusToggled",
    "Skill_OnHitAttackRadius",
];

/// The classes whose passive stats gate on `Skill::IsSkillEnabled` (the availability `Skill::SetAvailability`
/// leaves, weapons included): the mastery bar and `Skill_Passive` (`Skill_Passive::CollectPassiveCharAttributes`)
/// and the `Skill_Modifier` family (`Skill_Modifier::CollectModifierCharAttributes`).
pub fn enabled_gated(class: &str) -> bool {
    matches!(class, "Skill_Mastery" | "Skill_Passive") || is_skill_modifier_class(class)
}

/// The weapon types (right, left) of the worn items (`SkillManager::CollectWeaponTypes`): the first two weapon
/// items in slot order, main hand before off hand; a lone shield or off-hand is the left one.
fn worn_hands(
    db: &Database,
    items: &[gd_formats::save::item::Item],
) -> (Option<WeaponType>, Option<WeaponType>) {
    let mut weapons = items.iter().filter_map(|it| {
        db.get(&it.base_name)
            .and_then(|r| WeaponType::from_class(r.class))
    });
    match (weapons.next(), weapons.next()) {
        (Some(w @ (WeaponType::Shield | WeaponType::Offhand)), None) => (None, Some(w)),
        hands => hands,
    }
}

impl SkillBook {
    pub fn switched_off(&self, skill: Sym) -> bool {
        self.inactive.contains(&skill) || self.dispelled.contains(&skill)
    }

    /// Seals a built book: computes [`Self::stamp`] from its content. Call on
    /// every `SkillBook` literal; the default (empty) book's stamp is 0.
    pub fn finish(mut self) -> Self {
        self.touched();
        self
    }

    /// Refreshes [`Self::stamp`] after an in-place mutation of the fields; call
    /// once per mutation batch (system iteration), not per element.
    pub fn touched(&mut self) {
        // Sets and maps do not implement Hash (their iteration order is not content): fold each
        // entry's hash with wrapping add, so the stamp is order-independent.
        use core::hash::{Hash, Hasher};
        fn fold<T: Hash>(acc: &mut u64, v: &T) {
            let mut e = anvil_platform::collections::hasher();
            v.hash(&mut e);
            *acc = acc.wrapping_add(e.finish());
        }
        let mut h = anvil_platform::collections::hasher();
        self.skills.hash(&mut h);
        self.gear_pet_mods.hash(&mut h);
        self.item_grants.hash(&mut h);
        self.hands.0.map(|w| w as u8).hash(&mut h);
        self.hands.1.map(|w| w as u8).hash(&mut h);
        let mut stamp = h.finish();
        for s in [&self.inactive, &self.dispelled, &self.locked] {
            for k in s {
                fold(&mut stamp, &k);
            }
        }
        for (k, v) in self.bonus.iter().chain(&self.unlock) {
            fold(&mut stamp, &(k, v));
        }
        self.stamp = stamp;
    }

    pub fn same(&self, other: &Self) -> bool {
        self.stamp == other.stamp || self == other
    }

    /// Adds the skill bonuses of equipped items (`SkillManager::SetSkillLevelAugment`,
    /// `SetMasteryAugment`: every skill of the mastery (not the mastery bar, [`SkillBook::with_item_bonuses`]),
    /// `SetAllSkillAugment`).
    pub fn with_item_bonuses(
        &self,
        db: &Database,
        trees: &SkillTrees,
        items: &[gd_formats::save::item::Item],
    ) -> SkillBook {
        let mut bonus = SymMap::default();
        let (sk, ms, all) = item_augments(db, items);
        for (s, l) in sk {
            *bonus.entry(s).or_insert(0) += l;
        }
        for (m, l) in ms {
            let Some(t) = trees.mastery_tree(m) else {
                continue;
            };
            // `SetMasteryAugment` raises each skill object of the mastery once; a skill listed
            // twice in the tree (`CreateAndLoadSkill` reuses its object) counts once.
            for (i, &s) in t.skills.iter().enumerate() {
                if t.skills[..i].contains(&s) {
                    continue;
                }
                *bonus.entry(s).or_insert(0) += l;
            }
        }
        if all > 0 {
            // `SkillManager::SetAllSkillAugment` raises every skill object, learned or not. An unlearned skill
            // stays inert: `Skill::GetCurrentLevel` is 0 whenever the learned level is 0, so only the tooltip's
            // "+ n" header ([`SkillBook::bonus`] readers other than [`Self::effective_level`]) sees the bonus.
            let mut every = SymSet::default();
            every.extend(trees.trees.iter().flat_map(|t| t.skills.iter().copied()));
            every.extend(self.skills.iter().map(|x| x.0));
            for s in every {
                *bonus.entry(s).or_insert(0) += all;
            }
        }
        // `Skill_Mastery` ignores `IncrementAugmentedSkillLevel` (empty vtable slot).
        bonus.retain(|s, _| db.get_sym(s).is_none_or(|r| r.class != "Skill_Mastery"));
        SkillBook {
            skills: self.skills.clone(),
            inactive: self.inactive.clone(),
            dispelled: self.dispelled.clone(),
            bonus,
            locked: self.locked.clone(),
            unlock: self.unlock.clone(),
            gear_pet_mods: gear_pet_modifiers(db, items),
            item_grants: item_skill_grants(db, items),
            hands: worn_hands(db, items),
            ..Default::default()
        }
        .finish()
    }

    /// `Skill::GetCurrentLevel`: learned level + item bonuses, capped at the
    /// ultimate level (`skillUltimateLevel`, else `skillMaxLevel`); 0 while
    /// unlearned.
    pub fn effective_level(&self, db: &Database, skill: Sym) -> u32 {
        let base = self.level(skill);
        if base == 0 {
            return 0;
        }
        let bonus = self.bonus.get(&skill).copied().unwrap_or(0);
        if bonus == 0 {
            return base;
        }
        let cap = self.ultimate_level(db, skill);
        (base + bonus).min(cap.max(base))
    }

    /// `Skill::GetUltimateLevel`: `SkillProfile::LoadProfile` stores
    /// `max(skillUltimateLevel, skillMaxLevel)` of the skill's own record;
    /// u32::MAX when neither is set.
    pub(crate) fn ultimate_level(&self, db: &Database, skill: Sym) -> u32 {
        let own = db.get_sym(skill);
        let skill = skill.as_str();
        let both = |r: &Record| {
            r.i32("skillUltimateLevel")
                .unwrap_or(0)
                .max(r.i32("skillMaxLevel").unwrap_or(0))
        };
        let c = own.map_or(0, both);
        let c = if c > 0 {
            c
        } else {
            display_record_ref(db, skill).map_or(0, both)
        };
        if c > 0 { c as u32 } else { u32::MAX }
    }

    pub fn level(&self, skill: Sym) -> u32 {
        self.skills
            .iter()
            .find(|(s, _)| *s == skill)
            .map_or(0, |x| x.1)
    }

    fn set(&mut self, skill: Sym, level: u32) {
        match self.skills.iter_mut().find(|(s, _)| *s == skill) {
            Some(x) => x.1 = level,
            None => self.skills.push((skill, level)),
        }
        self.touched();
    }

    /// The skill window's f5 flag (`UISkillPane::GetRequirementFlags`): the dependency is unmet
    /// (`SkillProfile::GetSkillDependancies`: `skillDependancy` names; with `skillDependancyAll` any listed skill at level
    /// 0 fails it, else it fails only when none of them is learned; an empty list never fails). It also refuses the "+"
    /// click ([`Self::cannot_raise`]).
    pub(crate) fn dependency_unmet(&self, db: &Database, skill: Sym) -> bool {
        let (deps, all) = skill_dependencies(db, skill.as_str());
        let mut deps = deps.peekable();
        if deps.peek().is_none() {
            return false;
        }
        let learned = |d: &str| self.level(Sym::new(d)) > 0;
        if all {
            deps.any(|d| !learned(d))
        } else {
            !deps.any(learned)
        }
    }

    /// `skill`'s [`ExclusiveRank`]: the points spent, its tree's mastery enumeration, the item bonus levels.
    pub(crate) fn exclusive_rank(&self, trees: &SkillTrees, skill: Sym) -> ExclusiveRank {
        ExclusiveRank {
            level: self.level(skill),
            mastery: trees.mastery_enumeration(skill),
            augment: self.bonus.get(&skill).copied().unwrap_or(0),
        }
    }

    /// `UISkillPane::HasExclusiveConflict` (the skill window's f6 flag and the skill tooltip's reason `[6]`): when
    /// `skill` is `exclusiveSkill` (its profile's `IsExclusiveSkill`), the first other exclusive skill of the skill
    /// manager's
    /// active list (`SkillManager::GetActiveSkillList`; here a learned toggle that is on) that beats it as
    /// `ExclusiveSkillCheck` would ([`ExclusiveRank::beats`]: the higher level, on equal levels the higher mastery
    /// enumeration, both resolved, then the higher augmented level).
    pub(crate) fn exclusive_conflict(
        &self,
        db: &Database,
        trees: &SkillTrees,
        skill: Sym,
    ) -> Option<Sym> {
        let exclusive =
            |n: Sym| profile_record_ref(db, n.as_str()).is_some_and(|r| r.bool("exclusiveSkill"));
        if !exclusive(skill) {
            return None;
        }
        let mine = self.exclusive_rank(trees, skill);
        self.skills
            .iter()
            .find(|&&(n, lv)| {
                lv > 0
                    && n != skill
                    && !self.switched_off(n)
                    && db.get_sym(n).is_some_and(|r| is_toggle(r.class))
                    && exclusive(n)
                    && self.exclusive_rank(trees, n).beats(&mine)
            })
            .map(|&(n, _)| n)
    }

    pub fn dependency_or_exclusive_blocked(
        &self,
        db: &Database,
        trees: &SkillTrees,
        skill: Sym,
    ) -> bool {
        self.dependency_unmet(db, skill) || self.exclusive_conflict(db, trees, skill).is_some()
    }

    /// Why one more point cannot go into `skill` of `tree`, if it cannot: the skill window's flags f1..f6
    /// (`UISkillPane::GetRequirementFlags`; f0, no points left, is the caller's). Any of them disables the
    /// skill button, so an exclusive conflict refuses the point like an unmet dependency.
    /// `tree` is one of `trees`.
    pub fn cannot_raise(
        &self,
        db: &Database,
        trees: &SkillTrees,
        tree: &ClassTree,
        skill: Sym,
        player_level: i32,
    ) -> Option<&'static str> {
        let Some(idx) = tree.skills.iter().position(|s| *s == skill) else {
            return Some("not in this tree");
        };
        let Some(disp) = display_record_ref(db, skill.as_str()) else {
            return Some("unknown skill");
        };
        let max = disp.i32("skillMaxLevel").unwrap_or(1).max(1) as u32;
        if self.level(skill) >= max {
            return Some("at maximum level");
        }
        let mastery = tree.skills[0];
        if idx == 0 {
            // A new mastery needs a free mastery slot.
            if self.level(mastery) == 0 && trees.masteries(self) >= masteries_allowed(player_level)
            {
                return Some("no mastery slot");
            }
            return None;
        }
        if self.level(mastery) < trees.tier_requirement(db, skill) {
            return Some("mastery level too low");
        }
        // `IsBaseSkillEnabled`: one of its bases (every place the skill
        // appears in the tree adds one) has a level.
        let mut bases = tree.bases_of(skill).peekable();
        if bases.peek().is_some() && bases.all(|b| self.level(b) == 0) {
            return Some("needs the parent skill");
        }
        if self.dependency_unmet(db, skill) {
            return Some("needs a prerequisite skill");
        }
        if self.exclusive_conflict(db, trees, skill).is_some() {
            return Some("a more powerful exclusive skill is active");
        }
        None
    }

    pub fn lower(&mut self, skill: Sym, n: u32) {
        let l = self.level(skill);
        self.set(skill, l.saturating_sub(n));
    }

    /// Gives `n` levels back to `skill` without the raise rules (the undo of a refund,
    /// `Skill::IncrementSkillLevel`).
    pub fn restore(&mut self, skill: Sym, n: u32) {
        let l = self.level(skill);
        self.set(skill, l + n);
    }

    pub fn try_raise(
        &mut self,
        db: &Database,
        trees: &SkillTrees,
        tree: &ClassTree,
        skill: Sym,
        player_level: i32,
    ) -> Result<(), &'static str> {
        if let Some(why) = self.cannot_raise(db, trees, tree, skill, player_level) {
            return Err(why);
        }
        let l = self.level(skill);
        self.set(skill, l + 1);
        Ok(())
    }

    /// Learned skills that feed stats: (record, level index). Masteries,
    /// passives and toggled skills (`Skill_Buff{Self,Radius}Toggled` with
    /// their `buffSkillName` record, `Skill_OnHitAttackRadius`) while
    /// switched on contribute their per-level fields, and so do modifiers
    /// (`Skill_Modifier`) of those skills (parent = [`SkillTrees::parents`]).
    /// The toggles' `CollectPassiveCharAttributes`
    /// (`Skill_BuffSelfToggled`, `Skill_BuffRadius`,
    /// `Skill_BuffAttackRadiusToggled`) add the skill's and its
    /// modifiers' attributes only while its active flag is set; the save
    /// keeps that flag (`SkillActiveState` `skillActive` → `inactive`).
    ///
    /// A radius aura's own cost and the buff it emits are two stores of one
    /// profile: `Skill_BuffRadius::Load` builds the
    /// toggle's `SkillProfile` from its `buffSkillName` table, and its
    /// `CollectPassiveCharAttributes` adds only the profile's
    /// `CharAttributeStore_SkillPenalty` (`SkillProfile.penaltyStore`, [`PENALTY_FIELDS`]) and its
    /// modifiers' penalty stores (`AddModifierCharAttributes(.., 0, 1)`); the
    /// rest (`CharAttributeStore_Skill`, `SkillProfile.skillStore`) reaches characters only as the
    /// `SkillBuff` the aura puts on them (`SkillBuff::
    /// CollectPassiveCharAttributes`: the skill store and the modifiers'
    /// skill stores, never the reserve), the caster included only for a non-debuff
    /// aura. So a debuff aura (`debufSkill` buff record)
    /// costs its caster the reserve and nothing else; a buff aura's caster
    /// gets both halves = the whole record. `Skill_BuffSelfToggled`
    /// adds both stores and its modifiers' both: the whole
    /// record too.
    ///
    /// `replaced`: the buff names of the player's own radius auras that another caster's stronger `SkillBuff` of
    /// that name replaced on the player (`CreateUpdateSkillBuff`: one buff per name per holder). Such an aura
    /// keeps its own penalty store (the toggle's cost) but not its `SkillBuff` half: the buff record and its
    /// modifiers' skill stores, which the stronger buff supplies instead.
    pub fn stat_sources<'a>(
        &self,
        db: &'a Database,
        trees: &SkillTrees,
        replaced: &[Sym],
    ) -> Vec<(Cow<'a, Record>, usize)> {
        let gone = |r: &Record| {
            !replaced.is_empty()
                && matches!(r.class, "Skill_BuffRadius" | "Skill_BuffRadiusToggled")
                && profile_name(r).is_some_and(|b| replaced.iter().any(|x| x.as_str() == b))
        };
        let parent = &trees.parents;
        self.skills
            .iter()
            .filter(|(_, l)| *l > 0)
            .filter_map(|&(s, _)| {
                // A toggle switched off gives nothing, nor do its modifiers.
                let p = parent.get(&s).copied();
                if self.switched_off(s) || p.is_some_and(|p| self.switched_off(p)) {
                    return None;
                }
                let r = db.get_sym(s)?;
                let modifier = is_skill_modifier_class(r.class);
                let pr = p.filter(|_| modifier).and_then(|p| db.get_sym(p));
                let stat = STAT.contains(&r.class)
                    || pr.as_ref().is_some_and(|pr| {
                        p.is_some_and(|p| self.level(p) > 0) && STAT.contains(&pr.class)
                    });
                if !stat {
                    return None;
                }
                // A passive, a mastery bar and a modifier collect only while `Skill::IsSkillEnabled`: the
                // availability `Skill::SetAvailability` leaves (the worn weapons qualify,
                // `QualifyingWeapon` / `QualifyingHandState`). A toggle's gate is its on flag, which the
                // weapons clear (`Skill_BuffSelfToggled::Update`).
                let (hand_r, hand_l) = self.hands;
                let unavailable = |r: &Record| {
                    enabled_gated(r.class)
                        && !crate::weapon_pool::qualifies(r, None, hand_r, hand_l)
                };
                if unavailable(r) || pr.as_ref().is_some_and(|pr| unavailable(pr)) {
                    return None;
                }
                // A debuff aura's modifier: only its penalty store; so is a replaced aura's.
                let r = if pr
                    .as_ref()
                    .is_some_and(|pr| is_debuff_aura(db, pr) || gone(pr))
                {
                    penalty_only(r)
                } else {
                    Cow::Borrowed(r)
                };
                // `Skill_OnHitAttackRadius` leaves the offensive collectors out (see [`without_offense`]).
                let r = if r.class == "Skill_OnHitAttackRadius"
                    || pr
                        .as_ref()
                        .is_some_and(|pr| pr.class == "Skill_OnHitAttackRadius")
                {
                    without_offense(&r)
                } else {
                    r
                };
                Some((r, (self.effective_level(db, s) - 1) as usize))
            })
            // Toggled auras keep their effect in a linked buff record.
            .flat_map(|(r, li)| {
                let keep_penalty = is_debuff_aura(db, &r) || gone(&r);
                let buff = r
                    .class
                    .ends_with("Toggled")
                    .then(|| profile_name(&r).and_then(|b| db.get(b)))
                    .flatten();
                let buff = buff.map(|b| {
                    if keep_penalty {
                        penalty_only(b)
                    } else {
                        Cow::Borrowed(b)
                    }
                });
                core::iter::once((r, li)).chain(buff.map(|b| (b, li)))
            })
            .collect()
    }
}

/// What a `Skill_WeaponPool_ChargedScaling` (Savagery, Righteous Fervor, item skills) adds to its character
/// while it has charges: `Skill_WeaponPool_ChargedScaling::CollectPassive*` run only while charged
/// (`Skill_WeaponPool_ChargedScaling.charges` > 0; `Skill.unlockLevel` is a potion container's unlock level, 0
/// here) and add the record's character, skill, offensive modifier, retaliation, defense and racial attributes at
/// the skill's
/// level with its modifiers' (`AddModifier*`), not its offensive damage (no `CollectPassiveOffensiveDamage`
/// override); `CollectPassiveOffensiveModifierAttributes` sets the accumulator's
/// `IgnoreDamageMultiplier` around the modifiers' part, so a modifier's `offensiveDamageMultModifier`
/// (Savagery's transmuter) counts only in the skill's own attack. Returns the records filtered so (own record
/// first, at `li`), and the offensive modifier fields' values they add (the skill's own attack leaves those
/// out, [`crate::actor::Attacker::without_skill`]). The filtered records are memoised per source record
/// ([`Variants`]).
pub fn charged_scaling_passive(
    rec: &Record,
    li: usize,
    mods: &[(&Record, usize)],
) -> (Vec<(Cow<'static, Record>, usize)>, crate::stat_map::Stats) {
    let mut out = Vec::with_capacity(1 + mods.len());
    let mut offensive = crate::stat_map::Stats::default();
    let mut push = |r: &Record, l: usize, own: bool| {
        charged_variant(r, own, |kept, fields| {
            for &k in fields {
                let v = crate::stats::level_value(&kept, k.as_str(), l).unwrap_or(0.0);
                crate::stat_map::StatsExt::add(&mut offensive, k, v);
            }
            out.push((kept, l));
        });
    };
    push(rec, li, true);
    for &(m, l) in mods {
        push(m, l, false);
    }
    (out, offensive)
}

/// The filtered copies of one skill record, each made on first use and slotted ([`Record::derive`]), so the
/// contribution and level caches keyed by slot hit on them.
#[derive(Default)]
struct Variants {
    penalty: anvil_platform::sync::Once<Record>,
    no_offense: anvil_platform::sync::Once<Record>,
    /// [`charged_scaling_passive`]'s own record and modifier copies.
    charged: [anvil_platform::sync::Once<(Record, Vec<Sym>)>; 2],
}

static VARIANTS: Side<Box<Variants>> = Side::new();

/// The memoised variant `pick`ed of `r`; a record without a slot has its filtered copy made for the call.
fn variant(
    r: &Record,
    pick: fn(&Variants) -> &anvil_platform::sync::Once<Record>,
    make: fn(&Record) -> Record,
) -> Cow<'static, Record> {
    match VARIANTS.get(r, Default::default) {
        Some(v) => Cow::Borrowed(pick(v).call_once(|| make(r))),
        None => Cow::Owned(make(r)),
    }
}

/// Hands `f` [`charged_scaling_passive`]'s kept record of `r` (the own one also keeps `offensiveDamageMultModifier`)
/// and its offensive modifier fields.
fn charged_variant<T>(
    r: &Record,
    own: bool,
    f: impl FnOnce(Cow<'static, Record>, &[Sym]) -> T,
) -> T {
    use crate::attributes::{AttrFamily as F, lookup};
    let make = |r: &Record| {
        let fields = r
            .fields()
            .iter()
            .filter(|(k, _)| {
                let fam = lookup(k).map(|d| d.family);
                !matches!(
                    fam,
                    Some(
                        F::Offense
                            | F::OffenseBase
                            | F::OffenseDuration
                            | F::OffenseCrowdControl
                            | F::WeaponBase
                    )
                ) && *k != "weaponDamagePct"
                    && (own || *k != "offensiveDamageMultModifier")
            })
            .cloned()
            .collect();
        let rec = r.derive(fields);
        let offensive = rec
            .fields()
            .iter()
            .filter(|(k, _)| {
                matches!(
                    lookup(k).map(|d| d.family),
                    Some(F::OffenseModifier | F::OffenseDurationModifier)
                ) || *k == "offensiveDamageMultModifier"
            })
            .map(|(k, _)| Sym::new(k))
            .collect();
        (rec, offensive)
    };
    match VARIANTS.get(r, Default::default) {
        Some(v) => {
            let (rec, offensive) = v.charged[!own as usize].call_once(|| make(r));
            f(Cow::Borrowed(rec), offensive)
        }
        None => {
            let (rec, offensive) = make(r);
            f(Cow::Owned(rec), &offensive)
        }
    }
}

impl SkillBook {
    /// Learned modifiers of `skill` with their effective level indices (parent =
    /// [`SkillTrees::parent`] with the potion trees'). Call on a book with item bonuses.
    pub fn modifiers_of(&self, db: &Database, trees: &SkillTrees, skill: Sym) -> Vec<(Sym, usize)> {
        self.skills
            .iter()
            .filter(|&&(s, l)| l > 0 && trees.parent(s, true) == Some(skill))
            .map(|&(s, _)| (s, self.effective_level(db, s).max(1) as usize - 1))
            .collect()
    }

    /// The special animation a cast of `skill` plays
    /// (`Skill::StartSpecialAnimation`): the first learned
    /// modifier of it that names one (`skillSpecialAnimationName`), else the
    /// skill's own. Modifiers = [`SkillTrees::parents`].
    pub fn special_animation(
        &self,
        db: &Database,
        trees: &SkillTrees,
        skill: Sym,
    ) -> Option<&'static str> {
        let name = |r: &Record| r.str("skillSpecialAnimationName");
        self.skills
            .iter()
            .filter(|&&(s, l)| l > 0 && trees.parent(s, false) == Some(skill))
            .find_map(|&(s, _)| db.get_sym(s).and_then(name))
            .or_else(|| db.get_sym(skill).and_then(name))
    }
}

/// `CharAttributeStore_SkillPenalty` (`SkillProfile.penaltyStore`): the cost fields a
/// skill keeps on its caster, the energy reserve (`CharAttributeStore_SkillPenalty::Load`
/// reads exactly these two). `CharAttributeStore_Skill` (`SkillProfile.skillStore`,
/// what a `SkillBuff` gives) reads none of the `characterManaLimitReserve…`
/// fields.
pub(crate) const PENALTY_FIELDS: [&str; 2] = [
    "characterManaLimitReserve",
    "characterManaLimitReserveModifier",
];

/// The record with only its [`PENALTY_FIELDS`] (and its class / template), memoised ([`Variants`]).
pub fn penalty_only(r: &Record) -> Cow<'static, Record> {
    variant(
        r,
        |v| &v.penalty,
        |r| {
            let fields = r
                .fields()
                .iter()
                .filter(|(k, _)| {
                    PENALTY_FIELDS.iter().any(|f| k.eq_ignore_ascii_case(f))
                        || k.eq_ignore_ascii_case("Class")
                        || k.eq_ignore_ascii_case("templateName")
                })
                .cloned()
                .collect();
            r.derive(fields)
        },
    )
}

/// What `Skill_OnHitAttackRadius` adds to its character while on: its vtable's passive collectors are
/// `CollectPassiveCharAttributes` (skill and penalty stores), `CollectPassiveSkillAttributes`, the retaliation,
/// retaliation modifier, defense and racial bonus defense ones, each with its modifiers' (`AddModifier*`); the
/// offensive damage, offensive modifier, conversion and racial bonus damage slots are the empty `Skill` ones. Its
/// `offensive*` fields (Vindictive Flame's fire / physical hit, stun) are the radius attack it casts on a hit
/// (`Skill_OnHitAttackRadius::OnHitActivation`), never the character's damage rows. The record without them,
/// memoised ([`Variants`]).
pub fn without_offense(r: &Record) -> Cow<'static, Record> {
    variant(
        r,
        |v| &v.no_offense,
        |r| {
            let fields = r
                .fields()
                .iter()
                .filter(|(k, _)| {
                    !(k.starts_with("offensive")
                        || k.starts_with("conversion")
                        || k.eq_ignore_ascii_case("weaponDamagePct")
                        || k.eq_ignore_ascii_case("racialBonusPercentDamage")
                        || k.eq_ignore_ascii_case("racialBonusAbsoluteDamage"))
                })
                .cloned()
                .collect();
            r.derive(fields)
        },
    )
}

/// A radius-buff skill whose buff record sets `debufSkill` (the flag
/// `Skill_BuffRadius::Load` reads from the buff's table into `Skill_BuffRadius.debuff`).
pub fn is_debuff_aura(db: &Database, r: &Record) -> bool {
    matches!(r.class, "Skill_BuffRadius" | "Skill_BuffRadiusToggled")
        && profile_name(r)
            .and_then(|b| db.get(b))
            .is_some_and(|b| b.bool("debufSkill"))
}

/// Dual-wield weapon mask of the character's skills, `(record, level)` of every skill list (learned,
/// item-granted, form-granted). `SkillManager::Update` ORs `Skill::GetQualifyingDualWeapons` of every
/// skill whose current level is not 0 (flags: [`crate::weapon_pool::DUAL_WIELD_FLAGS`]; a modifier is a learned skill of its
/// own here).
pub fn dual_mask(db: &Database, skills: impl IntoIterator<Item = (Sym, u32)>) -> u32 {
    let mut m = 0;
    for (s, l) in skills {
        if l == 0 {
            continue;
        }
        let Some(r) = db.get_sym(s) else {
            continue;
        };
        m |= crate::weapon_pool::dual_bits(r);
    }
    m
}
