//! The character sheet's Damage Per Second and its tooltip lines (`CharacterWindow::UpdatePage1` →
//! `Player::CalculateSkillDps`): the number is the left-mouse skill's, rounded; the rollover lists
//! the default skill (the weapon attack, or the first granted skill of an active shapeshift form:
//! `SkillManager::GetDefaultSkillId`) and both mouse skills; an unusable mouse skill falls back to that default.
//! The formulas are `gd_sim::dps`. The skill's cooldown reduction counts
//! only its unconditional values (`GetTotalSkillAttribute` without the chance roll).
//! The damage per hit of a mouse skill is the sum of its rollover lines ([`SheetDps::hits`]); the Weapon Damage row
//! combines the weapon attack's two hands (`CharacterWindow::CombineHandDamage`). `CharacterWindow::UpdatePage1`
//! also adds `Player::CalculateSkillDps` of each learned secondary of a mouse skill to that skill's number
//! (`Player::CalculateDps`, the item comparison's, does not). A `SkillSecondary` gets the character's attack speed
//! (`Character::GetAttackSpeed`) as its rate and no cooldown, so its result is the plain formula × 0.95:
//! `SkillActivatedSpell::CalculateDPS` (shared by `SkillSecondary_ForkLightning`, `…_AttackProjectileOrbiting`,
//! `…_AttackProjectileRing`, `…_AttackRadius`; `SkillSecondary_ChainLightning` only with `targetPrimary`) is the
//! main hand's average × the rate, `SkillSecondary_Tether::CalculateDPS` the average × 1000 /
//! `timeBetweenAttacks` × the rate, `SkillSecondary_BuffAttackRadiusDuration` the average per use; the other
//! classes add 0 ([`secondary_dps`]).
use crate::prelude::*;
use gd_formats::name::Name;
// The accumulator counts a global-chance "one of" group (Elemental Infusion's cold / fire /
// lightning burn) as its first attribute only (`DamageAttributeStore::AddDamageToAccumulator`),
// and a min-only flat next to a ranged one sums to a range (`fill_max`).
use anvil_app::InitDefault;
use anvil_ecs::change_detection::DetectChanges;
use gd_formats::arz::Record;
use gd_game_core::casting::{Caster, SLOT_LEFT, SLOT_RIGHT, default_attack};
use gd_game_core::character::{Character, anim_set_for};
use gd_game_core::data::GameData;
use gd_game_core::player::Loadout;
use gd_game_core::sheet_dps::Gear;
use gd_game_core::weapon_pool::SkillLinks;
use gd_sim::actor::{Profile, Rules, SkillUse, display_damage, display_damage_hands};
use gd_sim::anim::AnimType;
use gd_sim::dps::{
    Info, buff_radius_dps, channeled_dps, finale_dps, finish, spell_dps, spell_rate, spin_dps,
    weapon_dps, weapon_pool_dps, weapon_rate,
};
use gd_sim::equip::WeaponType;
use gd_sim::stats::level_value;

/// DPS values plus the display-name tags of the two mouse skills.
#[derive(Clone, Default, PartialEq)]
pub struct SheetDps {
    pub weapon: f32,
    /// The "Weapon Damage" row of the Damage Per Hit block: the weapon attack's two hand accumulators combined by
    /// `CharacterWindow::CombineHandDamage`.
    pub weapon_hit: (f32, f32),
    /// Main-hand and off-hand damage per hit (`CalculateSkillDps`'s two accumulators; off-hand zero
    /// without dual wield): the Weapon Damage rollover.
    pub weapon_hands: [(f32, f32); 2],
    /// See [`attacks_per_second`].
    pub attacks_per_second: f32,
    pub left: Option<(String, f32)>,
    pub right: Option<(String, f32)>,
    /// Damage per hit (min, max) of the left / right mouse skill: the sum of its [`Self::breakdown`] lines
    /// (`CharacterWindow::BuildSkillDamageRollover`: dual wielders' 0.75 × the two hands, secondaries included).
    pub hits: [(f32, f32); 2],
    /// (duration, type, min, max) lines of the LMB / RMB rollovers, learned secondaries merged in.
    pub breakdown: [Vec<(bool, gd_sim::attributes::CombatType, f32, f32)>; 2],
}

