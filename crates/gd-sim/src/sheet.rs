//! The character window's numbers (stats tab and the page II / III lists),
//! as the strings the exe stores per field.
//! Values of the page II / III lists (`tab2ListBox`, `tab3ListBox`), from
//! `CharacterWindow::UpdatePage2` / `CharacterWindow::UpdatePage3`.
//! Every row comes from the source the combat uses:
//! - damage rows: `Player::CalculateDamageValues(true)` +
//!   `CollectDamageValues(type, duration)` = [`actor::sheet_damage`] (the
//!   character's own damage through the combat's accumulator: modifiers,
//!   conversions, attribute scaling), summed per type; the DoT rows only
//!   count DoTs whose base duration is the row's (3 s; bleed's 3 s, internal
//!   trauma's and poison's 5 s; the accumulator holds one entry per source, each with its own duration, so two
//!   sources of one type add on the row of their common duration, `CombatAttributeDurDamage::GetMinMaxDamage`; a
//!   converted DoT keeps its source's duration, `CombatAttributeAccumulator::ConvertCombatAttributes` /
//!   `CombatAttributeDurDamage::Copy`, so an Internal Trauma converted to cold is a 5 s cold DoT that the 3 s row never
//!   shows). Both ends `floor(x + 0.5)`, "a - b"
//!   (`tagFormatDash`) or one number when equal; the life steal / % health
//!   rows the same in % (`tagFormatDashPercent` / `tagFormatPercent`).
//! - modifier rows: `CollectDamageModifiers(type, hit / DoT)` /
//!   `CollectDamageDurationModifiers` = [`actor::DisplayModifiers`]
//!   (`tagFormatPlusPercent`, "+0%" when none).
//! - cooldown reduction / energy cost: `Player::CalculateSkillValues(1 / 2)`
//!   = [`Profile::skill_attribute`], clamped to 0..100 (`+N%` / `-N%`).
//! - Constitution `GetTotalCharModifier(10)`, Experience `GetTotalCharAttribute(55)`,
//!   Light Radius `(57)` (`-N%` when negative): [`crate::stats::CharacterSheet`].
//! - skill bonuses: `GetTotalAllLevelAugment` / `GetTotalMasteryLevelAugment`
//!   ([`crate::skills::sheet_augments`]): "0" when ≤ 0, else `tagFormatPlus`.
//!
//! Value strings are canonical ("+15%", "-22%", "15%", "+2", "105 - 111");
//! the window formats them with the matching tag.
//! A dual wielder's damage rows combine both hands ([`both_hands`]); the Weapon Damage row is [`dash`] of the same
//! rounded pair (`IntFormat` only when both ends are equal; no "min is 0" case, unlike the mouse skills' rows).
//! Float stats go through `tagFormatPercent` / `tagFormatPlusPercent` / `tagFormatMinusPercent`
//! (`%.0f`: rounded, never truncated). A resistance row's rollover keeps the capped float and its
//! over-cap amount ([`RollValues::lines`]); the window's page I rollover classes `(int)` them.
use crate::actor::{self, Profile, Rules};
use crate::attributes::CombatType as T;
use crate::combat::{DamageScale, Defense, ReductionInfo};
use crate::prelude::*;
use crate::stat;
use crate::stat_map::{Stats, StatsExt, def_of, syms};
use gd_formats::arz::Record;
use gd_formats::sym::Sym;
use gd_formats::vfs::Database;

mod rows;
pub use rows::{Row, Rows};

/// `tagFormatPercent` (`{%.0f}%`): the stat rows pass the float, which `%.0f` rounds.
fn pct_f(v: f32) -> String {
    format!("{}%", round0(v))
}

/// `%.0f` of a value (rounded), without a "-0".
fn round0(v: f32) -> i64 {
    let r = v.round_ties_even();
    if r == 0.0 { 0 } else { r as i64 }
}

/// `tagFormatPlusPercent` (`+ {%.0f}%`).
fn plus_pct_f(v: f32) -> String {
    format!("+{}%", round0(v))
}

/// `tagFormatMinusPercent` (`- {%.0f}%`).
fn minus_pct_f(v: f32) -> String {
    format!("-{}%", round0(v))
}

/// A (min, max) damage pair: both `floor(x + 0.5)`; one number when equal (`tagFormatDash`, `IntFormat` of the
/// min when the rounded ends are equal: the Weapon Damage row, `CharacterWindow::UpdatePage2`).
pub fn dash(min: f32, max: f32, unit: &str) -> String {
    let (a, b) = ((min + 0.5).floor() as i64, (max + 0.5).floor() as i64);
    if a == b {
        format!("{a}{unit}")
    } else {
        format!("{a}{unit} - {b}{unit}")
    }
}

/// `CharacterWindow::CombineHandDamage`: a damage row from the left hand's and the
/// right hand's (min, max) (`Player::CollectDamageValues`: the two
/// accumulators); `dual` = `SkillManager::IsLeftHandWeapon` (a weapon, not a
/// shield or off-hand, in the left hand). Without it the right hand's;
/// with it the one that has damage, or the lower min and the higher max.
pub fn both_hands(left: (f32, f32), right: (f32, f32), dual: bool) -> (f32, f32) {
    if left == (0.0, 0.0) || !dual {
        right
    } else if right == (0.0, 0.0) {
        left
    } else {
        (left.0.min(right.0), left.1.max(right.1))
    }
}

/// A damage type's rows of the page II / III lists.
struct DamageRow {
    ty: T,
    /// The base duration of the DoT row, `None` for a hit row.
    dot: Option<f32>,
    abs: Row,
    /// Hit rows' `PercentDmg`, DoT rows' too.
    pct: Row,
    /// A DoT row's duration modifier (the hit rows have none: `abs` stands in).
    dur: Row,
    /// The retaliation row and its modifier.
    ret: Row,
    pct_ret: Row,
}

