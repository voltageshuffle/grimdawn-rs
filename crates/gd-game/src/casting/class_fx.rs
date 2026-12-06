//! Base visuals of the channelled cone / spin / grow skills and the charged-scaling charge effect
//! (records: [`crate::skill_fx`]'s `cone_effect` / `spin_aura` / `grow_effect` / `charge_aura`).
//! - Cone (`Skill_AttackSpellCone::ActivateNow`, `Update`, `StopEmitting`, `GetValidTarget`,
//!   `GetMaxConeLength`): created at activation, emitting after `coneDelay` s (the main player's;
//!   others' at once). Each update it is placed in the world (not attached) at the caster's
//!   `emitPointName` (default `L Hand`) with forward `(fwd.x, slope, fwd.z)`, `slope` the y of the
//!   normalised aim - emit point ([`cone_slope`]); the aim is the living target's `Target` point,
//!   else the used point raised by half the caster's height; each re-request retargets it. Its
//!   length grows `travelSpeed` m/s up to `GetMaxConeLength`. The stop retracts it (state 3, 4): it
//!   stays put, still emitting, while the retract grows `travelSpeed * 0.002` m/ms up to the length;
//!   then `StopEmitting` + `SetSelfRemove`.
//!   Strikes: the entry's timer (`timeBetweenAttacks` / cast speed; `ActivateNow` pays the energy
//!   once) runs while emitting and retracting; each strike hits the foes in the frustum from the
//!   retract to the length, no secondaries; the current (not retracting) entry pays each strike and
//!   stops the channel when the energy left is under the cost.
//! - Spin (`Skill_AttackRadiusSpin::ApplyCastVisualEffects`): the aura attached once at the
//!   character's origin, started while spinning, removed at the stop.
//! - Grow (`Skill_AttackRadiusGrow::ApplyCastVisualEffects`): at each `radiusEffectSize` step the old
//!   effect stops emitting and the step's effect is added in the world at the caster's coords,
//!   rotation cleared (not attached).
//! - Charge (`Skill_WeaponPool_ChargedScaling::SetChargeEffect`): the shown effect stops; with
//!   charges the level's effect is added and started.
//!
//! PORT: channels are the player's; a charge effect is spawned anew at each change instead of
//! restarting a cached one. The cone's forward is the caster's rotation pitched by `atan(slope)`
//! ([`cone_rotation`]): the engine's unnormalised forward row is a shear a `Transform` cannot hold.
use super::*;
use gd_game_core::visuals::{EffectSpec, StopEmitting};

/// A cone entry retracts (one not emitting yet goes); the others stop emitting.
fn stop(commands: &mut Commands, cones: &mut Cones, fx: Option<Entity>) {
    let Some(f) = fx else { return };
    match cones.get_mut(f) {
        Ok((_, mut c)) => c.retract = c.retract.or(Some(0.0)),
        Err(_) => {
            commands.entity(f).try_put(StopEmitting);
        }
    }
}

type Cones<'w, 's> = Query<'w, 's, (Entity, &'static mut ConeFx)>;

struct ConeCaster<'a> {
    tf: &'a Transform,
    character: &'a Character,
    point: &'a str,
    ch: &'a Channel,
    target: Option<Vec3>,
}

/// Returns the emit point, aim point, effect rotation and `GetMaxConeLength`.
fn cone_frame(
    data: &GameData,
    coll: &crate::collision::WorldCollision,
    rec: &Record,
    c: ConeCaster,
) -> (Vec3, Vec3, Quat, f32) {
    let ConeCaster {
        tf,
        character,
        point,
        ch,
        target,
    } = c;
    let emit = tf.transform_point(character.posed_point(point).unwrap_or(Vec3::Y));
    let half_height = data
        .db
        .get(&character.record)
        .and_then(|r| r.f32("actorHeight"))
        .unwrap_or(0.0)
        * character.scale
        * 0.5;
    let range = level_f(rec, "maxRange", ch.level_index);
    let aim = target
        .or_else(|| ch.aim.map(|a| a + Vec3::Y * half_height))
        .unwrap_or(emit + tf.rotation * Vec3::Z * range.max(1.0));
    let rotation = cone_rotation(tf.rotation, cone_slope(emit, aim));
    let max = if range > 0.0 {
        max_beam_length(coll, emit, rotation * Vec3::Z, range).0
    } else {
        0.0
    };
    (emit, aim, rotation, max)
}

