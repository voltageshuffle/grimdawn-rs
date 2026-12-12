//! Potion skills (`Skill_ChargePotion`: the default health / energy potion with its container and modifiers) and
//! the `OneShot_*` items' `Character::TakeBonus`.
//!
//! `Skill_ChargePotion::TargetResult`: the shield of `absorbShieldPercentHealth` (summed over the potion and its
//! modifiers) × potency % is a percentage of the user's current life (`Character`'s life, read before the potion's
//! restore lands), not of max life. The cooldown (`Skill::StartCooldown` → `Skill::GetCooldownTime`) is
//! `skillCooldownTime` summed over the potion and its container / modifiers (a tincture container's is negative),
//! × (1 − the skill's own `skillCooldownReduction` and the character's); only a `potionModifier` skill's own cooldown
//! skips the reduction. With the Forgotten Gods expansion loaded `HotSlotOptionPotionSkill::Activate` no longer
//! refuses a potion at full life / energy.
//!
//! A potion's `SkillSecondary` skills (explosive, electrified, the buff wrappers) take the potion's potency as
//! `Skill::GetPotionScale` (`gd_sim::skills::potion_scale`, held in `SkillLinks::potion_scale`): their own damage and
//! weapon % in `combat::hits`, their buff's `skillActivePercentLifeCost` in `Loadout::active_costs`.

use super::*;

/// `Character::TakeBonus` of a `OneShot_*` item's bonus fields: `life_pts` + `life_pct` % of max life and
/// `mana_pct` % of max energy at once, `life_slow` % of max life into the restore pool.
#[allow(clippy::too_many_arguments)] // the bonus fields and the target's state, passed flat
pub fn take_bonus(
    profiles: &Profiles,
    data: &GameData,
    commands: &mut Commands,
    e: Entity,
    cb: &mut Combatant,
    caster: &mut Caster,
    pools: Option<&PotionOverTime>,
    (life_pts, life_pct, life_slow, mana_pct): (f32, f32, f32, f32),
) {
    let sheet = &profiles[cb.profile].sheet;
    let (life_max, energy_max, energy_cap) = (sheet.life, sheet.energy, sheet.usable_energy());
    let h = 1.0 + sheet.heal_increase * 0.01;
    let heal = bonus_life(sheet, life_pts, life_pct);
    let gain = energy_max * mana_pct * 0.01;
    let slow_life = life_max * life_slow * 0.01 * h;
    cb.life = (cb.life + heal).min(life_max);
    caster.energy = (caster.energy + gain).min(energy_cap);
    if slow_life > 0.0 {
        let (_, life_cap, _, _) = resource_behavior(data);
        let old = pools.map_or(0.0, |p| p.life);
        commands.entity(e).try_put(PotionOverTime {
            life: (old + slow_life).min(life_cap * life_max),
            energy: pools.map_or(0.0, |p| p.energy),
        });
    }
}