const DAMAGE_ROWS: &[DamageRow] = &[
    DamageRow {
        ty: T::Physical,
        dot: None,
        abs: Row::ListPhysicalAbsDmg,
        pct: Row::ListPhysicalPercentDmg,
        dur: Row::ListPhysicalAbsDmg,
        ret: Row::ListPhysicalRet,
        pct_ret: Row::ListPhysicalPercentRet,
    },
    DamageRow {
        ty: T::Pierce,
        dot: None,
        abs: Row::ListPierceAbsDmg,
        pct: Row::ListPiercePercentDmg,
        dur: Row::ListPierceAbsDmg,
        ret: Row::ListPierceRet,
        pct_ret: Row::ListPiercePercentRet,
    },
    DamageRow {
        ty: T::Bleeding,
        dot: Some(3.0),
        abs: Row::ListBleedAbsDmg,
        pct: Row::ListBleedPercentDmg,
        dur: Row::ListBleedDuration,
        ret: Row::ListBleedRet,
        pct_ret: Row::ListBleedPercentRet,
    },
    DamageRow {
        ty: T::Physical,
        dot: Some(5.0),
        abs: Row::ListInternalTraumaAbsDmg,
        pct: Row::ListInternalTraumaPercentDmg,
        dur: Row::ListInternalTraumaDuration,
        ret: Row::ListInternalTraumaRet,
        pct_ret: Row::ListInternalTraumaPercentRet,
    },
    DamageRow {
        ty: T::Fire,
        dot: None,
        abs: Row::ListFireAbsDmg,
        pct: Row::ListFirePercentDmg,
        dur: Row::ListFireAbsDmg,
        ret: Row::ListFireRet,
        pct_ret: Row::ListFirePercentRet,
    },
    DamageRow {
        ty: T::Cold,
        dot: None,
        abs: Row::ListColdAbsDmg,
        pct: Row::ListColdPercentDmg,
        dur: Row::ListColdAbsDmg,
        ret: Row::ListColdRet,
        pct_ret: Row::ListColdPercentRet,
    },
    DamageRow {
        ty: T::Lightning,
        dot: None,
        abs: Row::ListLightningAbsDmg,
        pct: Row::ListLightningPercentDmg,
        dur: Row::ListLightningAbsDmg,
        ret: Row::ListLightningRet,
        pct_ret: Row::ListLightningPercentRet,
    },
    DamageRow {
        ty: T::Acid,
        dot: None,
        abs: Row::ListAcidAbsDmg,
        pct: Row::ListAcidPercentDmg,
        dur: Row::ListAcidAbsDmg,
        ret: Row::ListAcidRet,
        pct_ret: Row::ListAcidPercentRet,
    },
    DamageRow {
        ty: T::Vitality,
        dot: None,
        abs: Row::ListVitalityAbsDmg,
        pct: Row::ListVitalityPercentDmg,
        dur: Row::ListVitalityAbsDmg,
        ret: Row::ListVitalityRet,
        pct_ret: Row::ListVitalityPercentRet,
    },
    DamageRow {
        ty: T::Aether,
        dot: None,
        abs: Row::ListAetherAbsDmg,
        pct: Row::ListAetherPercentDmg,
        dur: Row::ListAetherAbsDmg,
        ret: Row::ListAetherRet,
        pct_ret: Row::ListAetherPercentRet,
    },
    DamageRow {
        ty: T::Chaos,
        dot: None,
        abs: Row::ListChaosAbsDmg,
        pct: Row::ListChaosPercentDmg,
        dur: Row::ListChaosAbsDmg,
        ret: Row::ListChaosRet,
        pct_ret: Row::ListChaosPercentRet,
    },
    DamageRow {
        ty: T::Fire,
        dot: Some(3.0),
        abs: Row::ListBurnAbsDmg,
        pct: Row::ListBurnPercentDmg,
        dur: Row::ListBurnDuration,
        ret: Row::ListBurnRet,
        pct_ret: Row::ListBurnPercentRet,
    },
    DamageRow {
        ty: T::Cold,
        dot: Some(3.0),
        abs: Row::ListColdburnAbsDmg,
        pct: Row::ListColdburnPercentDmg,
        dur: Row::ListColdburnDuration,
        ret: Row::ListColdburnRet,
        pct_ret: Row::ListColdburnPercentRet,
    },
    DamageRow {
        ty: T::Lightning,
        dot: Some(3.0),
        abs: Row::ListElectrocuteAbsDmg,
        pct: Row::ListElectrocutePercentDmg,
        dur: Row::ListElectrocuteDuration,
        ret: Row::ListElectrocuteRet,
        pct_ret: Row::ListElectrocutePercentRet,
    },
    DamageRow {
        ty: T::Acid,
        dot: Some(5.0),
        abs: Row::ListPoisonAbsDmg,
        pct: Row::ListPoisonPercentDmg,
        dur: Row::ListPoisonDuration,
        ret: Row::ListPoisonRet,
        pct_ret: Row::ListPoisonPercentRet,
    },
    DamageRow {
        ty: T::Vitality,
        dot: Some(3.0),
        abs: Row::ListVitalityDecayAbsDmg,
        pct: Row::ListVitalityDecayPercentDmg,
        dur: Row::ListVitalityDecayDuration,
        ret: Row::ListVitalityDecayRet,
        pct_ret: Row::ListVitalityDecayPercentRet,
    },
];

/// The sheet's retaliation accumulator `Player::
/// CalculateRetaliationValues`: the character's retaliation
/// attributes (scale 1) in a `CombatDisplayAccumulator` (each min / max ×
/// the attribute's chance / 100 when strictly between 0 and 100, else in
/// full, nothing rolled: `RetaliationAttributeAbs{,_Physical,
/// _ElementalDamage}::AddDamageToAccumulator` / `RetaliationAttributeDurBonus` with
/// `CombatDisplayAccumulator::GetChanceMultiplier`; elemental in thirds, a DoT's duration
/// its minimum; a DoT is one entry per source, [`actor::ret_sources`], so two sources' DoTs of a type stay two
/// entries with their own durations and the rows pick by duration), physical merged into base physical, then the character's
/// conversions (`Weigh` + `ConvertDamage`, [`crate::combat::convert_damage`]),
/// then `ModifyDamage`: the retaliation modifiers of each part's type after
/// the conversion and `retaliationDamageMultModifier`
/// ([`actor::modify_holder_retaliation`], the same as in combat), then `Process`
/// with no reduction and no attribute scaling.
pub(crate) fn retaliation_damage(p: &Profile, rules: &Rules) -> Vec<crate::combat::Damage> {
    use crate::attributes::{AttrFamily, family};
    use crate::combat::{AttackerScaling, Damage, DotDamage, HitDamage};
    let tot = |k: Sym| p.totals.val(k);
    // The profile's chance-gated retaliation instances, the `Retaliation` family's (one class each).
    let instances: Vec<&(f32, Stats)> = p
        .combat_cache()
        .retaliation_instances()
        .iter()
        .filter(|(_, f)| {
            f.keys()
                .next()
                .and_then(|&k| def_of(k))
                .is_some_and(|d| d.family == AttrFamily::Retaliation)
        })
        .collect();
    let range = |d: &crate::attributes::FieldDef| -> Option<(f32, f32)> {
        // The plain sum plus each chance-gated instance (`Gated`)
        // weighted by its chance, as the display accumulator does.
        let s = syms(d);
        // Running (min, max) sums of the parts (from -0.0, as `f32: Sum`); `None` while there is none.
        let mut sum: Option<(f32, f32)> = None;
        let mut add = |min: f32, max: f32, w: f32| {
            let (lo, hi) = sum.get_or_insert((-0.0, -0.0));
            *lo += min * w;
            *hi += max * w;
        };
        let min = tot(s.min?);
        if min > 0.0 {
            let max = s.max.map(tot).filter(|m| *m >= min).unwrap_or(min);
            // The plain chance field of `totals` (a gated one is in `Profile::gated`).
            let c = s.chance.map(tot).unwrap_or(0.0);
            let w = if c > 0.0 && c < 100.0 { c * 0.01 } else { 1.0 };
            add(min, max, w);
        }
        for (c, fields) in instances.iter().copied() {
            let Some(min) = fields.get(&s.min?).copied().filter(|m| *m > 0.0) else {
                continue;
            };
            let max = s
                .max
                .and_then(|f| fields.get(&f))
                .copied()
                .filter(|m| *m >= min)
                .unwrap_or(min);
            add(min, max, c * 0.01);
        }
        sum
    };
    let hit = |ty, min, max| {
        Damage::Hit(HitDamage {
            ty,
            value: min,
            min,
            max,
            modifier: 0.0,
            scale_by_attributes: false,
        })
    };
    let mut v = Vec::new();
    for d in family(AttrFamily::Retaliation) {
        let (Some(ty), Some((min, max))) = (d.combat_type(), range(d)) else {
            continue;
        };
        match ty {
            T::Elemental => {
                for e in T::ELEMENTAL {
                    v.push(hit(e, min * 0.333_333_34, max * 0.333_333_34));
                }
            }
            T::PercentCurrentLife => v.push(Damage::PercentCurrentLife {
                value: min,
                min,
                max,
            }),
            T::Fear | T::Confusion => v.push(Damage::Reflex { ty, secs: min }),
            // Convert is an influence (`combat::Influence`), not a sheet damage row.
            T::Convert => {}
            _ => v.push(hit(ty, min, max)),
        }
    }
    // Damage over time is one entry per source (`ItemEquipment::GetRetaliationAttributes` and the passives'
    // equivalents add each its own attribute), with its own chance weight and duration (the minimum).
    for ds in actor::ret_sources(p) {
        for d in family(AttrFamily::RetaliationDuration) {
            let Some(ty) = d.combat_type().filter(|&t| actor::is_dot_damage(t)) else {
                continue;
            };
            let s = syms(d);
            let get = |k: Sym| ds.fields.val(k);
            let Some(min) = s.min.map(get).filter(|m| *m > 0.0) else {
                continue;
            };
            let dur = s.duration_min.map(get).unwrap_or(0.0);
            if dur <= 0.0 {
                continue;
            }
            let max = s.max.map(get).filter(|m| *m >= min).unwrap_or(min);
            let c = s.chance.map(get).unwrap_or(0.0);
            let w = if c > 0.0 && c < 100.0 { c * 0.01 } else { 1.0 };
            v.push(Damage::Dot(DotDamage {
                ty,
                dps: [min * w, min * w, max * w],
                duration: dur,
                base_duration: dur,
                modifier: 0.0,
                duration_modifier: 0.0,
                scale_by_attributes: false,
                hit_multiplier: 1.0,
                source: 0,
            }));
        }
    }
    crate::combat::convert_damage(&mut v, &[&p.conversions]);
    actor::modify_holder_retaliation(p, &mut v);
    let scaling = AttackerScaling {
        formulas: &rules.formulas,
        vars: Default::default(),
    };
    for d in &mut v {
        match d {
            Damage::Hit(h) => {
                h.process(&scaling, &ReductionInfo::default(), DamageScale::default())
            }
            Damage::Dot(x) => {
                x.process(&scaling, &ReductionInfo::default(), DamageScale::default())
            }
            _ => {}
        }
    }
    v
}