impl SheetDps {
    /// `CharacterWindow::UpdatePage2`'s skill rows: both rounded `(int)(x + 0.5)`,
    /// `tagFormatDash`, or just the minimum when min equals max or is 0.
    pub fn hit_text((min, max): (f32, f32)) -> String {
        let (a, b) = ((min + 0.5).floor() as i64, (max + 0.5).floor() as i64);
        if a == b || a == 0 {
            format!(a)
        } else {
            format!(a, " - ", b)
        }
    }

    /// The left-mouse skill's DPS (the weapon attack's when the slot is empty), or the right-mouse skill's when
    /// the left one is exactly 0 (`CharacterWindow::UpdatePage1`), `floor(x + 0.5)`.
    pub fn number(&self) -> String {
        let left = self.left.as_ref().map_or(self.weapon, |l| l.1);
        let dps = if left == 0.0 {
            self.right.as_ref().map_or(left, |r| r.1)
        } else {
            left
        };
        format!(Fixed((dps + 0.5).floor(), 0))
    }

    /// The DPS rollover's lines (`rolloverline5.tpl`): 2 the weapon attack's DPS, 3 / 4 the left /
    /// right mouse skill's with their names, each `floor(x + 0.5)`; 1 and 5 carry no number.
    pub fn roll_values(&self) -> gd_sim::sheet::RollValues {
        let round = |v: f32| (v + 0.5).floor();
        let mut r = gd_sim::sheet::RollValues::default();
        r.lines[1] = (round(self.weapon), 0.0);
        for (n, skill) in [(2, &self.left), (3, &self.right)] {
            if let Some((tag, dps)) = skill {
                r.lines[n] = (round(*dps), 0.0);
                r.labels[n] = Some(tag.clone());
            }
        }
        r
    }
}

pub struct Inputs<'a> {
    pub data: &'a GameData,
    pub rules: &'a Rules,
    pub profile: &'a Profile,
    pub loadout: &'a Loadout,
    /// The player's effective skills for `loadout`.
    pub effective: &'a gd_sim::skills::SkillBook,
    pub caster: &'a Caster,
    pub links: Option<&'a SkillLinks>,
    /// The player's record and animation set (the weapons' hand state).
    pub record: &'a str,
    pub anims: &'a gd_sim::anim::AnimSet,
}

/// `Player::CalculateAttackSpeed(1)` / the worn set's mean Attack animation duration.
fn weapon_attack_rate(i: &Inputs) -> f32 {
    let pc = i.data.db.get(i.record);
    let base = pc.as_ref().map_or(1.0, |r| {
        r.f32("characterAttackSpeed").unwrap_or(1.0)
            * (1.0 + r.f32("characterAttackSpeedModifier").unwrap_or(0.0) / 100.0)
    });
    let dur = attack_anim_duration(i.data, i.anims);
    weapon_rate(i.profile.speeds[1], base, dur)
}

/// Frames / fps / record speed, averaged over the variants.
fn attack_anim_duration(data: &GameData, set: &gd_sim::anim::AnimSet) -> f32 {
    set.slot(AnimType::Attack)
        .mean_duration(|p| data.clip_len(p))
}

/// The item tooltip's base attack speed factor (`CharAttributeVal_BaseAttackSpeed::CreateText`):
/// the reciprocal of the Attack slot's duration. PORT: the variants' mean with the record speed
/// folded in, where the engine uses the selected variant's raw rate; 1 without an animation.
pub fn weapon_anim_rate(data: &GameData, anims: &gd_sim::anim::AnimSet) -> f32 {
    let dur = attack_anim_duration(data, anims);
    if dur > 0.0 { 1.0 / dur } else { 1.0 }
}

