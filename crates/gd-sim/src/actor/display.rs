//! What the character sheet, the skill tooltips and the attack rollovers show
//! of a profile's attacks: [`collect_damage`] on the display accumulator (no
//! rolls; a chance weighs its attribute).
//!
//! A dual wielder's two hands: `Player::CalculateSkillDps` fills one accumulator per hand (the character's armour,
//! skill and misc flat damage plus that hand's weapon) and then calls `CombatAttributeAccumulator::FilterSameSource`
//! on the off-hand's. Only `CombatAttributeDurDamage` answers its `FilterForSameSource` (the base class is an empty
//! stub), so the character's flat hits stay in both hands (the Weapon Damage row of a dual wielder's off-hand holds
//! them too); only a damage over time the main hand already has (same type, base duration and source) is dropped
//! from the off-hand. [`filter_same_source`].
use super::*;

/// One damage attribute of the sheet's accumulator: (kind, type, min, max,
/// base duration, source key); kind 0 hit, 1 weapon, 2 damage over time; the source key
/// ([`combat::DotDamage::source`]) is 0 but for a damage over time.
pub type Shown = (u8, CombatType, f32, f32, f32, u64);

/// `CombatAttributeAccumulator::FilterSameSource`: the off-hand accumulator drops each damage-over-time attribute
/// the main hand's already holds and the main hand's attribute takes the larger min / max
/// (`CombatAttributeDurDamage::FilterForSameSource`: same type, a non-zero base duration the same, same source
/// owner). Every other attribute class answers "no" (the base `FilterForSameSource` is a stub), so a hit or
/// weapon attribute both hands hold, the character's flat damage among them, stays in both accumulators.
fn filter_same_source(main: &mut [Shown], off: &mut Vec<Shown>) {
    off.retain(|s| {
        if s.0 != 2 || s.4 == 0.0 {
            return true;
        }
        match main
            .iter_mut()
            .find(|m| m.0 == 2 && m.1 == s.1 && m.4 == s.4 && m.5 == s.5)
        {
            Some(m) => {
                m.2 = m.2.max(s.2);
                m.3 = m.3.max(s.3);
                false
            }
            None => true,
        }
    });
}

/// Whether a duration attribute counts in `CombatAttributeAccumulator::GetMinMaxDamage`: only the
/// `CombatAttributeDurDamage` / `CombatAttributeDurDamageElemental` ones (the `DamageAttributeDur_*` of the damage
/// types, bleeding, trauma and life / mana leech) add their per-second min / max, mana leech excepted (type 21). The
/// fixed-duration debuffs (`DamageAttributeDurFixed`: slows, resistance / damage / OA / DA reductions, fumbles)
/// create a `CombatAttributeDurFixedDamage`, whose `GetMinMaxDamage` is an empty stub, so they count nothing.
#[inline]
fn counts_in_min_max(ty: CombatType) -> bool {
    is_dot_damage(ty) || ty == CombatType::LifeLeech
}

fn shown_damage(rules: &Rules, atk: Attacker<'_>, skill: &Option<SkillUse>) -> Vec<Shown> {
    let mut rng = Rng(0);
    let (damage, _, _) = collect_damage(
        rules,
        atk,
        skill,
        &mut rng,
        &Debuffs::default(),
        true,
        false,
        0.0,
    );
    let mut v = Vec::new();
    for d in &damage {
        match d {
            combat::Damage::Weapon(w) => v.push((
                1,
                CombatType::PhysicalPierce,
                w.physical[1] + w.pierce[1],
                w.physical[2] + w.pierce[2],
                0.0,
                0,
            )),
            combat::Damage::Hit(h) if is_dot_damage(h.ty) => {
                v.push((0, h.ty, h.min, h.max, 0.0, 0))
            }
            combat::Damage::Dot(x) if counts_in_min_max(x.ty) => {
                v.push((2, x.ty, x.dps[1], x.dps[2], x.base_duration, x.source))
            }
            _ => {}
        }
    }
    v
}