/// `Player::CollectRetaliationValues(type, duration)`:
/// `GetMinMaxDamage` summed over the accumulator (hits with
/// duration 0, DoTs whose duration is the row's), both `floor(x + 0.5)` by
/// [`dash`].
fn retaliation_values(v: &[crate::combat::Damage], ty: T, dot: Option<f32>) -> (f32, f32) {
    use crate::combat::Damage;
    v.iter().fold((0.0, 0.0), |(lo, hi), d| match (d, dot) {
        (Damage::Hit(h), None) if h.ty == ty => (lo + h.min, hi + h.max),
        (Damage::Dot(x), Some(want)) if x.ty == ty && x.base_duration == want => {
            (lo + x.dps[1], hi + x.dps[2])
        }
        _ => (lo, hi),
    })
}

/// The page II / III list values, the hands' damage already collected.
fn list_values(
    p: &Profile,
    rules: &Rules,
    attacks_per_second: f32,
    hd: &HandDamage,
    res: &Resists,
) -> Rows<String> {
    let mut m = Rows::default();
    let s = &p.sheet;
    let tot = |k: Sym| p.totals.val(k);
    let mut put = |k: Row, v: String| m.insert(k, v);
    // `CharacterWindow::UpdatePage2`: the speed rows are the capped speed over the
    // bio's base speed (`CalculateAttackSpeed(0)`, `GetRunSpeed(1)`/GetValue(14),
    // `GetSpellCastSpeed`/GetValue(16)), rounded `floor(x + 0.5)`.
    let rel = |n: usize| ((p.speeds[n] / p.base_speeds[n].max(f32::EPSILON)) * 100.0 + 0.5).floor();
    put(
        Row::ListAttacksPerSecond,
        format!("{:.2}", attacks_per_second),
    );
    put(Row::ListAttackSpeed, pct_f(rel(1)));
    put(Row::ListCastSpeed, pct_f(rel(2)));
    // Run speed: `fminf(cap, x)` of the rounded uncapped percentage.
    let (run, run_cap) = run_speed(p);
    put(Row::ListRunSpeed, pct_f(run.min(run_cap)));
    put(Row::ListHealIncrease, plus_pct_f(s.heal_increase));
    // `CharacterWindow::UpdatePage2`: the regen less the active skills' cost,
    // `Float2Format` or `NegativeFloat2Format` ("- 1.25") below 0.
    let net = |v: f32| {
        if v >= 0.0 {
            format!("{v:.2}")
        } else {
            format!("- {:.2}", v.abs())
        }
    };
    put(
        Row::ListLifeRegen,
        net(s.life_regen_per_sec - p.active_costs[0]),
    );
    put(
        Row::ListManaRegen,
        net(s.energy_regen_per_sec - p.active_costs[1]),
    );
    put(Row::ListEnergyAbsorp, pct_f(s.energy_absorption));
    put(Row::ListConstitution, plus_pct_f(s.constitution_modifier));
    put(Row::ListBonusExpGained, plus_pct_f(s.experience_bonus));
    put(
        Row::ListBonusLightRadius,
        if s.light_radius < 0.0 {
            minus_pct_f(s.light_radius.abs())
        } else {
            plus_pct_f(s.light_radius)
        },
    );
    put(
        Row::ListCooldownReduction,
        plus_pct_f(
            p.skill_attribute(actor::SkillAttr::CooldownReduction)
                .clamp(0.0, 100.0),
        ),
    );
    put(
        Row::ListManaCostReduction,
        minus_pct_f(
            p.skill_attribute(actor::SkillAttr::ManaCostReduction)
                .clamp(0.0, 100.0),
        ),
    );
    // A dual wielder's left hand has its own accumulator (`Player::CalculateDamageValues`);
    // `CharacterWindow::CombineHandDamage` combines the two hands.
    let sum = |ty: T, dot: Option<f32>| hd.row(ty, dot);
    let mods = actor::DisplayModifiers::new(p);
    // `Player::CollectDamageModifiers(59, hit)` × 100, `tagFormatPlusPercent`.
    put(
        Row::ListCritDmg,
        plus_pct_f(mods.hit(T::CritDamageModifier)),
    );
    for r in DAMAGE_ROWS {
        let (lo, hi) = sum(r.ty, r.dot);
        put(r.abs, dash(lo, hi, ""));
        match r.dot {
            None => put(r.pct, plus_pct_f(mods.hit(r.ty))),
            Some(_) => {
                let (m, dm) = mods.dot(r.ty);
                put(r.pct, plus_pct_f(m));
                put(r.dur, plus_pct_f(dm));
            }
        }
    }
    let (lo, hi) = sum(T::LifeLeech, None);
    put(Row::ListDamageToHealth, dash(lo, hi, "%"));
    let (lo, hi) = sum(T::PercentCurrentLife, None);
    put(Row::ListPercentHealthDamage, dash(lo, hi, "%"));
    // Page III, "Retaliation": `CollectRetaliationValues(type, duration)`
    // over [`retaliation_damage`] and `CollectRetaliationModifiers`
    // ([`actor::retaliation_modifier`]) `CharacterWindow::UpdatePage3`.
    let ret = retaliation_damage(p, rules);
    for r in DAMAGE_ROWS {
        let (lo, hi) = retaliation_values(&ret, r.ty, r.dot);
        put(r.ret, dash(lo, hi, ""));
        let m = actor::retaliation_modifier(p, r.ty, r.dot.is_some());
        put(r.pct_ret, plus_pct_f(m));
    }
    // Page III, "Defense" (`CharacterWindow::UpdatePage3`): with a shield in the
    // left hand, Chance to Block = `DesignerCalculateMeleeBlockChance(shield
    // chance, defense type 55, pth 100)` (the `meleeBlockEquation`, capped at
    // 100, shown ≥ 0, `tagFormatPercent`), Damage Blocked = the shield's
    // `defensiveBlock` + floor(type 56 % × it + 0.5) (`FloatFormat`); 0
    // without one. Block Recovery is the character attribute 25 capped at 100.
    let (chance, blocked) = match p.shield {
        Some(sh) => {
            let v = crate::stats::CombatVars {
                block_chance: sh.chance,
                block_chance_modifier: tot(stat!("defensiveBlockModifier")),
                probability_to_hit: 100.0,
                ..Default::default()
            };
            let c = rules
                .formulas
                .melee_block
                .as_ref()
                .map_or(0.0, |e| v.eval(e))
                .clamp(0.0, 100.0);
            (
                c,
                sh.amount
                    + (tot(stat!("defensiveBlockAmountModifier")) * crate::stats::PCT * sh.amount
                        + 0.5)
                        .floor(),
            )
        }
        None => (0.0, 0.0),
    };
    put(Row::ListChanceToBlock, pct_f(chance));
    put(Row::ListDamageBlocked, round0(blocked).to_string());
    put(
        Row::ListBlockRecovery,
        pct_f(s.block_recovery_reduction.min(100.0)),
    );
    // dodge and deflect are character attributes 27 / 28.
    put(Row::ListDodgeChance, pct_f(s.dodge));
    put(Row::ListProjDeflectChance, pct_f(s.deflect));
    // Crowd-control, leech and slow resists (`CharacterWindow::GetCappedDefense`), then Reflect Resist.
    for ((k, ..), r) in CC_ROWS.iter().zip(&res.cc) {
        put(*k, pct_f(r.shown));
    }
    put(Row::ListReflectResist, pct_f(res.reflect.shown));
    m
}

const RESISTANCE_ROWS: [(Row, T); 10] = [
    (Row::FireResistanceNumber, T::Fire),
    (Row::IceResistanceNumber, T::Cold),
    (Row::LightningResistanceNumber, T::Lightning),
    (Row::PoisonResistanceNumber, T::Acid),
    (Row::PiercingResistanceNumber, T::Pierce),
    (Row::BleedingResistanceNumber, T::Bleeding),
    (Row::LifeResistanceNumber, T::Vitality),
    (Row::SpiritResistanceNumber, T::Aether),
    (Row::StunResistanceNumber, T::Physical),
    (Row::DisruptionResistanceNumber, T::Chaos),
];

fn resistance_total(p: &Profile, t: T) -> f32 {
    p.resistances
        .iter()
        .filter(|(ty, _)| *ty == t)
        .map(|x| x.1)
        .sum()
}

