//! Racial bonuses: % damage against, and % damage reduction from, characters of
//! a race (`racialBonusRace`, `racialBonusPercentDamage` /
//! `racialBonusAbsoluteDamage` / `racialBonusPercentDefense` /
//! `racialBonusAbsoluteDefense`, loaded by `RacialBonus::Load`).
//!
//! (Game.dll):
//! - A character's race is its record's `characterRacialProfile` list
//!   (`Character::Load`, read back by `Character::GetRacialProfile`); the player's pc record has
//!   one too (`Race009`, human). Races compare case-insensitively
//!   (`Game::ShareAnyName` → `Game::CompareNoCase`): a bonus applies when any of its races is
//!   one of the other character's.
//! - Attacker side, `Skill::CollectCombatParameters`: with a
//!   `Character` target, the attacking skill's own bonus at its level plus its
//!   modifiers' (`CollectLocalRacialBonusDamage` → `RacialBonus::GetValueAtLevel` /
//!   `AddModifierRacialBonusDamage`), then, unless the skill has
//!   `excludeRacialDamage` (`SkillProfile::IncludeRacialDamage`),
//!   `Character::ContributeRacialBonusDamage`: every worn
//!   non-weapon item and the attack's weapons (`Item::ContributeRacialBonusDamage`), and the
//!   skill manager's skills (`SkillManager::ContributeRacialBonusDamage`
//!   → `CollectPassiveRacialBonusDamage`: passives while enabled,
//!   toggles while on, buffs on the character, each with its modifiers, at
//!   their level). Everything adds up. The % total scales the attack:
//!   `DamageScaleInfo.scale` = (that scale, or 100 when unset) + %, which every
//!   damage attribute's `Process` multiplies in after the % modifiers
//!   ([`crate::combat::DamageScale`]), for the retaliation part of the attack
//!   too. The absolute total goes to `ParametersCombat.racialBonusAbsoluteDamage`: once
//!   the attack's damage is executed, `TakeAttack` applies it to the defender as one more
//!   damage (`CombatManager::ApplyDamage` with attribute type 0, so past the defenses and
//!   resistances but through the racial defense pool and the damage-absorbing buffs that list no type),
//!   and tallies it in the play stats ([`crate::combat::Attack::racial_damage`]).
//! - Defender side, `CombatManager::TakeAttack`:
//!   `CombatManager.racialBonusPercentDefense` is cleared for every attack, then `Character::
//!   ContributeRacialBonusDefense` adds the defender's equipped
//!   items' (every slot) and skills' bonuses against the attacker's races. After
//!   the shield block the % (`racialBonusPercentDefense`) cuts the absolute damages only
//!   (`ReduceAbsoluteDamage`: non-physical hits, leech, % current life, disruption; the physical,
//!   duration and crowd-control classes inherit an empty one; [`crate::combat::Damage::reduce_absolute`]);
//!   the absolute (`CombatManager.racialBonusAbsoluteDefense`) is a pool refilled by each
//!   `CombatManager::TakeAttack` that `CombatManager::ApplyDamage` soaks before the damage-absorbing buffs,
//!   from the hit and from every later DoT tick and direct damage until the next attack
//!   ([`crate::combat::Defender::racial_defense`], `HitResult::racial_left`).
//!   The game reads all four fields, so mods may set the absolute ones (no stock record does for defense).
//! - Items (`ItemEquipment::InitializeItem` → `CreateItemRacialBonus`): the
//!   prefix, suffix, modifier and base records, one entry per race
//!   (`RacialBonus::SplitRaces` splits a record's race list, `RacialBonus::Merge` merges an entry
//!   into an existing one of the same race), each at its first value
//!   (`ItemEquipment::ContributeRacialBonusDamage`); a monster
//!   with two races listed by one item record gets the bonus twice. The
//!   inserted component (`ItemRelic`) and augment (`ItemEnchantment`) add theirs
//!   as one entry (their race list unsplit).
//!
//! The attack's weapons are the ids the skill's `GetWeaponIdsForCallback` hands to `CollectCombatParameters`
//! (`Player::GetWeaponIdsForCallback`): every worn item that is not a `Weapon` class counts always
//! (`EquipManager::GetAllNonWeapons`); a right-hand hit adds the right weapon and an offhand armor (shield, focus), a
//! left-hand hit only the left weapon (the player's list is partitioned by hand: [`crate::actor::Profile::racial_hands`]).
//! The ascendant affix
//! (`ItemEquipment::AddAscendantBonus`, the item's third contributor) counts with the item; components and
//! augments at their first value.
//! PORT: the other callbacks (both ids, e.g. a spell's cast event) are not told apart from a right-hand hit. `PetPlayerScaling` pets attack with their owner's
//! bonuses.
use crate::prelude::*;
use crate::stats::level_value;
use anvil_platform::slice::SliceExt;
use gd_formats::arz::{Record, Side};
use gd_formats::name::Name;
use gd_formats::save::item::Item;
use gd_formats::sym::Sym;
use gd_formats::vfs::Database;