/// `CharacterWindow::UpdatePage2`: `CalculateAttackSpeed(1) × 0.01 / UnarmedAnimSpeed`, then −5 %.
/// `Player::CalculateAttackSpeed(1)` is `GetAttackSpeed / base attack speed × (unarmed / weapon Attack animation
/// duration) × 100` and `Player::GetUnarmedAnimSpeed` is the unarmed set's `AnimationSet::GetAnimSpeed`, so the
/// row is [`weapon_attack_rate`] × 0.95: 1.50 unarmed or one-handed (19 frames at 30 fps), 1.36 with the 21-frame
/// sets, at 100 % attack speed.
pub fn attacks_per_second(i: &Inputs) -> f32 {
    let r = weapon_attack_rate(i);
    r + r * -0.05
}

/// Display-name tag, DPS, damage per hit (min, max), the two hands' damage per hit, damage lines.
type SkillValues = (
    String,
    f32,
    (f32, f32),
    [(f32, f32); 2],
    Vec<(bool, gd_sim::attributes::CombatType, f32, f32)>,
);

/// `Player::CalculateSkillDps` for one hotbar skill (the default attack when it cannot be used with
/// the worn weapons or is unknown).
fn skill_dps(i: &Inputs, skill: Sym, with_secondaries: bool) -> Option<SkillValues> {
    let data = i.data;
    let usable = |s: Sym| {
        data.db
            .get_sym(s)
            .filter(|r| i.links.is_none_or(|l| l.weapons_allow(data.db, r, s)))
    };
    // The rollover's secondaries are the hotbar skill's own learned ones, even when its damage
    // falls back to the default attack (`CharacterWindow::BuildSkillDamageRollover`).
    let secondary_recs: Vec<(&Record, usize)> = i
        .links
        .and_then(|l| l.secondaries.get(&skill))
        .into_iter()
        .flatten()
        .filter_map(|(s, li)| data.db.get_sym(*s).map(|r| (r, *li)))
        .collect();
    let level = usable(skill)
        .map(|r| (r, i.loadout.skill_level(data.db, i.effective, skill)))
        .filter(|(_, l)| *l > 0);
    let (skill, rec, level) = match level {
        Some((r, l)) => (skill, r, l),
        _ => {
            let d = default_skill(i);
            (
                d,
                data.db.get_sym(d)?,
                i.loadout.skill_level(data.db, i.effective, d).max(1),
            )
        }
    };
    let li = (level - 1) as usize;
    // Wrapper skills keep their data in `buffSkillName`.
    let data_rec = gd_sim::skills::profile_name(rec)
        .and_then(|n| data.db.get(n))
        .unwrap_or(rec);
    let mods: Vec<(&Record, usize)> = i
        .links
        .map(|l| {
            l.mods_of(skill)
                .iter()
                .filter_map(|(m, ml)| data.db.get_sym(*m).map(|r| (r, *ml)))
                .collect()
        })
        .unwrap_or_default();
    let use_for = || {
        let mut u = SkillUse::new(data_rec, li);
        u.mods = &mods;
        u.hands = i.links.map(|l| l.hands);
        u
    };
    let (min1, max1) = display_damage(i.rules, i.profile, &Some(use_for()));
    let sum = |k: &str| {
        level_value(data_rec, k, li).unwrap_or(0.0)
            + mods
                .iter()
                .map(|&(r, l)| level_value(r, k, l).unwrap_or(0.0))
                .sum::<f32>()
    };
    let cooldown = sum("skillCooldownTime");
    // `GetTotalSkillAttribute(skillCooldownReduction, false)`: the skill's own (record + modifiers) without the
    // chance-gated values (`SkillAttribute::GetTotalValue` puts a chance strictly between 0 and 100 in the rolled
    // part, which the sheet leaves out), `|v| * (modifier * 0.01) + v`, plus the character's.
    let fixed = |k: &str, chance: &str| {
        let one = |r: &Record, l: usize| {
            let c = level_value(r, chance, l).unwrap_or(0.0);
            if c > 0.0 && c < 100.0 {
                0.0
            } else {
                level_value(r, k, l).unwrap_or(0.0)
            }
        };
        one(data_rec, li) + mods.iter().map(|&(r, l)| one(r, l)).sum::<f32>()
    };
    let cdr = (i
        .profile
        .skill_attribute(gd_sim::actor::SkillAttr::CooldownReduction)
        + gd_sim::actor::skill_attribute_value(
            fixed("skillCooldownReduction", "skillCooldownReductionChance"),
            fixed(
                "skillCooldownReductionModifier",
                "skillCooldownReductionModifierChance",
            ),
        ))
        * 0.01;
    let mut info = Info {
        min: [min1, 0.0],
        max: [max1, 0.0],
        cooldown,
        cooldown_reduction: cdr,
        active_duration: sum("skillActiveDuration"),
        ..Default::default()
    };
    let (anim, weapon) = gd_sim::skills::skill_class(rec).anim?;
    let dual_off = (weapon
        && i.links
            .and_then(|l| l.hands.1)
            .is_some_and(|t| !matches!(t, WeaponType::Shield | WeaponType::Offhand)))
    .then(|| i.profile.off_hand())
    .flatten();
    let secondaries = secondary_recs
        .iter()
        .map(|&(r, li)| {
            let mut u = SkillUse::new(r, li);
            u.hands = i.links.map(|l| l.hands);
            u
        })
        .collect();
    let breakdown = gd_sim::actor::display_breakdown_with_secondaries(
        i.rules,
        i.profile,
        dual_off,
        &Some(use_for()),
        secondaries,
    );
    let set = i.anims;
    let speeds = i.profile.speeds;
    let class = rec.class;
    // `timeBetweenAttacks` (ms): an int the channelled classes load from their record (default 100).
    info.time_between_attacks = data_rec.i32("timeBetweenAttacks").unwrap_or(100) as f32;
    let dps = if weapon {
        info.dual = i
            .links
            .and_then(|l| l.hands.1)
            .is_some_and(|t| !matches!(t, WeaponType::Shield | WeaponType::Offhand));
        if info.dual
            && let Some(off) = dual_off
        {
            let ((a, b), (c, d)) = display_damage_hands(i.rules, i.profile, off, &Some(use_for()));
            (info.min, info.max) = ([a, c], [b, d]);
        }
        let rate = weapon_attack_rate(i);
        info.rate = rate;
        // `Player::CalculateSkillDps` swaps the charged pool skills for their linked `Skill_WPAttack` (a
        // `SkillActivatedWeapon`); the other pool classes use `SkillActivatedWeaponPool::CalculateDPS`.
        if class == "Skill_WeaponPool_ChargedFinale" {
            // `Player::CalculateDps` / `CharacterWindow::UpdatePage1` pass the weapon attack's damage in.
            let [(m1, x1), (m2, x2)] = skill_dps(i, default_skill(i), false)?.3;
            (info.base_min, info.base_max) = ([m1, m2], [x1, x2]);
            finale_dps(&info)
        } else if matches!(
            class,
            "Skill_WeaponPool_BasicAttack" | "Skill_WeaponPool_Default"
        ) {
            weapon_pool_dps(&info)
        } else {
            weapon_dps(&info)
        }
    } else {
        info.rate = if class == "Skill_AttackRadiusSpin" {
            speeds[1]
        } else {
            0.0
        };
        if class != "Skill_AttackRadiusSpin" {
            let special = i
                .loadout
                .skills
                .special_animation(data.db, data.skill_trees(), skill);
            let entry = special
                .and_then(|n| {
                    set.specials
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(n))
                        .and_then(|(_, s)| s.entries.first())
                })
                .or_else(|| set.slot(anim).entries.first());
            if let Some((n, fps)) = entry.and_then(|e| data.clip_len(e.path.as_str())) {
                info.rate = spell_rate(speeds[2], n, fps).unwrap_or(0.0);
                info.cast_speed = speeds[2];
            }
        }
        match class {
            "Skill_AttackRadiusSpin" => spin_dps(&info),
            "Skill_AttackSpellCone"
            | "Skill_AttackSpellDrain"
            | "Skill_AttackSpellBeam"
            | "Skill_AttackRadiusGrow" => channeled_dps(&info),
            "Skill_BuffAttackRadiusToggled" | "SkillSecondary_BuffAttackRadiusDuration" => {
                buff_radius_dps(&info)
            }
            // `SkillActivatedBuffSelf::CalculateDPS`.
            "Skill_BuffRadius"
            | "Skill_BuffRadiusToggled"
            | "Skill_OnHitAttackRadius"
            | "Skill_OnHitBuffSelf"
            | "Skill_RefreshCooldown" => 0.0,
            _ => spell_dps(&info),
        }
    };
    anvil_platform::debug!(
        "sheet dps ",
        skill,
        ": damage ",
        Fixed(min1, 0),
        "-",
        Fixed(max1, 0),
        " off ",
        Fixed(info.min[1], 0),
        "-",
        Fixed(info.max[1], 0),
        " rate ",
        Fixed(info.rate, 3),
        " cooldown ",
        cooldown,
        " cdr ",
        cdr,
        " -> ",
        Fixed(dps, 1)
    );
    let hands = [(info.min[0], info.max[0]), (info.min[1], info.max[1])];
    // `CharacterWindow::BuildSkillDamageRollover`: the damage per hit is the sum of the rollover's lines
    // (`SkillRollover::BuildDamageLines` adds each line's `CalculateDPS` result), secondaries included.
    let hit = breakdown
        .iter()
        .fold((0.0, 0.0), |(a, b), l| (a + l.2, b + l.3));
    let secondary: f32 = if with_secondaries {
        secondary_recs
            .iter()
            .map(|&(r, l)| secondary_dps(i, r, l))
            .sum()
    } else {
        0.0
    };
    Some((
        rec.str("skillDisplayName").unwrap_or_default().to_owned(),
        finish(dps, cooldown, cdr) + secondary,
        hit,
        hands,
        breakdown,
    ))
}