/// The resistance reduction on a character (`Character::Contribute{Total,
/// Physical,Elemental}ResistanceReduction{Absolute,Percent}`: its debuffs of
/// types 33, 32, 35, 34, 37, 36), as `TakeAttack` and the sheet read it.
pub fn resistance_reduction(debuffs: &actor::Debuffs) -> ReductionInfo {
    ReductionInfo {
        total_abs: debuffs.get(T::TotalResistanceReductionAbsolute),
        total_pct: debuffs.get(T::TotalResistanceReductionPercent),
        physical_abs: debuffs.get(T::PhysicalResistanceReductionAbsolute),
        physical_pct: debuffs.get(T::PhysicalResistanceReductionPercent),
        elemental_abs: debuffs.get(T::ElementalResistanceReductionAbsolute),
        elemental_pct: debuffs.get(T::ElementalResistanceReductionPercent),
    }
}

/// What the sheet reads off the character's debuffs. `damage`: its own outgoing damage is reduced
/// (`Character::Get{Physical,Elemental,Total}DamageReductionPercent` + `GetTotalDamageReductionAbsolute` ≠ 0, debuff
/// types 30, 31, 28, 29): `CharacterWindow::UpdatePage2` puts `^r` in front of the two mouse skills' damage text.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Reductions {
    pub resistance: ReductionInfo,
    pub damage: bool,
}

impl Reductions {
    pub fn new(debuffs: &actor::Debuffs) -> Self {
        Self {
            resistance: resistance_reduction(debuffs),
            damage: debuffs.get(T::PhysicalDamageReductionPercent)
                + debuffs.get(T::ElementalDamageReductionPercent)
                + debuffs.get(T::TotalDamageReductionPercent)
                + debuffs.get(T::TotalDamageReductionAbsolute)
                != 0.0,
        }
    }
}

/// The maximum-resistance bonus of a resistance type: its own
/// `defensive<X>MaxResist` plus the expansions of `defensiveAllMaxResist`
/// (types 2, 4, 5, 6, 7, 8, 9, 10, 11, 15 = `ALL_RESISTANCES`,
/// `DefenseAttributeDefenseCap_All::AddToAccumulator`) and
/// `defensiveCrowdControlMaxResist` (stun, freeze, petrify, trap,
/// `DefenseAttributeDefenseCap_CrowdControl::AddToAccumulator`).
/// `CombatAttributeAccumulator::ProcessDefense` applies every cap entry to the matching
/// defenses (`ModifyDefenseCap` adds it to the cap bonus) before they process.
pub(crate) fn resistance_cap_bonus(p: &Profile, ty: T) -> f32 {
    use crate::attributes::{AttrFamily, family};
    let tot = |k: Sym| p.totals.val(k);
    let mut v = 0.0;
    for d in family(AttrFamily::DefenseMaxResist) {
        let (Some(f), Some(dt)) = (syms(d).value, d.combat_type()) else {
            continue;
        };
        let val = tot(f);
        if val == 0.0 {
            continue;
        }
        match dt {
            T::AllMaxResist if T::ALL_RESISTANCES.contains(&ty) => v += val,
            T::CrowdControlMaxResist
                if matches!(ty, T::Stun | T::Freeze | T::Petrify | T::Trap) =>
            {
                v += val
            }
            _ if dt == ty => v += val,
            _ => {}
        }
    }
    v
}

/// The % modifier of a resistance type: its own `defensive<X>Modifier`
/// total, plus `defensiveElementalModifier` for fire, cold and lightning.
/// `Defense::process` adds |value| × it %.
pub(crate) fn resistance_modifier(p: &Profile, ty: T) -> f32 {
    use crate::attributes::{AttrFamily, family};
    let tot = |k: Sym| p.totals.val(k);
    family(AttrFamily::DefenseModifier)
        .filter_map(|d| Some((syms(d).value?, d.combat_type()?)))
        .filter(|&(_, dt)| dt == ty || (dt == T::Elemental && ty.is_elemental()))
        .map(|(f, _)| tot(f))
        .sum()
}