#[allow(clippy::type_complexity)] // ECS query tuple
#[allow(clippy::too_many_arguments)] // ECS system params, one per input
pub fn potions(
    profiles: Res<Profiles>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut requests: MessageReader<UsePotion>,
    data: Res<GameData>,
    mut q: Query<
        (
            Entity,
            &mut Caster,
            &mut Combatant,
            &Transform,
            Option<&gd_game_core::weapon_pool::SkillLinks>,
            Option<&PotionOverTime>,
        ),
        (With<Player>, Without<Dead>),
    >,
    mut commands: Commands,
    mut activations: MessageWriter<crate::secondary::Activate>,
    #[cfg(feature = "dev")] time: Res<Time>,
    #[cfg(feature = "dev")] mut scripted: Local<Option<(f32, Vec<(f32, bool)>)>>,
    #[cfg(feature = "dev")] mut fresh: gd_game_core::session::NewSession,
) {
    #[cfg(feature = "dev")]
    if fresh.begun() {
        *scripted = None;
    }
    let request = requests.read().last().copied();
    let Some((e, mut caster, mut cb, tf, links, pools)) = q.single_mut() else {
        return;
    };
    #[cfg(feature = "dev")]
    let test = {
        let st = scripted.get_or_insert_with(|| (0.0, hooks.gameplay.potion.clone()));
        st.0 += time.delta_secs();
        let now = st.0;
        st.1.iter()
            .position(|(t, _)| now >= *t)
            .map(|i| st.1.remove(i).1)
    };
    #[cfg(not(feature = "dev"))]
    let test: Option<bool> = None;
    let skill = if request == Some(UsePotion::Health) || test == Some(true) {
        health_potion()
    } else if request == Some(UsePotion::Energy) || test == Some(false) {
        energy_potion()
    } else {
        return;
    };
    let Some(rec) = data.db.get_sym(skill) else {
        return;
    };
    let mods: Vec<(&Record, usize)> = links
        .map(|l| {
            l.mods_of(skill)
                .iter()
                .filter_map(|(m, li)| data.db.get_sym(*m).map(|r| (r, *li)))
                .collect()
        })
        .unwrap_or_default();
    let base = |k: &str| level_f(rec, k, 0);
    let from_mods = |k: &str| mods.iter().map(|(r, li)| level_f(r, k, *li)).sum::<f32>();
    let total = |k: &str| base(k) + from_mods(k);
    let max_charges = total("cooldownCharges").max(1.0) as u32;
    if !caster.cooldowns.usable(skill) {
        info!(
            "potion cooling down ({:.1} s)",
            caster.cooldowns.get(skill).copied().unwrap_or(0.0)
        );
        // `HotSlotOptionPotion::Activate`: an undrinkable potion says so while its bar is not full.
        let sheet = &profiles[cb.profile].sheet;
        let (id, short) = if skill == health_potion() {
            ("1", cb.life.max(0.0) < sheet.life)
        } else {
            ("2", caster.energy.max(0.0) < sheet.usable_energy())
        };
        if short {
            commands.write_message(crate::error_vox::ErrorVox::new(
                crate::error_vox::VoxKind::ItemCooldown,
                id,
            ));
        }
        return;
    }
    let potency = 1.0 + (total("modifierPotency") + total("potionTransfusion")) * 0.01;
    let sheet = &profiles[cb.profile].sheet;
    let (life_max, energy_max, energy_cap) = (sheet.life, sheet.energy, sheet.usable_energy());
    let h = 1.0 + sheet.heal_increase * 0.01;
    // The potion's own fields (none with transfusion; infusion moves the instant parts into the pool), then each
    // modifier's × potency.
    let infusion = total("potionInfusion");
    let own = |k: &str| {
        if total("potionTransfusion") > 0.0 {
            0.0
        } else {
            base(k)
        }
    };
    let (mut life_pct, mut life_flat, mut life_slow, mut mana_flat, mut mana_pct, mut mana_slow) = (
        own("skillLifePercent"),
        own("skillLifeBonus"),
        own("skillLifePercentSlow"),
        own("skillManaBonus"),
        own("skillManaPercent"),
        own("skillManaPercentSlow"),
    );
    let mut mana_flat_slow = 0.0;
    if infusion > 0.0 {
        let m = 1.0 + infusion * 0.01;
        (life_flat, life_slow, mana_flat_slow, mana_slow) = (
            life_flat * m,
            life_slow + life_pct * m,
            mana_flat * m,
            mana_slow + mana_pct * m,
        );
        (life_pct, mana_flat, mana_pct) = (0.0, 0.0, 0.0);
    }
    let from = |k: &str| from_mods(k) * potency;
    let (life_pct, life_flat, life_slow) = (
        life_pct + from("skillLifePercent"),
        life_flat + from("skillLifeBonus"),
        life_slow + from("skillLifePercentSlow"),
    );
    let (mana_flat, mana_pct, mana_slow) = (
        mana_flat + from("skillManaBonus"),
        mana_pct + from("skillManaPercent"),
        mana_slow + from("skillManaPercentSlow"),
    );
    let heal = bonus_life(sheet, 0.0, life_pct);
    let gain = mana_flat + energy_max * mana_pct * 0.01;
    let slow_life = (life_flat + life_max * life_slow * 0.01) * h;
    let slow_energy = mana_flat_slow + energy_max * mana_slow * 0.01;
    // `Skill_ChargePotion::TargetResult` reads the shield's life base (the current life) before the bonus lands.
    let life_before = cb.life;
    cb.life = (cb.life + heal).min(life_max);
    caster.energy = (caster.energy + gain).min(energy_cap);
    if slow_life > 0.0 || slow_energy > 0.0 {
        let (_, life_cap, _, mana_cap) = resource_behavior(&data);
        let (old_life, old_energy) = pools.map_or((0.0, 0.0), |p| (p.life, p.energy));
        commands.entity(e).try_put(PotionOverTime {
            life: (old_life + slow_life).min(life_cap * life_max),
            energy: (old_energy + slow_energy).min(mana_cap * energy_cap),
        });
    }
    let absorb = ((total("absorbShieldPercentHealth") * potency * 0.01) as f64
        * life_before.max(0.0) as f64) as f32;
    if absorb > 0.0 {
        // No qualifying types: every type (`Skill_ChargePotion::ModifyDamage`).
        let shield = Shield {
            skill,
            absorb: gd_sim::combat::Absorb {
                pct: 0.0,
                flat: absorb,
                pool: true,
                types: Vec::new(),
            },
            left: None,
            kind: ShieldKind::Potion(absorb),
        };
        commands.queue(move |w: &mut World| {
            if let Some(mut s) = w.get_mut::<Shields>(e) {
                s.add(shield);
            }
        });
    }
    info!(
        "{}: +{heal:.0} life, +{gain:.0} energy, pooled +{slow_life:.0} / +{slow_energy:.0}, shield {absorb:.0} ({} modifiers)",
        skill.as_str().rsplit('/').next().unwrap_or(""),
        mods.len()
    );
    // `Skill::StartCooldown` → `Skill::GetCooldownTime`: `skillCooldownTime` summed over the potion and its
    // container / modifiers (a tincture's is negative) × (1 − the skill's and the character's cooldown reduction).
    let cdr = gd_game_core::casting::own_skill_attribute(
        core::iter::once((rec, 0)).chain(mods.iter().copied()),
        "skillCooldownReduction",
    ) + profiles[cb.profile].skill_attribute(gd_sim::actor::SkillAttr::CooldownReduction);
    caster.cooldowns.start(
        skill,
        total("skillCooldownTime") * (1.0 - cdr * 0.01),
        max_charges,
    );
    activations.write(crate::secondary::Activate {
        caster: e,
        skill,
        targets: Vec::new(),
        point: tf.translation,
        mode: crate::secondary::Mode::Normal,
        level_index: 0,
    });
    if let Some(fx) = gd_game_core::skill_fx::activated_aura(rec) {
        spawn_fx(
            &mut commands,
            &data,
            fx,
            Transform::from_translation(tf.translation + Vec3::Y),
        );
    }
}

