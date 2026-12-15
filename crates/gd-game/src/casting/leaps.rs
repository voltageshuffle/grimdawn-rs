use super::*;
use crate::combat::{hiding, side_ref_of};
use gd_formats::anm::Callback;

pub(super) fn dispels(
    mut events: MessageReader<Dispel>,
    sides: Query<(Entity, &GlobalTransform, crate::combat::VictimSide), Without<Dead>>,
    casters: Query<crate::combat::SideData>,
    mut out: MessageWriter<crate::skill_buffs::DispelOn>,
) {
    use crate::skill_buffs::DispelOn;
    for d in events.read() {
        for f in &d.foes {
            out.write(DispelOn {
                target: *f,
                buffs: true,
                debuffs: false,
                dots: false,
            });
        }
        // The caster's friends (`IsFriend`), not hiding (`FilterInvalidTargets`).
        let side = crate::combat::Side::lookup(&casters, d.caster, false);
        for (e, gt, v) in &sides {
            if (e == d.caster || (!hiding(&v) && !side.foe(side_ref_of(&v.0))))
                && gt.translation().distance(d.at) <= d.radius + 1.0
            {
                out.write(DispelOn {
                    target: e,
                    buffs: false,
                    debuffs: true,
                    dots: d.dots,
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)] // ECS system params, one per input
#[inline(never)]
pub(super) fn path_charges(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    nav: Res<Nav>,
    mut q: Query<(
        Entity,
        &mut Transform,
        Option<&mut gd_game_core::character::Character>,
        &mut PathCharge,
    )>,
    all: Query<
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
    mut activations: MessageWriter<crate::secondary::Activate>,
) {
    let dt = time.delta_secs();
    let cap = data.engine().absolute_run_cap;
    for (e, mut tf, mut ch, mut c) in &mut q {
        c.left -= dt;
        let speed = match (c.speed, ch.as_deref_mut()) {
            (Some(s), _) => s,
            (None, Some(ch)) if !c.to.is_empty() => {
                let warm = c.warm.then_some((c.bonus, cap));
                let (speed, state, rate) = crate::combat::charge_move(ch, CharState::Charge, warm);
                if state == CharState::Idle {
                    c.left = 0.0;
                } else {
                    ch.state = state;
                    ch.move_rate = Some(rate);
                }
                speed
            }
            (None, Some(_)) => 0.0,
            (None, None) => {
                c.left = 0.0;
                0.0
            }
        };
        while let Some(w) = c.to.first().copied()
            && (w - tf.translation).with_y(0.0).length() <= speed * dt
            && c.left > 0.0
        {
            tf.translation = w;
            c.to.remove(0);
        }
        if let Some(w) = c.to.first().copied()
            && c.left > 0.0
        {
            let d = (w - tf.translation).with_y(0.0);
            let next = tf.translation + d.normalize() * speed * dt;
            match nav.0.ground([next.x, next.y + 0.5, next.z]) {
                Some(g) => tf.translation = Vec3::new(next.x, g, next.z),
                None => c.left = 0.0,
            }
            if let Some(ch) = ch.as_mut() {
                ch.turn.moved(d.normalize_or_zero() * speed);
            }
            c.path.2 -= dt;
            if c.path.0 > 0.0 && c.path.2 <= 0.0 {
                c.path.2 += c.path.1;
                let at = tf.translation;
                let side = crate::combat::Side::lookup(&sides, e, c.hostile);
                let mut struck = Vec::new();
                for (t, gt, cb, v) in &all {
                    if t != e
                        && side.hits(&v)
                        && !c.path.3.contains(&t)
                        && cb.in_radius(&gt.affine(), at, c.path.0)
                    {
                        c.path.3.push(t);
                        hits.write(SkillHit {
                            left_hand: false,
                            attacker: e,
                            target: t,
                            skill: c.skill,
                            level_index: c.level_index,
                            parent: None,
                            scale: 1.0,
                            projectile: false,
                            fumbled: false,
                        });
                        struck.push(t);
                    }
                }
                // Path hits resolve as they land (`Skill_AttackPathCharge::TargetResult`).
                activations.write_batch(crate::secondary::Activate::on_hits(
                    e,
                    c.skill,
                    c.level_index,
                    &None,
                    struck,
                    at,
                ));
            }
            if let Some((every, last)) = c.secondaries.as_mut()
                && (tf.translation - *last).with_y(0.0).length() >= *every
            {
                *last = tf.translation;
                activations.write(crate::secondary::Activate {
                    caster: e,
                    skill: c.skill,
                    targets: Vec::new(),
                    point: tf.translation,
                    mode: crate::secondary::Mode::Special,
                    level_index: c.level_index,
                });
            }
            continue;
        }
        let at = tf.translation;
        let side = crate::combat::Side::lookup(&sides, e, c.hostile);
        let mut struck = Vec::new();
        for (t, gt, cb, v) in &all {
            if c.radius > 0.0 && t != e && side.hits(&v) && cb.in_radius(&gt.affine(), at, c.radius)
            {
                hits.write(SkillHit {
                    left_hand: false,
                    attacker: e,
                    target: t,
                    skill: c.skill,
                    level_index: c.level_index,
                    parent: None,
                    scale: 1.0,
                    projectile: false,
                    fumbled: false,
                });
                struck.push(t);
            }
        }
        // The end radius: the ordinary secondaries on what it hit, then the special ones whatever it hit
        // (`Skill_AttackRadiusLeap::TargetResult`; `Skill_AttackPathCharge::Update` on arrival).
        activations.write_batch(crate::secondary::Activate::on_hits(
            e,
            c.skill,
            c.level_index,
            &None,
            struck,
            at,
        ));
        if let Some(fx) = c.radius_fx {
            spawn_fx(
                &mut commands,
                &data,
                fx,
                Transform::from_translation(at + Vec3::Y * 0.2),
            );
        }
        activations.write(crate::secondary::Activate {
            caster: e,
            skill: c.skill,
            targets: Vec::new(),
            point: at,
            mode: crate::secondary::Mode::Special,
            level_index: c.level_index,
        });
        commands.entity(e).try_strip::<PathCharge>();
    }
}

pub(super) fn weapon_trails(
    commands: &mut Commands,
    owner: Entity,
    mesh: &'static str,
    record: Sym,
    width: f32,
    scale: f32,
) {
    commands.queue(move |world: &mut World| {
        let anchors = world
            .try_resource_scope(
                |world, mut bodies: Mut<gd_game_core::creature::BodyCache>| {
                    world.try_resource_scope(
                            |world,
                             mut meshes: Mut<
                                anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
                            >| {
                                let body = bodies.get(
                                    &mut meshes,
                                    world.get_resource::<GameData>()?,
                                    mesh,
                                )?;
                                let msh = gd_game_core::character::mesh_of(&meshes, &body);
                                Some(
                                    [false, true].map(|second| {
                                        gd_game_core::visuals::anchors_of(msh, second)
                                    }),
                                )
                            },
                        )
                },
            )
            .flatten()
            .flatten();
        let Some(anchors) = anchors else { return };
        for anchor in anchors {
            let Some((a, b)) = anchor else {
                break;
            };
            world.spawn(gd_game_core::visuals::TrailRequest {
                owner,
                record,
                width,
                anchors: Some((a * scale, b * scale)),
            });
        }
    });
}

/// Where a move skill goes: toward `point`, at most `waveDistance` (default 10), along the nav path,
/// given up when longer than `maxMoveRatio` × the straight distance (`Character::GetMoveToPoint`).
/// A teleport lands on the ground at the end point.
pub(super) fn move_route(
    nav: &Nav,
    scratch: &mut gd_sim::nav::PathScratch,
    rec: &Record,
    from: Vec3,
    point: Vec3,
    teleport: bool,
) -> Vec<Vec3> {
    let max = rec.f32("waveDistance").unwrap_or(10.0);
    let to = (point - from).with_y(0.0);
    let dist = to.length().min(max);
    let end = from + to.normalize_or_zero() * dist;
    if teleport {
        return vec![
            nav.0
                .ground([end.x, end.y + 0.5, end.z])
                .map_or(end, |g| end.with_y(g)),
        ];
    }
    let mut route: Vec<Vec3> = nav
        .0
        .find_path(
            scratch,
            from.to_array(),
            end.to_array(),
            crate::nav::PATH_BUDGET,
        )
        .map(|p| p.into_iter().skip(1).map(Vec3::from).collect())
        .unwrap_or_default();
    let length: f32 = route
        .iter()
        .scan(from, |at, w| {
            let l = (*w - *at).with_y(0.0).length();
            *at = *w;
            Some(l)
        })
        .sum();
    let ratio = rec.f32("maxMoveRatio").unwrap_or(0.0);
    if ratio > 0.0 && length > ratio * dist.max(0.1) {
        route.clear();
    }
    route
}

/// Starts, moves and ends [`Leap`]s. The route is fixed when the cast starts; `StartJump` / `StopJump`
/// / the animation's end switch the move on and off.
#[allow(clippy::too_many_arguments)] // ECS system params, one per input
pub(super) fn leaps(
    mut commands: Commands,
    time: Res<Time>,
    mut scratch: Local<gd_sim::nav::PathScratch>,
    data: Res<GameData>,
    nav: Res<Nav>,
    mut events: MessageReader<AnimCallback>,
    meshes: Res<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    anims: Res<gd_game_core::character::AnimCache>,
    started: Query<(Entity, &Transform, &Casting), (Changed<Casting>, Without<Leap>)>,
    mut q: Query<(Entity, &mut Transform, &Character, &mut Leap)>,
) {
    for (e, tf, cast) in &started {
        let Some(rec) = data.db.get_sym(cast.skill).filter(|r| is_leap(r.class)) else {
            continue;
        };
        // A Disengage (move type 5) jumps away from its target, `waveDistance` out
        // (`NavManager::FindStraightMovePointOnSlopes`), still facing it; a Leap (type 3) jumps toward
        // it. PORT: the straight-move query is a nav ground walk in 0.25 m steps.
        let goal = if rec.class == "Skill_AttackRadiusDisengage" {
            let away = (tf.translation - cast.point)
                .with_y(0.0)
                .normalize_or_zero();
            let reach = rec.f32("waveDistance").unwrap_or(10.0);
            let mut to = tf.translation;
            for i in 1..=(reach / 0.25).ceil() as i32 {
                let p =
                    tf.translation + away * (reach * i as f32 / (reach / 0.25).ceil()).min(reach);
                match nav.0.ground([p.x, p.y + 1.0, p.z]) {
                    Some(g) if (g - to.y).abs() < 1.5 => to = Vec3::new(p.x, g, p.z),
                    _ => break,
                }
            }
            to
        } else {
            cast.point
        };
        let to = move_route(&nav, &mut scratch, rec, tf.translation, goal, false);
        let dist = (goal - tf.translation)
            .with_y(0.0)
            .length()
            .min(rec.f32("waveDistance").unwrap_or(10.0));
        debug!(
            "leap: from {} toward {}, {} waypoints",
            tf.translation,
            goal,
            to.len()
        );
        commands.entity(e).try_put(Leap {
            to,
            dist,
            scale: None,
        });
    }
    for ev in events.read() {
        let Ok((e, tf, ch, mut leap)) = q.get_mut(ev.entity) else {
            continue;
        };
        match ev.name {
            Callback::StartJump if leap.scale.is_none() => {
                let z = ch.channel.current.as_ref().and_then(|c| {
                    let body = ch.mesh(&meshes);
                    let root = gd_sim::anim::root_motion_bone(body)?;
                    let keys = &anims.store.get(&c.anim)?.track(root)?.keys;
                    let (a, b) = (keys.first()?.translation, keys.last()?.translation);
                    Some(
                        gd_sim::anim::root_velocity_object(
                            body,
                            [0, 1, 2].map(|i| b[i] - a[i]),
                            1.0,
                        )[2]
                        .abs(),
                    )
                });
                leap.scale = Some(z.filter(|z| *z > 1e-4).map_or(0.0, |z| leap.dist / z));
                debug!(
                    "leap: {:.2} m, root motion {z:?} m, modifier {:?}",
                    leap.dist, leap.scale
                );
            }
            Callback::StopJump | Callback::End => {
                debug!(
                    "leap: {} at {}, {} waypoints left",
                    ev.name.name(),
                    tf.translation,
                    leap.to.len()
                );
                commands.entity(e).try_strip::<Leap>();
            }
            _ => {}
        }
    }
    let dt = time.delta_secs();
    for (e, mut tf, ch, mut leap) in &mut q {
        if !matches!(ch.state, CharState::Cast | CharState::Evade) {
            commands.entity(e).try_strip::<Leap>();
            continue;
        }
        let Some(scale) = leap.scale else { continue };
        let mut step = ch.root_velocity.with_y(0.0).length() * scale * dt;
        while step > 0.0
            && let Some(w) = leap.to.first().copied()
        {
            let d = (w - tf.translation).with_y(0.0);
            if d.length() <= step {
                tf.translation = w;
                step -= d.length();
                leap.to.remove(0);
                continue;
            }
            let next = tf.translation + d.normalize() * step;
            match nav.0.ground([next.x, next.y + 0.5, next.z]) {
                Some(g) => tf.translation = Vec3::new(next.x, g, next.z),
                None => leap.to.clear(),
            }
            step = 0.0;
        }
        if leap.to.is_empty() {
            debug!("leap: arrived at {}", tf.translation);
            commands.entity(e).try_strip::<Leap>();
        }
    }
}