/// One resistance defense as `GetAllDefenseAttributes` builds it: the %
/// modifier ([`resistance_modifier`]), the cap bonus
/// ([`resistance_cap_bonus`]) and the restricted flag
/// (`crate::combat::restricted_resistance`); shared by the combat defender and the sheet.
pub(crate) fn resistance_defense(p: &Profile, ty: T, value: f32) -> Defense {
    Defense::Resistance {
        ty,
        value,
        modifier: resistance_modifier(p, ty),
        cap_bonus: resistance_cap_bonus(p, ty),
        restricted: crate::combat::restricted_resistance(ty),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResistanceRow {
    /// The value shown (after the reduction and the cap, at most 100).
    pub shown: f32,
    /// The rollover's `tagOverCapResist` amount over the cap.
    pub over: f32,
    /// Shown in red (`^r`): a resistance reduction on the character.
    pub reduced: bool,
}

/// A resistance row `CharacterWindow::UpdatePage1` + `CharacterWindow::GetCappedDefense`: three
/// copies of `GetAllDefenseAttributes`: A raw, B `ProcessDefense` without
/// reduction, C `ProcessDefense` with the character's resistance reduction
/// ([`resistance_reduction`]; `CombatAttributeAbsDefense::Process`
/// = [`Defense::process`], which keeps what it took off,
/// `CombatAttributeAccumulator::GetTotalReduction`). Shown = C at most 100; over the cap =
/// max(A − C's reduction − B, 0) while B ≤ C (no reduction pulled the value
/// under the cap), else 0. The value is red when the reduction's total abs +
/// % is > 0, plus the elemental ones for fire / cold / lightning and the
/// physical ones for Stun (physical).
pub fn resistance(p: &Profile, rules: &Rules, reduction: &ReductionInfo, t: T) -> ResistanceRow {
    let mut row = capped_defense(p, rules, reduction, t, resistance_total(p, t));
    let r = reduction;
    let mut flag = r.total_abs + r.total_pct;
    if t.is_elemental() {
        flag += r.elemental_abs + r.elemental_pct;
    } else if t == T::Physical {
        flag += r.physical_abs + r.physical_pct;
    }
    row.reduced = flag > 0.0;
    row
}

/// `CharacterWindow::GetCappedDefense` of a defense whose unprocessed total is `raw`: B is `ProcessDefense` with no
/// reduction, C with `reduction`; `Process` takes `|v| × % + abs` off the value after its modifier
/// (`CombatAttributeAbsDefense.reduction`), restricted defenses nothing.
fn capped_defense(
    p: &Profile,
    rules: &Rules,
    reduction: &ReductionInfo,
    t: T,
    raw: f32,
) -> ResistanceRow {
    // `Character::GetDefenseAttributeCap`, as `TakeAttack` takes it.
    let cap = rules.caps.player_defense_cap[(rules.balance / 4).min(2)];
    // One attribute per type: `CombatAttributeAccumulator::AddDefense`
    // merges a defense into one already held (`CombatAttribute::MergeDefense`).
    let process = |red: &ReductionInfo| {
        let mut d = resistance_defense(p, t, raw);
        d.process(cap, red, DamageScale::default(), 0.0);
        let Defense::Resistance { value, .. } = d else {
            unreachable!()
        };
        value
    };
    let capped = process(&ReductionInfo::default());
    let reduced = process(reduction);
    let taken = if crate::combat::restricted_resistance(t) {
        0.0
    } else {
        let (mut abs, mut pct) = (reduction.total_abs, reduction.total_pct);
        if t == T::Physical {
            abs = reduction.physical_abs.max(abs);
            pct = reduction.physical_pct.max(pct);
        } else if t.is_elemental() {
            abs = reduction.elemental_abs.max(abs);
            pct = reduction.elemental_pct.max(pct);
        }
        let modified = raw.abs() * resistance_modifier(p, t) * crate::stats::PCT + raw;
        modified.abs() * (pct * crate::stats::PCT) + abs
    };
    let over = if capped <= reduced {
        (raw - taken - capped).max(0.0)
    } else {
        0.0
    };
    ResistanceRow {
        shown: reduced.min(100.0),
        over,
        reduced: false,
    }
}

/// Page III's crowd-control, leech and slow rows (`CharacterWindow::UpdatePage3`, defense types 42, 13, 20, 21, 44,
/// 46, 45, 16): key, type, whether `defensiveCrowdControl` adds to it
/// (`DefenseAttributeAbs_CrowdControl::AddToAccumulator`: stun, freeze, petrify and trap only).
const CC_ROWS: [(Row, T, bool); 8] = [
    (Row::ListStunResist, T::Stun, true),
    (Row::ListDisruptionResist, T::Disruption, false),
    (Row::ListLifeLeechResist, T::LifeLeech, false),
    (Row::ListEnergyLeechResist, T::ManaLeech, false),
    (Row::ListTrapResist, T::Trap, true),
    (Row::ListPetrifyResist, T::Petrify, true),
    (Row::ListFreezeResist, T::Freeze, true),
    (Row::ListSlowResist, T::TotalSpeed, false),
];

/// The resist rows of pages I and III, computed once per update.
struct Resists {
    page1: [ResistanceRow; 10],
    cc: [ResistanceRow; 8],
    reflect: ResistanceRow,
}

impl Resists {
    /// The crowd-control types are restricted (`DefenseAttributeAbsRestricted`, and
    /// `DefenseAttributeAbs_TotalSpeed`'s slow / speed defenses): no reduction touches them. Reflect Resist reads the
    /// unprocessed total (`GetTotalDefenseType(63)` of the first copy): `min(x, 100)` and `max(x - 100, 0)` over.
    fn new(p: &Profile, rules: &Rules, reduction: &ReductionInfo) -> Self {
        let none = ReductionInfo::default();
        let crowd = p.totals.val(stat!("defensiveCrowdControl"));
        let reflect = p.totals.val(stat!("defensivePercentReflectionResistance"));
        Self {
            page1: core::array::from_fn(|i| resistance(p, rules, reduction, RESISTANCE_ROWS[i].1)),
            cc: core::array::from_fn(|i| {
                let (_, t, with_cc) = CC_ROWS[i];
                let raw = resistance_total(p, t) + if with_cc { crowd } else { 0.0 };
                capped_defense(p, rules, &none, t, raw)
            }),
            reflect: ResistanceRow {
                shown: reflect.min(100.0),
                over: (reflect - 100.0).max(0.0),
                reduced: false,
            },
        }
    }
}

/// Run speed's (uncapped %, cap %) of the bio's base: `CharacterWindow::UpdatePage2`
/// (`floor(GetRunSpeed(1) / base × 100 + 0.5)`; the cap `playerRunSpeedCapMax` + the bio's modifier).
fn run_speed(p: &Profile) -> (f32, f32) {
    let pct_of = |v: f32| v / p.base_speeds[0].max(f32::EPSILON) * 100.0;
    let run = (pct_of(p.speed_caps[0].raw) + 0.5).floor();
    let cap = if p.speed_caps[0].max > 0.0 {
        pct_of(p.speed_caps[0].max)
    } else {
        run
    };
    (run, cap)
}

pub fn numbers_and_rollovers(
    p: &Profile,
    rules: &Rules,
    dps: String,
    aps: f32,
    reduction: &ReductionInfo,
    foes: &LastFoes,
    weapon_hands: [(f32, f32); 2],
) -> (Rows<String>, Rows<RollValues>) {
    let hd = HandDamage::new(rules, p);
    let res = Resists::new(p, rules, reduction);
    (
        numbers(p, rules, dps, aps, &res, &hd),
        rollovers(p, rules, foes, weapon_hands, &hd, &res),
    )
}

/// Page I's numbers and the page II / III list values (resistance rows → combat types as Grim Dawn.exe
/// passes them: Ice 5, Poison 7, Piercing 4, Life 9 = Vitality, Spirit 11 = Aether, Stun 2 = Physical,
/// Disruption 10 = Chaos; shown after the player cap (80 + `defensive<X>MaxResist`) and the
/// character's resistance reduction ([`resistance`]), at most 100, `%.0f`-rounded as `tagFormatPercent`
/// prints them). Attributes the window shows through `IntFormat` are `(int)` casts (truncated): every call of
/// the `IntFormat` setter in `CharacterWindow::UpdatePage1` is fed by a `cvttss2si` (Physique / Cunning / Spirit,
/// Offensive / Defensive Ability, the armour-less numbers), health and energy go through `truncf` / `itow`, so a
/// fraction of 0.5 or more is dropped: `CharacterWindow::UpdatePage1`, `CharacterWindow::UpdatePage2`.
fn numbers(
    p: &Profile,
    rules: &Rules,
    dps: String,
    aps: f32,
    res: &Resists,
    hd: &HandDamage,
) -> Rows<String> {
    let s = &p.sheet;
    let mut m = Rows::default();
    let mut put = |k: Row, v: String| m.insert(k, v);
    put(
        Row::StrengthNumber,
        format!("{}", s.physique.trunc() as i32),
    );
    put(
        Row::DexterityNumber,
        format!("{}", s.cunning.trunc() as i32),
    );
    put(
        Row::IntelligenceNumber,
        format!("{}", s.spirit.trunc() as i32),
    );
    put(Row::LifeNumber, format!("{}", s.life.trunc() as i32));
    put(Row::ManaNumber, format!("{}", s.energy.trunc() as i32));
    put(
        Row::OffensiveAbilityNumber,
        format!("{}", s.offensive_ability.trunc() as i32),
    );
    put(
        Row::DefensiveAbilityNumber,
        format!("{}", s.defensive_ability.trunc() as i32),
    );
    put(
        Row::CombinedArmorNumber,
        armor_breakdown(p, rules).total.to_string(),
    );
    put(Row::DPSNumber, dps);
    for ((k, _), r) in RESISTANCE_ROWS.iter().zip(&res.page1) {
        let red = if r.reduced { "^r" } else { "" };
        put(*k, format!("{red}{}%", round0(r.shown)));
    }
    m.extend(list_values(p, rules, aps, hd, res));
    m
}

/// The skill bonus rows (`BonusAllSkills`, then the ten classes' rows):
/// "0" when ≤ 0, else `tagFormatPlus` (`CharacterWindow::UpdatePage2`).
pub fn augment_rows(all: u32, masteries: [u32; 10]) -> Rows<String> {
    const ROWS: [Row; 10] = [
        Row::ListBonusSoldierSkills,
        Row::ListBonusDemoSkills,
        Row::ListBonusOccuSkills,
        Row::ListBonusNightbladeSkills,
        Row::ListBonusArcanistSkills,
        Row::ListBonusShamanSkills,
        Row::ListBonusInquisitorSkills,
        Row::ListBonusNecroSkills,
        Row::ListBonusOathkeeperSkills,
        Row::ListBonusBerserkerSkills,
    ];
    let f = |v: u32| {
        if v == 0 {
            "0".to_string()
        } else {
            format!("+{v}")
        }
    };
    let mut m = Rows::default();
    m.insert(Row::ListBonusAllSkills, f(all));
    for (row, v) in ROWS.iter().zip(masteries) {
        m.insert(*row, f(v));
    }
    m
}

/// The Pet Bonuses rows (`CharacterWindow::UpdatePage2`). The window fills fresh accumulators from the
/// first living pet of the owner's pet pen only (`Character::GetPetPen`, not dead, not leaving): its skill manager's
/// buffs and its character / defence / offensive-modifier contributions, among them `Pet::ContributeMisc*`'s
/// pet bonuses (`GameEngine::ContributePetBonus*`) of the owner's items and skills; with no pet summoned every row
/// reads 0 (`+0%`). Life, attack / cast / run speed: the modifier of the attribute; offensive / defensive
/// ability: the value of the `characterOffensiveAbilityModifier` / `characterDefensiveAbilityModifier`
/// attribute; damage: `offensiveTotalDamageModifier`; crit damage: `offensiveCritDamageModifier` (`bonuses`: the
/// owner's pet bonus records, each at its level); the resistances are the pet's `GetTotalDefenseType` of its
/// defence accumulator after `ProcessDefense` (`pet`).
/// The pet's buff skills (`SkillManager::GetBuffSkill` list) contribute before its pet bonuses, followed by
/// the pet game-balance pak and player mutators. The window requests buffs only from the skill manager, not
/// the pet's base character or damage stores. No potion scaling: `GameEngine::GetPetBonusPotionScale` is only applied by
/// `ContributePetBonusOffensiveDamageAttributes` / `ContributePetBonusRetaliationAttributes`; the char,
/// offensive-modifier, defence and skill contributions the rows read ignore it.
pub fn pet_rows(
    db: &Database,
    bonuses: &[(&Record, usize)],
    pet_buffs: &[(&Record, usize)],
    pet: Option<&Profile>,
    rules: &Rules,
) -> Rows<String> {
    use crate::attributes::CharAttr as C;
    let mut acc = crate::stats::CharAttrAccumulator::default();
    let (mut dmg, mut crit) = (0.0, 0.0);
    if let Some(p) = pet {
        let (balance, mutators) = if p.pet {
            (
                rules
                    .pet_pak
                    .and_then(|n| db.get_sym(n))
                    .map(|r| (r, rules.balance)),
                rules.mutators_player.as_slice(),
            )
        } else {
            (None, &[][..])
        };
        for (r, li) in pet_buffs
            .iter()
            .chain(bonuses)
            .copied()
            .chain(balance)
            .chain(
                mutators
                    .iter()
                    .filter_map(|&n| db.get_sym(n))
                    .map(|r| (r, 0)),
            )
        {
            acc.add_record(r, li);
            dmg += crate::stats::level_value(r, "offensiveTotalDamageModifier", li).unwrap_or(0.0);
            crit += crate::stats::level_value(r, "offensiveCritDamageModifier", li).unwrap_or(0.0);
        }
    }
    let mut m = Rows::default();
    let mut put = |k: Row, v: f32| m.insert(k, plus_pct_f(v));
    put(Row::ListPetHealth, acc.modifier[C::Life as usize]);
    put(Row::ListPetDamage, dmg);
    put(Row::ListPetCritDamage, crit);
    put(
        Row::ListPetAttackSpeed,
        acc.modifier[C::AttackSpeed as usize],
    );
    put(Row::ListPetCastSpeed, acc.modifier[C::CastSpeed as usize]);
    put(Row::ListPetRunSpeed, acc.modifier[C::RunSpeed as usize]);
    put(Row::ListPetOA, acc.get(C::OffensiveAbilityModifier));
    put(Row::ListPetDA, acc.get(C::DefensiveAbilityModifier));
    // `GetTotalDefenseType` after `ProcessDefense` (no reduction) under `Pet::GetDefenseAttributeCap`: the held
    // defense with its modifier and cap; 0 when the pet holds none.
    let cap = rules.caps.player_pet_defense_cap[(rules.balance / 4).min(2)];
    let res = |t: T| {
        pet.and_then(|p| {
            p.combat_cache().defenses().iter().find_map(|d| match d {
                Defense::Resistance { ty, .. } if *ty == t => {
                    let mut d = *d;
                    d.process(cap, &ReductionInfo::default(), DamageScale::default(), 0.0);
                    match d {
                        Defense::Resistance { value, .. } => Some(value),
                        _ => None,
                    }
                }
                _ => None,
            })
        })
        .unwrap_or(0.0)
    };
    for (k, t) in [
        (Row::ListPetPhysicalResist, T::Physical),
        (Row::ListPetFireResist, T::Fire),
        (Row::ListPetColdResist, T::Cold),
        (Row::ListPetLightningResist, T::Lightning),
        (Row::ListPetPoisonResist, T::Acid),
        (Row::ListPetPierceResist, T::Pierce),
        (Row::ListPetBleedResist, T::Bleeding),
        (Row::ListPetVitalityResist, T::Vitality),
        (Row::ListPetAetherResist, T::Aether),
        (Row::ListPetChaosResist, T::Chaos),
        (Row::ListPetStunResist, T::Stun),
        (Row::ListPetTrapResist, T::Trap),
        (Row::ListPetPetrifyResist, T::Petrify),
        (Row::ListPetFreezeResist, T::Freeze),
        (Row::ListPetSleepResist, T::Sleep),
        (Row::ListPetSlowResist, T::TotalSpeed),
    ] {
        put(k, res(t));
    }
    m
}

/// What the page III Stats rows read: the character's play stats (the
/// save's block 16 plus this session's counts) and the equipped items' levels.
#[derive(Debug, Clone, Default)]
pub struct SheetStats {
    pub play_seconds: u32,
    pub kills: u32,
    /// `numberOfChampionKills` (champion-or-better kills).
    pub champion_kills: u32,
    pub greatest_damage_dealt: f32,
    pub greatest_damage_taken: f32,
    pub deaths: u32,
    /// `GetGreatestMonsterKilledName` of the current difficulty (a tag).
    pub greatest_monster: String,
    /// The equipped items' `itemLevel`s.
    pub item_levels: Vec<f32>,
}

/// The Stats rows (`CharacterWindow::UpdatePage3`): `Player::GetItemLevel`
/// (mean of the equipped items' levels, `floor(x + 0.5)`),
/// `tagTimePlayedNumber` of days : hours : minutes
/// (`GetPlayTimeInMinutes` = seconds / 60), `numberOfKills`,
/// `numberOfChampionKills`, `greatestDamageInflicted` / `Received`
/// (`floor(max(x, 0) + 0.5)`), `numberOfDeaths`; the greatest monster's
/// tag goes out as is (the window localises it, `tagNone` when unknown,
/// in the `GetMonsterColorText(4)` colour).
pub fn stat_rows(st: &SheetStats) -> Rows<String> {
    let mut m = Rows::default();
    let mut put = |k: Row, v: String| m.insert(k, v);
    let n = st.item_levels.len().max(1) as f32;
    let level = if st.item_levels.is_empty() {
        0.0
    } else {
        (st.item_levels.iter().sum::<f32>() / n).max(0.0) + 0.5
    };
    put(Row::ListItemLevel, format!("{}", level.floor() as i64));
    let minutes = st.play_seconds / 60;
    put(
        Row::ListTotalPlaytime,
        format!(
            "{}:{}:{}",
            minutes / 60 / 24,
            minutes / 60 % 24,
            minutes % 60
        ),
    );
    put(Row::ListMonstersKilled, st.kills.to_string());
    put(Row::ListChampionsKilled, st.champion_kills.to_string());
    put(
        Row::ListGreatestDamageDealt,
        format!(
            "{}",
            (st.greatest_damage_dealt.max(0.0) + 0.5).floor() as i64
        ),
    );
    put(
        Row::ListGreatestDamageTaken,
        format!(
            "{}",
            (st.greatest_damage_taken.max(0.0) + 0.5).floor() as i64
        ),
    );
    put(Row::ListTotalDeaths, st.deaths.to_string());
    put(Row::ListGreatestMonsterName, st.greatest_monster.clone());
    m
}

/// The values of one stats row's rollover, as the page updates store them
/// in the rollover objects (Grim Dawn.exe): `lines[0]` = line 1's
/// two values (`StatRollover.line1Values`), `lines[k]` = line k + 1's (`StatRollover.lineValues[k − 1]`).
/// The text classes pick a line's `LineNFormatTag`
/// when its second value is non-zero, else `LineNFormatTag2` with the first
/// only. `name`: line 2's text instead of its values (the Offensive /
/// Defensive Ability rollovers' last foe, `CharacterWindow::SetLastFoeRollover` sets the flag
/// `StatRollover.hasName` and the string `StatRollover.name`); a tag, or a name when it is not one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RollValues {
    pub lines: [(f32, f32); 8],
    pub name: Option<String>,
    /// A line's label tag instead of the record's `Line<n>Tag` (the DPS window's lines 3 / 4 are the mouse skills'
    /// names, which no record holds).
    pub labels: [Option<String>; 8],
    /// Line 1's format tag instead of the record's `Line1FormatTag`
    /// (`CharacterWindow::SetRolloverFormat`).
    pub format: Option<String>,
}

/// The last monster the player hit and the last one that hit the player
/// (`PlayStats::GetLastMonsterHit` / `GetLastMonsterHitBy` of the current
/// difficulty): the monster's description tag (empty: none) and, recorded
/// with it, its Defensive Ability resp. the attack's Offensive Ability
/// (`CombatManager::RecordHit`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LastFoes {
    pub hit: (String, f32),
    pub hit_by: (String, f32),
}