/// `Player::CalculateSkillDps` of a learned secondary, added to its parent mouse skill's number: no cooldown, the
/// character's attack speed as the rate, then the no-cooldown 5 % cut ([`finish`]).
fn secondary_dps(i: &Inputs, rec: &Record, li: usize) -> f32 {
    let mut u = SkillUse::new(rec, li);
    u.hands = i.links.map(|l| l.hands);
    let (min, max) = display_damage(i.rules, i.profile, &Some(u));
    let info = Info {
        min: [min, 0.0],
        max: [max, 0.0],
        rate: i.profile.speeds[1],
        ..Default::default()
    };
    let dps = match rec.class {
        "SkillSecondary_ForkLightning"
        | "SkillSecondary_AttackProjectileOrbiting"
        | "SkillSecondary_AttackProjectileRing"
        | "SkillSecondary_AttackRadius" => spell_dps(&info),
        "SkillSecondary_ChainLightning" if rec.i32("targetPrimary").unwrap_or(0) != 0 => {
            spell_dps(&info)
        }
        "SkillSecondary_Tether" => {
            (min + max) * 500.0 / rec.i32("timeBetweenAttacks").unwrap_or(100) as f32 * info.rate
        }
        "SkillSecondary_BuffAttackRadiusDuration" => buff_radius_dps(&Info {
            active_duration: level_value(rec, "skillActiveDuration", li).unwrap_or(0.0),
            ..info
        }),
        _ => 0.0,
    };
    finish(dps, 0.0, 0.0)
}

