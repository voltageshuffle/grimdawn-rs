//! Item sets (`records/items/lootsets/*.dbr`, class `ItemSet`). A set record
//! lists `setMembers`; its bonus fields are per-count arrays indexed like any
//! per-level attribute: `min(count - 1, len - 1)` (the level is
//! `Character::GetNumberOfItemsInSet`, `ItemEquipment::AttachItem`, and
//! attributes read index level − 1 clamped, `CharAttributeMod::
//! AddToAccumulator`; e.g. `offensivePhysicalModifier 0;50;50;50;50` =
//! bonus from 2 pieces).
//! Set bonuses feed the item-set pass of `CharacterBio::UpdateResources`
//! (`ContributeMiscCharAttributes`).
//!
//! A set's skills (Game.dll): the set record holds an
//! `ItemSkillAugment` (`ItemSet.skillAugment`, loaded like an item's, `ItemSkillAugment::Load`):
//! `augmentSkillName/Level{n}` (n = 1..6), `augmentMasteryName/Level{n}` (n = 1..3), the slots
//! `ItemSkillAugment::Load` reads,
//! `augmentAllLevel` (each per count, `ItemSkillAugment::ApplyAugments`), the granted
//! skill `itemSkillName` with `itemSkillLevel` (per count) and
//! `itemSkillAutoController`, and `itemSkillLevelEq` (the granted level;
//! evaluated once at load with the owner's variables, a parse failure or an
//! empty one = 1).
//! `ItemEquipment::AttachItem` / `DetachItem` run `ItemSet::
//! SkillAugmentInstall` / `SkillAugmentRemove`
//! with the new piece count: the previous count's skill bonuses come off
//! (`ItemSkillAugment::RemoveAugments`, `RemoveSkillLevelAugment`), the set's item skills go
//! (`SkillManager::RemoveItemSkills` with the set's id: an active one starts
//! its cooldown and stops), then the bonuses of the new count go on
//! (`ItemSkillAugment::ApplyAugments`) and `ItemSkillAugment::GrantItemSkills` grants the skill when
//! `itemSkillLevel[min(count − 1, len − 1)]` ≠ 0 (or the array is empty):
//! `SkillManager::AddItemSkills` with the set's id, so the skill is an item
//! skill like a worn item's.
//! PORT: an equation with variables takes the set record's `itemLevel` as
//! `itemLevel` (the set's variable table, `ItemSet.variableTable`, is not traced; no stock
//! set uses one).
use super::resolve::{Attr, ResolvedItem, Source, record_attrs_at};
use crate::equip::WORN_SLOTS;
use crate::prelude::*;
use anvil_platform::borrow::Cow;
use anvil_platform::collections::ArrayVec;
use anvil_platform::slice::SliceSort as _;
use gd_formats::arz::Record;
use gd_formats::save::item::Item;
use gd_formats::sym::Sym;
use gd_formats::vfs::{Database, normalized};