/// The damage of both hands' accumulators per row type (`Player::
/// CalculateDamageValues(true)` + `CollectDamageValues(left min, left max,
/// right min, right max, type, duration)`): the right hand's, and a dual
/// wielder's left hand's (none without one).
struct HandDamage {
    right: Vec<actor::Shown>,
    left: Option<Vec<actor::Shown>>,
}

impl HandDamage {
    fn new(rules: &Rules, p: &Profile) -> Self {
        Self {
            right: actor::sheet_damage(rules, p),
            left: p.off_hand().map(|l| actor::sheet_damage(rules, l)),
        }
    }

    fn sum_of(shown: &[actor::Shown], ty: T, dot: Option<f32>) -> (f32, f32) {
        shown
            .iter()
            .filter(|x| {
                x.1 == ty
                    && if let Some(d) = dot {
                        x.0 == 2 && x.4 == d
                    } else {
                        x.0 != 2
                    }
            })
            .fold((0.0, 0.0), |(a, b), x| (a + x.2, b + x.3))
    }

    /// (right, left) (min, max); the left is zero without a dual wield.
    fn hands(&self, ty: T, dot: Option<f32>) -> ((f32, f32), (f32, f32)) {
        (
            Self::sum_of(&self.right, ty, dot),
            self.left
                .as_ref()
                .map_or((0.0, 0.0), |l| Self::sum_of(l, ty, dot)),
        )
    }