#[derive(Clone, Default, PartialEq)]
pub struct RacialBonus {
    pub races: Vec<Sym>,
    /// `racialBonusPercentDamage` (%).
    pub damage_pct: f32,
    /// `racialBonusPercentDefense` (%).
    pub defense_pct: f32,
    /// `racialBonusAbsoluteDamage`: flat damage dealt on a hit.
    pub damage_abs: f32,
    /// `racialBonusAbsoluteDefense`: flat damage soaked per attack.
    pub defense_abs: f32,
}

impl RacialBonus {
    /// A record's bonus at a level index (`RacialBonus::GetValueAtLevel`: the value at
    /// min(level, count) − 1). `None` without races or values.
    pub fn from_record(rec: &Record, level_index: usize) -> Option<Self> {
        static BONUS_RACES: Side<Vec<Sym>> = Side::new();
        let races = BONUS_RACES.get_or_fresh(rec, || {
            rec.strs_iter("racialBonusRace").map(Sym::new).collect()
        });
        if races.is_empty() {
            return None;
        }
        let v = |k: &str| level_value(rec, k, level_index).unwrap_or(0.0);
        let b = Self {
            races: races.to_vec(),
            damage_pct: v("racialBonusPercentDamage"),
            defense_pct: v("racialBonusPercentDefense"),
            damage_abs: v("racialBonusAbsoluteDamage"),
            defense_abs: v("racialBonusAbsoluteDefense"),
        };
        (b.damage_pct != 0.0 || b.defense_pct != 0.0 || b.damage_abs != 0.0 || b.defense_abs != 0.0)
            .then_some(b)
    }

    /// The entry applies to a character of these races.
    pub fn matches(&self, races: &[Sym]) -> bool {
        self.races.iter().any(|r| races.contains(r))
    }

    /// One entry per race (`CreateItemRacialBonus`).
    fn split(self) -> Vec<Self> {
        let Self {
            races,
            damage_pct,
            defense_pct,
            damage_abs,
            defense_abs,
        } = self;
        races
            .into_iter()
            .map(|r| Self {
                races: vec![r],
                damage_pct,
                defense_pct,
                damage_abs,
                defense_abs,
            })
            .collect()
    }
}

/// `characterRacialProfile`, interned once per record.
pub(crate) fn races_of(rec: &Record) -> Vec<Sym> {
    static PROFILES: Side<Vec<Sym>> = Side::new();
    PROFILES
        .get_or_fresh(rec, || {
            rec.strs_iter("characterRacialProfile")
                .map(Sym::new)
                .collect()
        })
        .to_vec()
}

/// The bonuses of skill records at their level index (passives, toggles,
/// buffs and their modifiers: the profile's skill sources).
pub(crate) fn of_skills<'a>(
    skills: impl IntoIterator<Item = (&'a Record, usize)>,
) -> Vec<RacialBonus> {
    skills
        .into_iter()
        .filter_map(|(r, li)| RacialBonus::from_record(r, li))
        .collect()
}

/// A worn item's bonuses (base, affixes, component, augment), summed once per resolved item
/// ([`crate::actor::ItemSums`]).
pub(crate) fn of_item(db: &Database, item: &Item) -> Vec<RacialBonus> {
    let mut out = Vec::new();
    let get = |n: Name| {
        if n.is_empty() {
            None
        } else {
            db.get_sym(n.sym())
        }
    };
    for name in [
        item.prefix_name,
        item.suffix_name,
        item.modifier_name,
        item.base_name,
        item.ascendant_name,
    ] {
        if let Some(b) = get(name).and_then(|r| RacialBonus::from_record(r, 0)) {
            out.extend(b.split());
        }
    }
    for name in [item.relic_name, item.augment_name] {
        out.extend(get(name).and_then(|r| RacialBonus::from_record(r, 0)));
    }
    out
}

/// `[%, absolute]` damage of the matching entries against `target`.
pub(crate) fn damage_against<'a>(
    bonuses: impl IntoIterator<Item = &'a RacialBonus>,
    target: &[Sym],
) -> [f32; 2] {
    bonuses
        .into_iter()
        .filter(|b| b.matches(target))
        .fold([0.0; 2], |p, b| [p[0] + b.damage_pct, p[1] + b.damage_abs])
}

/// `[%, absolute]` defense of the matching entries against `attacker`.
pub(crate) fn defense_against<'a>(
    bonuses: impl IntoIterator<Item = &'a RacialBonus>,
    attacker: &[Sym],
) -> [f32; 2] {
    bonuses
        .into_iter()
        .filter(|b| b.matches(attacker))
        .fold([0.0; 2], |p, b| {
            [p[0] + b.defense_pct, p[1] + b.defense_abs]
        })
}