/// The life half of the restore pool's release (`CharacterBio::Update`); the energy half is in the single energy
/// expression of [`super::caster::regen_and_cooldowns`].
#[inline(never)]
pub(super) fn potion_over_time(
    profiles: Res<Profiles>,
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    mut q: Query<(Entity, &mut PotionOverTime, &mut Combatant), Without<Dead>>,
) {
    let dt = time.delta_secs();
    let (life_feed, _, _, _) = resource_behavior(&data);
    for (e, mut p, mut cb) in &mut q {
        let sheet = &profiles[cb.profile].sheet;
        let life = (sheet.life / life_feed * dt).min(p.life);
        p.life -= life;
        cb.life = (cb.life + life).min(profiles[cb.profile].sheet.life);
        if p.life <= 0.0 && p.energy <= 0.0 {
            commands.entity(e).try_strip::<PotionOverTime>();
        }
    }
}

#[cfg(feature = "dev")]
pub(super) fn fx_test(
    hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    time: Res<Time>,
    mut t: Local<f32>,
    data: Res<GameData>,
    players: Query<&Transform, With<Player>>,
) {
    let Some(rec) = hooks.gameplay.fx_test.as_deref().map(Sym::new) else {
        return;
    };
    let Some(p) = players.single() else { return };
    *t -= time.delta_secs();
    if *t <= 0.0 {
        *t = 2.0;
        spawn_fx(
            &mut commands,
            &data,
            rec,
            Transform::from_translation(p.translation + Vec3::new(2.0, 1.0, 0.0)),
        );
    }
}