    /// The row's (min, max) ([`both_hands`]).
    fn row(&self, ty: T, dot: Option<f32>) -> (f32, f32) {
        let (r, l) = self.hands(ty, dot);
        both_hands(l, r, self.left.is_some())
    }
}

/// A damage row's rollover lines 2 / 3 (main hand, off-hand): a hand's
/// max is dropped (0) when it equals its min (`CharacterWindow::UpdatePage2`).
fn hand_lines(right: (f32, f32), left: (f32, f32)) -> RollValues {
    let one = |(a, b): (f32, f32)| (a, if a == b { 0.0 } else { b });
    let mut r = RollValues::default();
    r.lines[1] = one(right);
    r.lines[2] = one(left);
    r
}

/// The stats rows' rollover values (keys as [`numbers`]); the rows whose
/// rollover only shows the row's own number are not here. `weapon_hands`: the weapon attack's
/// main / off-hand damage per hit. Grim Dawn.exe
/// `CharacterWindow::UpdatePage1` (page I) and `CharacterWindow::UpdatePage2` (page II):
/// - Life / Energy: (base, `trunc(total)` − base) resp. (base, total − base);
/// - Physique / Cunning / Spirit: line 1 (base, total − base); line 2
///   `GetPointsSpent` = `(int)((base − original) / increment)`; line 3 the life
///   the attribute above the pc record's gives (`GetLifePer*` × (total −
///   original)); Physique line 4 `GetLifeRegenValue(0, 0, 1)` (the life
///   equation without the regen attribute); Cunning lines 4..6
///   (`DesignerCalculatePhysicalDamagePercentage(1)` − 1) × 100 with
///   `DesignerCalculatePhysicalDamageBonus`, the pierce and physical
///   duration equations at 1 the same way; Spirit lines 4 / 5 the magical and
///   magical duration ones, line 6 the energy above the original
///   (`GetManaPerIntel` × (total − original)), line 7
///   ((`GetManaRegenValue(1, 0, 1, 0)` − `GetManaRegenValue(0, 0, 1, 0)`) − 1)
///   × 100 and `GetManaRegenValue(0, 0, 1, 0)` − `GetManaRegenValue(0, 0, 1,
///   original Spirit)`;
/// - Offensive / Defensive Ability: line 1 the value, line 2 the last foe,
///   line 3 `DesignerCalculateProbabilityToHit(OA, foe's DA)` resp.
///   `(foe's OA, DA)` clamped to 0..100, line 4 its critical chance × 100
///   (≤ 100);
/// - Health / Energy Regeneration (page II): (the regen equation of the bio's
///   base attribute, |total − that − the active skills' cost|
///   ([`Profile::active_costs`])); with a negative bonus the line uses
///   `tagRollFormat16` (`CharacterWindow::SetRolloverFormat`);
/// - Attack / Cast Speed: line 1 the row's percentage, line 2 the cap
///   (`player*SpeedCapMax` + the bio's max modifier; the attack one
///   rounded); Run Speed line 1 (min(cap, uncapped %), max(uncapped % − cap,
///   0)), line 2 the cap;
/// - the damage rows and Weapon Damage: lines 2 / 3 per hand ([`hand_lines`]).
/// - the resistance rows (page I, page III's crowd-control rows and Reflect Resist): line 1 the capped float and the
///   amount over the cap (`CharacterWindow::GetCappedDefense`).
fn rollovers(
    p: &Profile,
    rules: &Rules,
    foes: &LastFoes,
    weapon_hands: [(f32, f32); 2],
    hd: &HandDamage,
    res: &Resists,
) -> Rows<RollValues> {
    use crate::stats::CombatVars;
    let mut m: Rows<RollValues> = Rows::default();
    let s = &p.sheet;
    let b = &s.base;
    let f = &rules.formulas;
    let total = [s.physique, s.cunning, s.spirit];
    let inc = [
        rules.levels.strength_increment,
        rules.levels.dexterity_increment,
        rules.levels.intelligence_increment,
    ];
    let life_per = [
        rules.rates.life_per_physique,
        rules.rates.life_per_cunning,
        rules.rates.life_per_spirit,
    ];
    let mut attr = |key: Row, i: usize| {
        let mut r = RollValues::default();
        r.lines[0] = (b.attributes[i], total[i] - b.attributes[i]);
        r.lines[1].0 = if inc[i] > 0 {
            ((b.attributes[i] - b.original[i]) / inc[i] as f32).trunc()
        } else {
            0.0
        };
        r.lines[2].0 = life_per[i] * (total[i] - b.original[i]);
        m.insert(key, r);
    };
    attr(Row::StrengthNumber, 0);
    attr(Row::DexterityNumber, 1);
    attr(Row::IntelligenceNumber, 2);
    let eq =
        |e: &Option<gd_rules::expr::Expr>, v: CombatVars| e.as_ref().map_or(1.0, |e| v.eval(e));
    let vars = CombatVars {
        strength: s.physique,
        dexterity: s.cunning,
        intelligence: s.spirit,
        character_level: s.level as f32,
        max_life: s.life,
        ..Default::default()
    };
    if let Some(r) = m.get_mut(Row::StrengthNumber) {
        r.lines[3].0 = rules.regen.life_value(0.0, s.physique, s.spirit);
    }
    if let Some(r) = m.get_mut(Row::DexterityNumber) {
        r.lines[3] = (
            (eq(
                &f.physical_damage_percentage,
                CombatVars {
                    physical_damage: 1.0,
                    ..vars
                },
            ) - 1.0)
                * 100.0,
            f.physical_damage_bonus
                .as_ref()
                .map_or(0.0, |e| vars.eval(e)),
        );
        r.lines[4].0 = (eq(
            &f.pierce_damage,
            CombatVars {
                pierce_damage: 1.0,
                ..vars
            },
        ) - 1.0)
            * 100.0;
        r.lines[5].0 = (eq(
            &f.physical_duration_damage,
            CombatVars {
                physical_damage: 1.0,
                ..vars
            },
        ) - 1.0)
            * 100.0;
    }
    if let Some(r) = m.get_mut(Row::IntelligenceNumber) {
        r.lines[3].0 = (eq(
            &f.magical_damage,
            CombatVars {
                magical_damage: 1.0,
                ..vars
            },
        ) - 1.0)
            * 100.0;
        r.lines[4].0 = (eq(
            &f.magical_duration_damage,
            CombatVars {
                magical_damage: 1.0,
                ..vars
            },
        ) - 1.0)
            * 100.0;
        r.lines[5].0 = rules.rates.energy_per_spirit * (s.spirit - b.original[2]);
        let mana = |regen: f32, int: f32| {
            rules
                .regen
                .mana_value(regen, s.physique, if int != 0.0 { int } else { s.spirit })
        };
        let now = mana(0.0, 0.0);
        // `fminf(fmaxf(d, 0), d)`: d.
        r.lines[6] = (
            (mana(1.0, 0.0) - now - 1.0) * 100.0,
            now - mana(0.0, b.original[2]),
        );
    }
    let put = |m: &mut Rows<RollValues>, k: Row, lines: &[(f32, f32)]| {
        let mut r = RollValues::default();
        r.lines[..lines.len()].copy_from_slice(lines);
        m.insert(k, r);
    };
    put(
        &mut m,
        Row::LifeNumber,
        &[(b.attributes[3], s.life.trunc() - b.attributes[3])],
    );
    put(
        &mut m,
        Row::ManaNumber,
        &[(b.attributes[4], s.energy - b.attributes[4])],
    );
    let pth_line = |pth: f32| (pth.clamp(0.0, 100.0), 0.0);
    // `Character::DesignerCalculateCriticalChance`.
    let crit_line = |pth: f32| {
        (
            (crate::combat::critical_chance(f, pth) * 100.0).min(100.0),
            0.0,
        )
    };
    let oa_pth = crate::combat::probability_to_hit(f, s.offensive_ability, foes.hit.1);
    let da_pth = crate::combat::probability_to_hit(f, foes.hit_by.1, s.defensive_ability);
    put(
        &mut m,
        Row::OffensiveAbilityNumber,
        &[
            (s.offensive_ability, 0.0),
            (0.0, 0.0),
            pth_line(oa_pth),
            crit_line(oa_pth),
        ],
    );
    put(
        &mut m,
        Row::DefensiveAbilityNumber,
        &[
            (s.defensive_ability, 0.0),
            (0.0, 0.0),
            pth_line(da_pth),
            crit_line(da_pth),
        ],
    );
    let life_base = rules.regen.life_value(b.regen[0], s.physique, s.spirit);
    let mana_base = rules.regen.mana_value(b.regen[1], s.physique, s.spirit);
    for (k, base, now, cost) in [
        (
            Row::ListLifeRegen,
            life_base,
            s.life_regen_per_sec,
            p.active_costs[0],
        ),
        (
            Row::ListManaRegen,
            mana_base,
            s.energy_regen_per_sec,
            p.active_costs[1],
        ),
    ] {
        put(&mut m, k, &[(base, (now - base - cost).abs())]);
        if now - base - cost < 0.0 {
            m.get_mut(k).unwrap().format = Some("tagRollFormat16".into());
        }
    }
    // Percent of the bio's base speed.
    let pct_of = |n: usize, v: f32| v / p.base_speeds[n].max(f32::EPSILON) * 100.0;
    let rnd = |v: f32| (v + 0.5).floor();
    let cap = |n: usize| pct_of(n, p.speed_caps[n].max);
    put(
        &mut m,
        Row::ListAttackSpeed,
        &[(rnd(pct_of(1, p.speeds[1])), 0.0), (rnd(cap(1)), 0.0)],
    );
    put(
        &mut m,
        Row::ListCastSpeed,
        &[(rnd(pct_of(2, p.speeds[2])), 0.0), (cap(2), 0.0)],
    );
    let (run, run_cap) = run_speed(p);
    put(
        &mut m,
        Row::ListRunSpeed,
        &[(run_cap.min(run), (run - run_cap).max(0.0)), (run_cap, 0.0)],
    );
    for r in DAMAGE_ROWS {
        let (right, left) = hd.hands(r.ty, r.dot);
        m.insert(r.abs, hand_lines(right, left));
    }
    for (k, ty) in [
        (Row::ListDamageToHealth, T::LifeLeech),
        (Row::ListPercentHealthDamage, T::PercentCurrentLife),
    ] {
        let (r, l) = hd.hands(ty, None);
        m.insert(k, hand_lines(r, l));
    }
    m.insert(
        Row::ListAvgDmg,
        hand_lines(weapon_hands[0], weapon_hands[1]),
    );
    if let Some(r) = m.get_mut(Row::OffensiveAbilityNumber) {
        r.name = Some(if foes.hit.0.is_empty() {
            "tagNone".into()
        } else {
            foes.hit.0.clone()
        });
    }
    if let Some(r) = m.get_mut(Row::DefensiveAbilityNumber) {
        r.name = Some(if foes.hit_by.0.is_empty() {
            "tagNone".into()
        } else {
            foes.hit_by.0.clone()
        });
    }
    for ((k, _), r) in RESISTANCE_ROWS.iter().zip(&res.page1) {
        put(&mut m, *k, &[(r.shown, r.over)]);
    }
    for ((k, ..), r) in CC_ROWS.iter().zip(&res.cc) {
        put(&mut m, *k, &[(r.shown, r.over)]);
    }
    put(
        &mut m,
        Row::ListReflectResist,
        &[(res.reflect.shown, res.reflect.over)],
    );
    m
}