/// `SkillManager::GetDefaultSkillId(0)`: the first granted skill of the active shapeshift form (the sub skills of
/// the first parent skill that is on), else the weapon attack.
fn default_skill(i: &Inputs) -> Sym {
    i.loadout
        .form
        .is_some()
        .then(|| i.loadout.granted.first().map(|g| g.0))
        .flatten()
        .unwrap_or_else(default_attack)
}

pub fn calculate(i: &Inputs) -> SheetDps {
    // The weapon attack's line is the default skill's (a form's first granted skill).
    let w = skill_dps(i, default_skill(i), false);
    let (weapon, weapon_hands) = w.map_or((0.0, [(0.0, 0.0); 2]), |w| (w.1, w.3));
    // The Weapon Damage row: `CharacterWindow::CombineHandDamage` of the attack's two hand accumulators.
    let weapon_hit = gd_sim::sheet::both_hands(weapon_hands[1], weapon_hands[0], true);
    let slot = |n: usize| i.caster.slots[n].filter(|s| !s.as_str().is_empty());
    let one = |n: usize| slot(n).and_then(|s| skill_dps(i, s, true));
    let split = |v: Option<SkillValues>| match v {
        Some((tag, dps, hit, _, lines)) => (Some((tag, dps)), hit, lines),
        None => (None, (0.0, 0.0), Vec::new()),
    };
    let ((left, left_hit, left_lines), (right, right_hit, right_lines)) =
        (split(one(SLOT_LEFT)), split(one(SLOT_RIGHT)));
    SheetDps {
        weapon,
        weapon_hit,
        weapon_hands,
        attacks_per_second: attacks_per_second(i),
        left,
        right,
        hits: [left_hit, right_hit],
        breakdown: [left_lines, right_lines],
    }
}