/// The character's own damage attributes as the sheet's page II rows read them (`Player::CalculateDamageValues(true)`,
/// then `CollectDamageValues` with the "include" flag): the weapon's physical and pierce parts as type 2 / 4 hits,
/// typed hits, life leech and % current life, DoTs per second with their base duration.
pub fn sheet_damage<'a>(rules: &Rules, atk: impl Into<Attacker<'a>>) -> Vec<Shown> {
    let mut rng = Rng(0);
    let (damage, _, _) = collect_damage(
        rules,
        atk.into(),
        &None,
        &mut rng,
        &Debuffs::default(),
        true,
        false,
        0.0,
    );
    let mut v = Vec::new();
    for d in &damage {
        match d {
            combat::Damage::Weapon(w) => {
                v.push((
                    1,
                    CombatType::Physical,
                    w.physical[1],
                    w.physical[2],
                    0.0,
                    0,
                ));
                v.push((1, CombatType::Pierce, w.pierce[1], w.pierce[2], 0.0, 0));
            }
            combat::Damage::Hit(h) => v.push((0, h.ty, h.min, h.max, 0.0, 0)),
            combat::Damage::Dot(x) => {
                v.push((2, x.ty, x.dps[1], x.dps[2], x.base_duration, x.source))
            }
            combat::Damage::LifeLeech { min, max, .. } => {
                v.push((0, CombatType::LifeLeech, *min, *max, 0.0, 0))
            }
            combat::Damage::PercentCurrentLife { min, max, .. } => {
                v.push((0, CombatType::PercentCurrentLife, *min, *max, 0.0, 0))
            }
            combat::Damage::Reflex { .. } => {}
        }
    }
    v
}

/// The damage one attack shows on the character sheet: `(min, max)` summed over damage attributes after the
/// modifiers, conversions and attribute scaling (`Player::CalculateSkillDps`, then
/// `CombatAttributeAccumulator::GetMinMaxDamage`), rolling nothing against chances. Duration attributes add their
/// per-second min / max but mana leech and the fixed-duration debuffs ([`counts_in_min_max`]); the instant mana
/// burn, disruption, life leech, % current life and reflexes count nothing.
pub fn display_damage(rules: &Rules, atk: &Profile, skill: &Option<SkillUse>) -> (f32, f32) {
    shown_damage(rules, atk.into(), skill)
        .iter()
        .fold((0.0, 0.0), |(a, b), s| (a + s.2, b + s.3))
}

/// The damage lines a skill's own attributes show in its tooltip (`DamageAttributeStore::ProcessText`), with the
/// player's `offensive*Modifier` totals and attribute scaling. PORT: the player's own flat damage (gear, weapon) is
/// taken out of the profile here. No character conversions apply, the skill's own only at ≥ 100 %
/// (`ConvertCombatAttributeForDisplay`).
/// Returns (kind: 0 hit / 2 damage over time, type, min, max).
pub fn skill_tooltip_damage(
    rules: &Rules,
    atk: &Profile,
    skill: SkillUse,
) -> Vec<(u8, CombatType, f32, f32)> {
    use crate::attributes::{AttrFamily as F, lookup};
    let mut p = atk.clone();
    p.physical = (0.0, 0.0);
    p.dual = None;
    let flat = |k: &Sym, _: &mut f32| {
        let key = k.as_str();
        let field = key.split_once('@').map_or(key, |(f, _)| f);
        !lookup(field).is_some_and(|d| {
            matches!(d.family, F::OffenseBase | F::Offense | F::OffenseDuration)
                && [d.min, d.max, d.chance, d.duration_min, d.duration_max]
                    .iter()
                    .flatten()
                    .any(|f| f.eq_ignore_ascii_case(field))
        })
    };
    p.totals.retain(flat);
    p.dot_sources.clear();
    for g in &mut p.global_groups {
        g.all.iter_mut().for_each(|a| a.retain(flat));
        g.one_of.iter_mut().for_each(|m| m.1.retain(flat));
    }
    // The clone shares the live profile's memoized cache; this filtered copy
    // needs its own (or it would read, or fill in, the unfiltered one).
    p.combat_cache = Arc::new(Once::new());
    let mut rng = Rng(0);
    let (damage, _, _) = collect_damage(
        rules,
        (&p).into(),
        &Some(skill),
        &mut rng,
        &Debuffs::default(),
        true,
        true,
        0.0,
    );
    damage
        .iter()
        .filter_map(|d| match d {
            combat::Damage::Hit(h) if is_dot_damage(h.ty) => Some((0, h.ty, h.min, h.max)),
            combat::Damage::Dot(x) if is_dot_damage(x.ty) => Some((2, x.ty, x.dps[1], x.dps[2])),
            _ => None,
        })
        .collect()
}