/// [`worn_sets`]: set record name and piece count, one per distinct set (at most one per worn item).
pub type WornSets = ArrayVec<(&'static str, u32), WORN_SLOTS>;

/// The sets of the worn items with their piece counts (distinct members,
/// `Character::GetNumberOfItemsInSet`): (set record name, count), in record order. A set
/// without a record is none.
pub fn worn_sets(db: &Database, items: &[Item]) -> WornSets {
    debug_assert!(items.len() <= WORN_SLOTS);
    count_members(
        items
            .iter()
            .filter_map(|it| {
                let set = db.get(db.get(&it.base_name)?.str("itemSetName")?)?;
                Some((set.name, normalized(&it.base_name)))
            })
            .collect(),
    )
}

/// Distinct members per set from (set, member base record) pairs, in set order.
fn count_members<S: Ord>(
    mut pairs: ArrayVec<(S, Cow<'_, str>), WORN_SLOTS>,
) -> ArrayVec<(S, u32), WORN_SLOTS> {
    // <= WORN_SLOTS (14) pairs.
    pairs.sort_small();
    // Dedup of the sorted pairs: the first of each run moves to the front.
    let mut kept = 0;
    for i in 0..pairs.len() {
        if i == 0 || pairs[i] != pairs[kept - 1] {
            pairs.swap(kept, i);
            kept += 1;
        }
    }
    pairs.truncate(kept);
    let mut out = ArrayVec::new();
    for (set, _) in pairs {
        match out.last_mut() {
            Some((s, n)) if *s == set => *n += 1,
            _ => out.push((set, 1)),
        }
    }
    out
}

#[derive(Clone, PartialEq)]
pub struct SetSkill {
    pub set: &'static str,
    pub skill: Sym,
    /// `itemSkillAutoController` (none: a hot slot / toggle skill).
    pub controller: Option<&'static str>,
    pub level: u32,
}

pub fn set_skills(db: &Database, items: &[Item]) -> Vec<SetSkill> {
    let mut out = Vec::new();
    for (set, n) in worn_sets(db, items) {
        let Some(rec) = db.get(set) else {
            continue;
        };
        let Some(skill) = rec.str("itemSkillName").filter(|s| !s.is_empty()) else {
            continue;
        };
        let gate = rec.f32s("itemSkillLevel");
        if !gate.is_empty() && gate[(n as usize - 1).min(gate.len() - 1)] == 0.0 {
            continue;
        }
        let item_level = rec.f32("itemLevel").unwrap_or(1.0);
        let level = rec
            .str("itemSkillLevelEq")
            .and_then(|s| {
                crate::stats::record_expr_slots(rec, "itemSkillLevelEq", s, &|v| {
                    v.eq_ignore_ascii_case("itemLevel").then_some(0)
                })
            })
            .map(|e| e.eval_slots(&[item_level]))
            .unwrap_or(1.0);
        out.push(SetSkill {
            set,
            skill: Sym::new(skill),
            controller: rec.str("itemSkillAutoController").filter(|s| !s.is_empty()),
            level: level.max(1.0) as u32,
        });
    }
    out
}

/// The `granted` skills ([`set_skills`]) whose set was worn `before` with another
/// count: `SkillAugmentInstall` / `SkillAugmentRemove` remove the set's item skills on
/// every count change from a non-zero one and `GrantItemSkills` grants them anew, so
/// an active one's cooldown starts and it stays off until its auto toggle.
pub fn regranted_set_skills(
    before: &[(&str, u32)],
    after: &[(&str, u32)],
    granted: &[SetSkill],
) -> Vec<Sym> {
    let count = |v: &[(&str, u32)], set: &str| v.iter().find(|x| x.0 == set).map_or(0, |x| x.1);
    granted
        .iter()
        .filter(|g| {
            let was = count(before, g.set);
            was > 0 && was != count(after, g.set)
        })
        .map(|g| g.skill)
        .collect()
}

/// The worn sets' skill bonuses at their piece counts (`augmentSkillLevel{n}`, n = 1..=6, /
/// `augmentMasteryLevel{n}`, n = 1..=3 — `ItemSkillAugment::Load`'s slots —, index
/// `min(count − 1, len − 1)`): (skill bonuses, mastery bonuses).
pub fn set_skill_bonuses(db: &Database, items: &[Item]) -> crate::skills::SkillBonuses {
    let (mut skills, mut masteries, mut all) = (Vec::new(), Vec::new(), 0);
    for (set, n) in worn_sets(db, items) {
        let Some(rec) = db.get(set) else {
            continue;
        };
        let li = n as usize - 1;
        all += crate::stats::level_value(rec, "augmentAllLevel", li)
            .unwrap_or(0.0)
            .max(0.0) as u32;
        for (keys, out) in [
            (&SKILL_KEYS[..], &mut skills),
            (&MASTERY_KEYS[..], &mut masteries),
        ] {
            for &(name, level) in keys {
                if let (Some(s), Some(l)) = (
                    rec.str(name).filter(|s| !s.is_empty()),
                    crate::stats::level_value(rec, level, li),
                ) && l > 0.0
                {
                    out.push((Sym::new(s), l as u32));
                }
            }
        }
    }
    (skills, masteries, all)
}

/// `ItemSkillAugment::Load`'s skill slots: (name, level) fields.
const SKILL_KEYS: [(&str, &str); 6] = [
    ("augmentSkillName1", "augmentSkillLevel1"),
    ("augmentSkillName2", "augmentSkillLevel2"),
    ("augmentSkillName3", "augmentSkillLevel3"),
    ("augmentSkillName4", "augmentSkillLevel4"),
    ("augmentSkillName5", "augmentSkillLevel5"),
    ("augmentSkillName6", "augmentSkillLevel6"),
];

/// Its mastery slots ([`crate::skills::MASTERY_SLOTS`]).
const MASTERY_KEYS: [(&str, &str); crate::skills::MASTERY_SLOTS] = [
    ("augmentMasteryName1", "augmentMasteryLevel1"),
    ("augmentMasteryName2", "augmentMasteryLevel2"),
    ("augmentMasteryName3", "augmentMasteryLevel3"),
];

/// Number of bonus tiers a set's tooltip lists: `setSize`, or the
/// `setMembers` count when it is 0 (`ItemSet::GetUIDisplayText`). Not the distinct
/// piece count: `setMembers` may list variants of one piece, each with its own
/// member line.
pub(crate) fn set_size(rec: &Record) -> usize {
    match rec.i32("setSize").unwrap_or(0) {
        n if n > 0 => n as usize,
        _ => rec.strs("setMembers").len(),
    }
}

#[derive(Clone, PartialEq)]
pub struct ActiveSet {
    pub record: &'static str,
    pub name_tag: &'static str,
    pub equipped: u32,
    pub bonus: Cow<'static, [Attr]>,
}

/// Set bonuses of the levels (piece counts − 1) below this are memoised per set record; a higher count is read
/// from the record each time.
const MEMO_LEVELS: usize = 16;

/// A set record's name and its non-zero bonus attributes per level, filled on first use.
struct SetBonuses {
    record: &'static str,
    name_tag: &'static str,
    levels: [anvil_platform::sync::Once<Vec<Attr>>; MEMO_LEVELS],
}

fn set_bonus(rec: &Record, level: usize) -> Vec<Attr> {
    record_attrs_at(rec, Source::Base, level)
        .into_iter()
        .filter(|a| a.values.iter().any(|(_, v)| *v != 0.0))
        .collect()
}

pub(crate) fn active_sets(
    db: &Database,
    equipped: &[&ResolvedItem],
) -> ArrayVec<ActiveSet, WORN_SLOTS> {
    debug_assert!(equipped.len() <= WORN_SLOTS);
    let pairs = equipped
        .iter()
        .filter_map(|it| {
            let set = it.item_set.filter(|s| !s.is_empty())?;
            Some((normalized(set), normalized(&it.item.base_name)))
        })
        .collect();
    static BONUSES: gd_formats::arz::Side<SetBonuses> = gd_formats::arz::Side::new();
    let mut out = ArrayVec::new();
    for (set, n) in count_members(pairs) {
        let Some(rec) = db.get(&set) else { continue };
        let level = (n as usize).saturating_sub(1);
        let make = || SetBonuses {
            record: Sym::new(&set).as_str(),
            name_tag: rec.str("setName").unwrap_or(""),
            levels: [const { anvil_platform::sync::Once::new() }; MEMO_LEVELS],
        };
        let Some(memo) = BONUSES.get(rec, make) else {
            out.push(ActiveSet {
                record: Sym::new(&set).as_str(),
                name_tag: rec.str("setName").unwrap_or(""),
                equipped: n,
                bonus: Cow::Owned(set_bonus(rec, level)),
            });
            continue;
        };
        let bonus = match memo.levels.get(level) {
            Some(cell) => Cow::Borrowed(&**cell.call_once(|| set_bonus(rec, level))),
            None => Cow::Owned(set_bonus(rec, level)),
        };
        out.push(ActiveSet {
            record: memo.record,
            name_tag: memo.name_tag,
            equipped: n,
            bonus,
        });
    }
    out
}