/// One body region's row of the armour breakdown window
/// (`CombinedArmorRolloverWindow`): its armour, chance to be hit there and
/// absorption, all `(int)` as the window shows them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ArmorRow {
    pub armor: i32,
    pub chance: i32,
    pub absorption: i32,
}

/// The sheet's Armor row and its breakdown window Grim Dawn.exe
/// `CharacterWindow::UpdatePage1` (page I update, every 500 ms):
/// - per worn slot the item's defence accumulator (`GetTotalDefenseType`
///   38 armour, 39 absorption): head (slot 7), chest (8), hands (10), legs
///   (11), feet (12) and shoulders (9) give their region's armour and
///   absorption; the weapons (slots 0 / 1, the same item once), the belt
///   (6), the jewellery / medal / relic (2..5, 13) and the skills, bio and
///   the character's other sources go to every region (general armour);
/// - armour `x + |x| × defensiveProtectionModifier %` per part, absorption
///   `min(a + |a| × defensiveAbsorptionModifier %, 100)`;
/// - a region's armour = `floor(general + region + 0.5)`, its chance
///   `(int)GetCombatRegionChance(region)`, its absorption `floor(abs + 0.5)`
///   (`ArmorWindow::SetRegionArmor` / `ArmorWindow::SetRegionAbsorption` write them, 0 in the window's
///   `unprotectedColor`);
/// - the row's total = `floor(general + Σ chance % × region + 0.5)`.
///
/// An armour piece's absorption is its `BaseProtectionAbsorption` attribute's
/// (`DefenseAttribute_BaseProtectionAbsorption::AddToAccumulator`: only when its protection > 0):
/// `DefenseAttribute_BaseProtectionAbsorption::LoadFromTable`
/// gives every piece the game balance `armorDefensiveAbsorption`
/// (`GameEngine.armorDefensiveAbsorption`, [`crate::stats::EngineConstants::armor_absorption`]);
/// no record field changes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArmorBreakdown {
    /// Head, chest, hands, legs, feet, shoulders (the record's field order;
    /// the window lists shoulders second).
    pub rows: [ArmorRow; 6],
    pub total: i32,
}

pub(crate) const ARMOR_REGIONS: [crate::stats::Region; 6] = {
    use crate::stats::Region as R;
    [R::Head, R::Torso, R::Arms, R::Legs, R::Feet, R::Shoulders]
};

/// [`ArmorBreakdown`] of a profile: its defender's armour entries, each processed as
/// `Defense::process` does before the reduction.
pub fn armor_breakdown(p: &Profile, rules: &Rules) -> ArmorBreakdown {
    let floor = |v: f32| (v + 0.5).floor() as i32;
    // (region, armour, absorption) per entry; region None = the general armour.
    let entries: Vec<(Option<crate::stats::Region>, f32, f32)> = p
        .combat_cache()
        .defenses()
        .iter()
        .filter_map(|d| match d {
            Defense::Armor {
                region,
                protection,
                absorption,
                protection_modifier,
                absorption_modifier,
            } => Some((
                *region,
                protection + protection.abs() * protection_modifier * 0.01,
                (absorption + absorption.abs() * absorption_modifier * 0.01).min(100.0),
            )),
            _ => None,
        })
        .collect();
    let mut general: f32 = entries.iter().filter(|e| e.0.is_none()).map(|e| e.1).sum();
    // A piece's component / augment armor is part of the general entry for hits, but its slot's for the window.
    let pmod = p.combat_cache().defenses().iter().find_map(|d| match d {
        Defense::Armor {
            protection_modifier,
            ..
        } => Some(*protection_modifier),
        _ => None,
    });
    let moved = |x: f32| x + x.abs() * pmod.unwrap_or(0.0) * 0.01;
    for (_, x) in &p.slot_armor {
        general -= moved(*x);
    }
    let mut out = ArmorBreakdown::default();
    let mut total = general;
    for (row, region) in out.rows.iter_mut().zip(ARMOR_REGIONS) {
        let pieces = || entries.iter().filter(move |e| e.0 == Some(region));
        let armor: f32 = pieces().map(|e| e.1).sum::<f32>()
            + p.slot_armor
                .iter()
                .filter(|s| s.0 == region)
                .map(|s| moved(s.1))
                .sum::<f32>();
        let chance = rules
            .formulas
            .regions
            .iter()
            .find(|r| r.0 == region)
            .map_or(0.0, |r| r.1 as f32);
        let abs = if armor > 0.0 {
            pieces().map(|e| e.2).fold(0.0, f32::max)
        } else {
            0.0
        };
        total += chance * 0.01 * armor;
        *row = ArmorRow {
            armor: floor(general + armor),
            chance: chance as i32,
            absorption: floor(abs),
        };
    }
    out.total = floor(total);
    out
}