pub(super) fn channel_charge_fx(
    mut s: ParamSet<(
        (
            Commands,
            Res<Time>,
            Res<GameData>,
            Res<crate::collision::WorldCollision>,
            Query<(
                Entity,
                &Transform,
                &Character,
                Option<&Channel>,
                Option<&mut ChannelFx>,
                Option<&gd_game_core::weapon_pool::SkillLinks>,
                Option<&Loadout>,
                Option<&mut Caster>,
            )>,
            Query<(&Transform, &Character), Without<Dead>>,
            Cones,
            Query<&mut Transform, (With<EffectSpec>, Without<Character>)>,
            Query<
                (
                    Entity,
                    &GlobalTransform,
                    &Combatant,
                    crate::combat::VictimSide,
                ),
                Without<Dead>,
            >,
            Query<crate::combat::SideData>,
            MessageWriter<SkillHit>,
        ),
        (
            Commands,
            Res<GameData>,
            Query<(
                Entity,
                &gd_game_core::weapon_pool::PoolCharges,
                Option<&mut ChargeFx>,
                Option<&gd_game_core::weapon_pool::SkillLinks>,
                Option<&Loadout>,
            )>,
        ),
    )>,
) {
    let (a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10) = s.p0();
    channel_fx(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10);
    let (a0, a1, a2) = s.p1();
    charge_fx(a0, a1, a2);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn channel_fx(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    coll: Res<crate::collision::WorldCollision>,
    mut q: Query<(
        Entity,
        &Transform,
        &Character,
        Option<&Channel>,
        Option<&mut ChannelFx>,
        Option<&gd_game_core::weapon_pool::SkillLinks>,
        Option<&Loadout>,
        Option<&mut Caster>,
    )>,
    targets: Query<(&Transform, &Character), Without<Dead>>,
    mut cones: Cones,
    mut placed: Query<&mut Transform, (With<EffectSpec>, Without<Character>)>,
    foes: Query<
        (
            Entity,
            &GlobalTransform,
            &Combatant,
            crate::combat::VictimSide,
        ),
        Without<Dead>,
    >,
    sides: Query<crate::combat::SideData>,
    mut hits: MessageWriter<SkillHit>,
) {
    let dt = time.delta_secs();
    for (e, tf, character, ch, fx, links, loadout, mut caster) in &mut q {
        let ch = ch.filter(|c| {
            data.db.get(c.skill.as_str()).is_some_and(|r| {
                matches!(
                    r.class.as_str(),
                    "Skill_AttackSpellCone" | "Skill_AttackRadiusSpin" | "Skill_AttackRadiusGrow"
                )
            })
        });
        let Some(ch) = ch else {
            if let Some(fx) = fx {
                stop(&mut commands, &mut cones, fx.fx);
                commands.entity(e).try_strip::<ChannelFx>();
            }
            continue;
        };
        let Some(rec) = data.db.get(ch.skill.as_str()) else {
            continue;
        };
        let mods = gd_game_core::skill_fx::override_mods(
            &data.db,
            links,
            loadout.map(|l| &l.skills),
            ch.skill,
        );
        // `GetValidTarget`: a living character target's `Target` point.
        let target = ch
            .target
            .and_then(|t| targets.get(t).ok())
            .map(|(ttf, tch)| ttf.transform_point(tch.posed_point("Target").unwrap_or(Vec3::Y)));
        let mut fx = match fx {
            Some(fx) if fx.skill == ch.skill => fx,
            other => {
                if let Some(old) = other {
                    stop(&mut commands, &mut cones, old.fx);
                }
                let mut new = ChannelFx {
                    skill: ch.skill,
                    fx: None,
                    step: None,
                    point: rec.str("emitPointName").unwrap_or("L Hand").to_owned(),
                };
                if rec.class == "Skill_AttackRadiusSpin"
                    && let Some(aura) =
                        gd_game_core::skill_fx::spin_aura(rec, ch.level_index, &mods)
                {
                    new.fx = Some(spawn_on(&mut commands, e, ch.skill, &aura, Vec3::ZERO));
                }
                // `ActivateNow`: pays the energy once; no entry without a cone effect record.
                if rec.class == "Skill_AttackSpellCone"
                    && let Some(record) =
                        gd_game_core::skill_fx::cone_effect(rec, ch.level_index, &mods)
                {
                    let cost = level_f(rec, "skillManaCost", ch.level_index);
                    if let Some(c) = caster.as_deref_mut() {
                        if c.energy < cost {
                            commands.entity(e).try_strip::<Channel>();
                            continue;
                        }
                        c.energy -= cost;
                    }
                    let (emit, aim, rotation, max) = cone_frame(
                        &data,
                        &coll,
                        rec,
                        ConeCaster {
                            tf,
                            character,
                            point: &new.point,
                            ch,
                            target,
                        },
                    );
                    new.fx = Some(
                        commands
                            .spawn(ConeFx {
                                owner: e,
                                skill: ch.skill,
                                level_index: ch.level_index,
                                record,
                                effect: None,
                                delay: rec.f32("coneDelay").unwrap_or(0.0),
                                tick: super::spell_beams::strike_period(rec, Some(character)),
                                len: 0.0,
                                retract: None,
                                speed: rec.f32("travelSpeed").unwrap_or(0.0),
                                emit,
                                aim,
                                rotation,
                                caster_rot: tf.rotation,
                                max,
                            })
                            .id(),
                    );
                }
                commands.entity(e).try_put(new);
                continue;
            }
        };
        match rec.class.as_str() {
            "Skill_AttackSpellCone" => {
                if let Some((_, mut c)) = fx.fx.and_then(|f| cones.get_mut(f).ok()) {
                    (c.emit, c.aim, c.rotation, c.max) = cone_frame(
                        &data,
                        &coll,
                        rec,
                        ConeCaster {
                            tf,
                            character,
                            point: &fx.point,
                            ch,
                            target,
                        },
                    );
                    c.caster_rot = tf.rotation;
                }
            }
            "Skill_AttackRadiusGrow" => {
                let radius = grow_radius(rec, ch.level_index, ch.held, character.spell_speed);
                let step = gd_game_core::skill_fx::grow_step(rec, radius);
                if fx.step != Some(step) {
                    fx.step = Some(step);
                    stop(&mut commands, &mut cones, fx.fx.take());
                    if let Some(n) = gd_game_core::skill_fx::grow_effect(rec, step, &mods) {
                        gd_game_core::visuals::notify(&mut commands, &n);
                        fx.fx = Some(
                            commands
                                .spawn((
                                    EffectSpec {
                                        despawn_when_complete: true,
                                        ..EffectSpec::record(n)
                                    },
                                    Transform::from_translation(tf.translation),
                                ))
                                .id(),
                        );
                    }
                }
            }
            _ => {}
        }
    }
    for (f, mut c) in &mut cones {
        let owner = q.get_mut(c.owner).ok();
        if owner.is_none() {
            c.retract = c.retract.or(Some(0.0));
        }
        let Some(rec) = data.db.get(c.skill.as_str()) else {
            commands.entity(f).try_despawn();
            continue;
        };
        // State 1: the delay, then the effect starts emitting where the cone is.
        let placement = Transform {
            translation: c.emit,
            rotation: c.rotation,
            ..default()
        };
        if c.effect.is_none() {
            c.delay -= dt;
            if c.retract.is_some() {
                commands.entity(f).try_despawn();
                continue;
            }
            if c.delay > 0.0 {
                continue;
            }
            gd_game_core::visuals::notify(&mut commands, &c.record);
            c.effect = Some(
                commands
                    .spawn((
                        EffectSpec {
                            despawn_when_complete: true,
                            ..EffectSpec::record(c.record.clone())
                        },
                        placement,
                    ))
                    .id(),
            );
        }
        if c.retract.is_some() {
            // State 4: the effect stays; at the length it stops emitting (state 5).
            if c.retract(dt) {
                if let Some(fx) = c.effect {
                    commands.entity(fx).try_put(StopEmitting);
                }
                commands.entity(f).try_despawn();
                continue;
            }
        } else {
            // State 2: the length grows and the effect follows the caster.
            let max = c.max;
            c.grow(dt, max);
            if let Some(mut t) = c.effect.and_then(|fx| placed.get_mut(fx).ok()) {
                *t = placement;
            }
        }
        // The timer runs in states 2 and 4.
        c.tick -= dt;
        if c.tick > 0.0 {
            continue;
        }
        let (_, otf, character, .., caster) = match owner {
            Some(o) => o,
            None => {
                c.tick = super::spell_beams::strike_period(rec, None);
                continue;
            }
        };
        c.tick = super::spell_beams::strike_period(rec, Some(character));
        c.caster_rot = otf.rotation;
        let side = crate::combat::Side::lookup(&sides, c.owner, false);
        for (m, gt, mcb, v) in &foes {
            if m != c.owner && side.hits(&v) && c.strikes(rec, &mcb.body_box(&gt.affine())) {
                hits.write(SkillHit {
                    left_hand: false,
                    attacker: c.owner,
                    target: m,
                    skill: c.skill,
                    level_index: c.level_index,
                    parent: None,
                    scale: 1.0,
                    projectile: false,
                    fumbled: false,
                });
            }
        }
        gd_game_core::visuals::notify(&mut commands, c.skill.as_str());
        if c.retract.is_none()
            && let Some(mut caster) = caster
        {
            let cost = level_f(rec, "skillManaCost", c.level_index);
            caster.energy = (caster.energy - cost).max(0.0);
            if caster.energy < cost {
                commands.entity(c.owner).try_strip::<Channel>();
            }
        }
    }
}

/// `SetChargeEffect`.
pub(super) fn charge_fx(
    mut commands: Commands,
    data: Res<GameData>,
    mut q: Query<(
        Entity,
        &gd_game_core::weapon_pool::PoolCharges,
        Option<&mut ChargeFx>,
        Option<&gd_game_core::weapon_pool::SkillLinks>,
        Option<&Loadout>,
    )>,
) {
    for (e, charges, shown, links, loadout) in &mut q {
        let want: Vec<(Sym, u32)> = charges
            .0
            .iter()
            .filter(|(s, _)| {
                data.db
                    .get(s.as_str())
                    .is_some_and(|r| r.class == "Skill_WeaponPool_ChargedScaling")
            })
            .map(|(s, c)| (*s, c.count))
            .collect();
        let Some(mut shown) = shown else {
            if want.iter().any(|w| w.1 > 0) {
                commands.entity(e).try_put(ChargeFx::default());
            }
            continue;
        };
        // A skill whose charge changed (or is gone) stops its effect.
        shown.0.retain(|(s, n, f)| {
            let same = want.iter().any(|(w, c)| *w == *s && c == n);
            if !same {
                commands.entity(*f).try_put(StopEmitting);
            }
            same
        });
        for (skill, count) in want {
            if count == 0 || shown.0.iter().any(|(s, ..)| *s == skill) {
                continue;
            }
            let Some(rec) = data.db.get(skill.as_str()) else {
                continue;
            };
            let mods = gd_game_core::skill_fx::override_mods(
                &data.db,
                links,
                loadout.map(|l| &l.skills),
                skill,
            );
            if let Some(aura) = gd_game_core::skill_fx::charge_aura(rec, count, &mods) {
                let f = spawn_on(&mut commands, e, skill, &aura, Vec3::ZERO);
                shown.0.push((skill, count, f));
            }
        }
    }
}