/// Refreshed by [`update`] at most twice a second, the engine's character window rate.
#[derive(Default)]
pub struct SheetDpsValues(pub SheetDps);
anvil_ecs::resources!(SheetDpsValues);

pub struct UpdateState {
    wait: f32,
    /// The profile last seen ([`gd_game_core::combat::Profiles::key`]).
    profile: Option<(u32, u32)>,
    slots: [Option<Sym>; gd_game_core::casting::SLOTS],
    dirty: bool,
}

/// Dirty until the first computation.
impl Default for UpdateState {
    fn default() -> Self {
        Self {
            wait: 0.0,
            profile: None,
            slots: [None; gd_game_core::casting::SLOTS],
            dirty: true,
        }
    }
}

/// Recomputes when the profile, hotbar, skills or gear changed, at most twice a second, once the
/// combat rules are loaded.
pub fn update(
    profiles: crate::prelude::Res<crate::prelude::Profiles>,
    mut fresh: gd_game_core::session::NewSession,
    time: crate::prelude::Res<crate::prelude::Time>,
    data: crate::prelude::Res<GameData>,
    rules: crate::prelude::Res<gd_game_core::rules::CombatRules>,
    q: crate::prelude::Query<
        (
            &gd_game_core::combat::Combatant,
            crate::prelude::Ref<Loadout>,
            crate::prelude::Ref<gd_game_core::player::EffectiveSkills>,
            &Caster,
            Option<crate::prelude::Ref<SkillLinks>>,
            &Character,
        ),
        crate::prelude::With<gd_game_core::player::Player>,
    >,
    mut out: crate::prelude::ResMut<SheetDpsValues>,
    mut state: crate::prelude::Local<UpdateState>,
) {
    if fresh.begun() {
        *state = Default::default();
    }
    state.wait -= time.delta_secs();
    let Some((cb, loadout, effective, caster, links, character)) = q.single() else {
        return;
    };
    let ptr = profiles.key(cb.profile);
    if loadout.is_changed()
        || effective.is_changed()
        || links.as_ref().is_some_and(|l| l.is_changed())
        || Some(ptr) != state.profile
        || caster.slots != state.slots
    {
        state.dirty = true;
    }
    if state.wait > 0.0 || !state.dirty {
        return;
    }
    state.wait = 0.5;
    state.profile = Some(ptr);
    state.slots = caster.slots;
    state.dirty = false;
    let v = calculate(&Inputs {
        data: &data,
        rules: &rules.0,
        profile: &profiles[cb.profile],
        loadout: &loadout,
        effective: &effective,
        caster,
        links: links.as_deref(),
        record: character.record.as_str(),
        anims: character.anims,
    });
    if v != out.0 {
        anvil_platform::info!("sheet DPS: weapon ", Fixed(v.weapon, 0));
        out.0 = v;
    }
}