/// The numbers of a skill's "N% Retaliation Damage (a - b)" line (`Skill::CollectRetaliationDamage`): with
/// `retaliationDamagePct` > 0, the skill's own retaliation attributes plus the character's × that %, then the
/// retaliation modifiers, conversions (any %) and `ModifyDamage`; each bound `floor(x + 0.5)`. Not scaled by
/// attributes. Duration attributes add their per-second min / max as in [`display_damage`]
/// ([`counts_in_min_max`]).
pub fn display_retaliation(rules: &Rules, atk: &Profile, skill: &SkillUse) -> (f32, f32) {
    let pct = skill.retaliation_pct();
    if pct <= 0.0 {
        return (0.0, 0.0);
    }
    let get = |k: Sym| atk.totals.val(k) + skill.f(k);
    let mut rng = Rng(0);
    let own = skill.conversions();
    let mut ret = Vec::new();
    retaliation_damage(
        atk,
        Some(skill),
        get,
        pct * PCT,
        &mut rng,
        &[&own, &atk.conversions],
        &mut ret,
    );
    process_retaliation(
        &mut ret,
        &AttackerScaling {
            formulas: &rules.formulas,
            vars: CombatVars::default(),
        },
        &ReductionInfo::default(),
        DamageScale(0.0, 0.0),
    );
    let (mut lo, mut hi) = (0.0, 0.0);
    for d in &ret {
        match d {
            combat::Damage::Weapon(w) => {
                lo += w.physical[1] + w.pierce[1];
                hi += w.physical[2] + w.pierce[2];
            }
            combat::Damage::Hit(h) if is_dot_damage(h.ty) => {
                lo += h.min;
                hi += h.max;
            }
            combat::Damage::Dot(x) if counts_in_min_max(x.ty) => {
                lo += x.dps[1];
                hi += x.dps[2];
            }
            _ => {}
        }
    }
    ((lo + 0.5).floor(), (hi + 0.5).floor())
}

/// [`display_damage`] of a dual wielder's two accumulators: the second hand's drops the damage over time the first
/// already holds ([`filter_same_source`]).
pub fn display_damage_hands<'o>(
    rules: &Rules,
    main: &Profile,
    off: impl Into<Attacker<'o>>,
    skill: &Option<SkillUse>,
) -> ((f32, f32), (f32, f32)) {
    let mut a = shown_damage(rules, main.into(), skill);
    let mut b = shown_damage(rules, off.into(), skill);
    filter_same_source(&mut a, &mut b);
    let sum = |v: &[Shown]| v.iter().fold((0.0, 0.0), |(x, y), s| (x + s.2, y + s.3));
    (sum(&a), sum(&b))
}

/// The LMB / RMB rollover's damage lines of a skill (Grim Dawn.exe `SkillRollover::BuildDamageLines`): instant types
/// then durations; the right hand's types first, each combined with the left's same (type, kind): the hands' sums,
/// × 0.75 when the right holds damage of it (`SkillActivatedWeapon::CalculateDPS`, the skill's `CalculateDPS`
/// virtual that `BuildDamageLines` calls per line; the 0.75 is the one the DPS applies to two hands), then the left's
/// own; lines with a zero max are dropped. The weapon's damage counts as its physical and pierce parts. `off`: a
/// dual wielder's off-hand swing, filtered as in [`display_damage_hands`]. The order within a hand is
/// `CombatAttributeAccumulator::GetDamageTypes`' (sorted, de-duplicated `CombatAttributeType`s: [`CombatType`]'s
/// discriminants are the game's values), instant types then durations.
pub fn display_breakdown(
    rules: &Rules,
    main: &Profile,
    off: Option<Attacker<'_>>,
    skill: &Option<SkillUse>,
) -> Vec<(bool, CombatType, f32, f32)> {
    fn lines(shown: &[Shown]) -> Vec<(bool, CombatType, f32, f32)> {
        let mut out: Vec<(bool, CombatType, f32, f32)> = Vec::new();
        let mut add = |dot: bool, ty: CombatType, a: f32, b: f32| match out
            .iter_mut()
            .find(|l| l.0 == dot && l.1 == ty)
        {
            Some(l) => {
                l.2 += a;
                l.3 += b;
            }
            None => out.push((dot, ty, a, b)),
        };
        for s in shown {
            match s.0 {
                1 => {
                    add(false, CombatType::Physical, s.2, s.3);
                }
                2 => add(true, s.1, s.2, s.3),
                _ => add(false, s.1, s.2, s.3),
            }
        }
        out.sort_by_key(|l| (l.0, l.1));
        out
    }
    let mut a = shown_damage_split(rules, main.into(), skill);
    let mut own = off.map(|off| shown_damage_split(rules, off, skill));
    if let Some(own) = &mut own {
        filter_same_source(&mut a, own);
    }
    let right = lines(&a);
    let left = own.map(|own| lines(&own));
    let mut out = Vec::new();
    let mut left = left.unwrap_or_default();
    for (dot, ty, a, b) in right {
        let l = left
            .iter()
            .position(|l| l.0 == dot && l.1 == ty)
            .map(|i| left.remove(i));
        let (min, max) = match l {
            // `SkillActivatedWeapon::CalculateDPS` (the skill's `CalculateDPS` virtual, which `BuildDamageLines`
            // calls per line): the two hands' sums; with a matched left entry and a right max above 0, × 0.75.
            Some(l) if b > 0.0 => ((a + l.2) * 0.75, (b + l.3) * 0.75),
            Some(l) => (a + l.2, b + l.3),
            None => (a, b),
        };
        out.push((dot, ty, min, max));
    }
    out.extend(left);
    out.retain(|l| l.3 != 0.0);
    out
}

/// A rollover / sheet damage line: (duration, type, min, max).
pub type DamageLine = (bool, CombatType, f32, f32);

/// [`display_breakdown`] of a skill plus its secondary skills' damage (Grim Dawn.exe
/// `CharacterWindow::BuildSkillDamageRollover`, [`merge_secondary_lines`]). `secondaries`: the learned
/// `Skill::GetSecondarySkills` with a non-zero level, one use each, its record the secondary itself (not its
/// `buffSkillName`); they use the main hand only (`SkillSecondary`: no hand count).
pub fn display_breakdown_with_secondaries(
    rules: &Rules,
    main: &Profile,
    off: Option<Attacker<'_>>,
    skill: &Option<SkillUse>,
    secondaries: Vec<SkillUse>,
) -> Vec<DamageLine> {
    let mut out = display_breakdown(rules, main, off, skill);
    for s in secondaries {
        merge_secondary_lines(&mut out, display_breakdown(rules, main, None, &Some(s)));
    }
    out
}

/// The rollover's merge of a secondary skill's lines into the list
/// (`CharacterWindow::BuildSkillDamageRollover`): every list line adds the min / max of each
/// secondary line with its (duration, type) and drops it; what is left is
/// appended.
pub fn merge_secondary_lines(out: &mut Vec<DamageLine>, mut sec: Vec<DamageLine>) {
    for l in out.iter_mut() {
        sec.retain(|s| {
            let same = s.0 == l.0 && s.1 == l.1;
            if same {
                l.2 += s.2;
                l.3 += s.3;
            }
            !same
        });
    }
    out.extend(sec);
}

/// [`shown_damage`] with the weapon's damage as its physical (kind 1) and
/// pierce (kind 0) parts.
fn shown_damage_split(rules: &Rules, atk: Attacker<'_>, skill: &Option<SkillUse>) -> Vec<Shown> {
    let mut rng = Rng(0);
    let (damage, _, _) = collect_damage(
        rules,
        atk,
        skill,
        &mut rng,
        &Debuffs::default(),
        true,
        false,
        0.0,
    );
    let mut v = Vec::new();
    for d in &damage {
        match d {
            combat::Damage::Weapon(w) => {
                v.push((
                    1,
                    CombatType::Physical,
                    w.physical[1],
                    w.physical[2],
                    0.0,
                    0,
                ));
                v.push((0, CombatType::Pierce, w.pierce[1], w.pierce[2], 0.0, 0));
            }
            combat::Damage::Hit(h) if is_dot_damage(h.ty) => {
                v.push((0, h.ty, h.min, h.max, 0.0, 0))
            }
            combat::Damage::Dot(x) if is_dot_damage(x.ty) => {
                v.push((2, x.ty, x.dps[1], x.dps[2], x.base_duration, x.source))
            }
            _ => {}
        }
    }
    v
}