pub struct SheetDpsPlugin;

impl crate::prelude::Plugin for SheetDpsPlugin {
    fn build(&self, app: &mut crate::prelude::App) {
        use crate::prelude::{IntoScheduleConfigs, resource_exists};
        app.init_default::<SheetDpsValues>().add_systems(
            crate::prelude::Update,
            update
                .run_if(resource_exists::<GameData>)
                .run_if(resource_exists::<gd_game_core::rules::CombatRules>)
                .after(gd_game_core::player::PlayerSet),
        );
    }
}

/// `Player::CalculateDps` of the primary hot slot, or the weapon attack's without one.
pub fn primary_dps(i: &Inputs) -> f32 {
    i.caster.slots[SLOT_LEFT]
        .filter(|s| !s.as_str().is_empty())
        .and_then(|s| skill_dps(i, s, false))
        .or_else(|| skill_dps(i, default_skill(i), false))
        .map_or(0.0, |v| v.1)
}

/// `GetUIDisplayText_DPS` (`Player::CompareItems`): the hovered weapon equipped into the main hand,
/// `Player::CalculateDps` of the primary skill before / after, each rounded half up, subtracted.
/// `with_components`: the Ctrl state (no Ctrl strips the compared items' components and augments).
/// Profile, animation set and skill links are rebuilt from the tried gear.
pub fn compare_dps(i: &Inputs, now: &Gear, with: &Gear, with_components: bool) -> Option<f32> {
    let trees = i.data.skill_trees();
    let dps = |g: &Gear| -> Option<f32> {
        let data = i.data;
        let mut items = g.items.clone();
        if !with_components {
            for it in &mut items {
                it.relic_name = Name::EMPTY;
                it.augment_name = Name::EMPTY;
            }
        }
        let mut loadout = i.loadout.clone();
        loadout.wear_items(data.db, items);
        let effective = loadout.effective_skills(data.db, trees);
        let profile = loadout.profile(data, i.rules, i.profile.level)?;
        let rec = data.db.get(i.record)?;
        // The main hand is the first weapon of the gear (`Inventory::weapon_gear` puts it before the off hand).
        let right = g
            .items
            .iter()
            .find(|it| {
                data.db
                    .get(&it.base_name)
                    .is_some_and(|r| r.class.starts_with("Weapon"))
            })
            .map_or(g.hands.0, |main| {
                gd_sim::equip::hand_state_right(data.db, main, g.hands.0)
            });
        let anims = anim_set_for(
            data,
            rec,
            gd_sim::equip::HandState::from_weapons(
                right.filter(|_| g.hands.0.is_some()),
                g.hands.1,
            ),
        );
        let links = gd_game_actors::weapon_pool::build_links(
            data,
            trees,
            &loadout,
            &loadout.items,
            g.hands,
        );
        let v = primary_dps(&Inputs {
            profile: &profile,
            loadout: &loadout,
            effective: &effective,
            links: Some(&links),
            anims,
            ..*i
        });
        Some((v + 0.5).floor())
    };
    Some(dps(with)? - dps(now)?)
}
