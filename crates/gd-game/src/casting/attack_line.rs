//! `Skill_AttackLine` ("^Line Attack"): a point that travels from the caster toward the target, hitting what
//! is around it every `hitPeriod`. Game.dll, unexported:
//! - `GetValidTarget` is the folded always-valid one: the cast goes as aimed.
//! - `Load`: speed = `distance` / `time`, life `time` × 1000 (int ms), `attackRadius`, `hitPeriod` × 1000
//!   (int ms), `loopSound`, `trailEffect`, `effectEntity`, `startSound`.
//! - `ActivateNow`: the line starts at the caster, looking at the target point (3D; a zero direction keeps
//!   the caster's facing), up +Y; runs `PrimaryActivateSecondarySkills` at the caster.
//! - `TargetResult` with no targets pays the mana, starts the cooldown and adds the line with its trail,
//!   effect and loop sound; `startSound` plays. With targets (the line's own attacks): per target the attack,
//!   then the secondaries at the line's coordinates.
//! - `Update`: the line moves speed × dt; every `hitPeriod` each foe in `attackRadius`
//!   (`GameEngine::GetTargetsInRadius`) is attacked and `World::CreatePointDisturbance(coords, attackRadius, 5,
//!   falloff, splash 1)` pushes the grass and water. At its life's end (or `StopSkill`) the loop sound fades
//!   (250 ms), the effect stops emitting, the trail is let go.
//!
//! PORT: the hit timer starts at 0 (the engine copies it from uninitialised stack); a caster that is gone is
//! `StopSkill`. "In radius": `Combatant::in_radius`.
use super::*;

#[derive(Component, Clone, Debug)]
pub struct AttackLine {
    pub caster: Entity,
    pub skill: Sym,
    pub level_index: usize,
    pub parent: Option<(Sym, usize)>,
    pub hostile: bool,
    pub dir: Vec3,
    pub speed: f32,
    /// Life left, the hit timer and `hitPeriod` (s).
    pub life: f32,
    pub timer: f32,
    pub period: f32,
    pub radius: f32,
    effects: Vec<Entity>,
    trail: Option<Entity>,
    loop_sound: Option<Entity>,
}

pub(super) fn start_attack_line(
    commands: &mut Commands,
    data: &GameData,
    rec: &Record,
    cast: &Casting,
    caster: Entity,
    tf: &Transform,
) {
    let f = |k: &str| rec.f32(k).unwrap_or(0.0);
    let ms = |k: &str| (f(k) * 1000.0) as i32 as f32 / 1000.0;
    let at = tf.translation;
    let d = cast.point - at;
    let dir = if d.length_squared() < 1e-4 {
        gd_game_core::character::facing(tf)
    } else {
        d.normalize()
    };
    // +Z forward (`character::facing`): `looking_to` aims −Z.
    let frame = Transform::from_translation(at).looking_to(-dir, Vec3::Y);
    let time = f("time");
    let speed = if time != 0.0 {
        f("distance") / time
    } else {
        0.0
    };
    let exists = |k: &str| {
        rec.str(k)
            .filter(|s| !s.is_empty() && data.db.get(s).is_some())
            .map(str::to_owned)
    };
    let line = commands.spawn_empty().id();
    let trail = exists("trailEffect").map(|t| {
        commands
            .spawn(gd_game_core::visuals::TrailRequest {
                owner: line,
                record: t,
                width: 0.0,
                anchors: None,
            })
            .id()
    });
    let effects: Vec<Entity> = exists("effectEntity")
        .and_then(|fx| data.db.get(&fx).map(|r| (fx, r)))
        .map(|(fx, r)| {
            let names: Vec<String> = if r.class == "FxPak" || r.get("particleEffectNames").is_some()
            {
                r.strs_iter("particleEffectNames")
                    .map(|s| s.to_string())
                    .collect()
            } else {
                vec![fx]
            };
            names
                .into_iter()
                .map(|n| {
                    let mut spec = gd_game_core::visuals::EffectSpec::record(n);
                    spec.despawn_when_complete = true;
                    commands.spawn((spec, frame)).id()
                })
                .collect()
        })
        .unwrap_or_default();
    let loop_sound = rec.str("loopSound").filter(|s| !s.is_empty()).map(|pak| {
        commands
            .spawn(gd_game_core::visuals::SoundLoop {
                pak: pak.to_owned(),
                on: Some(line),
                at,
                fade: crate::combat_sounds::SHORT_LOOP_FADE,
            })
            .id()
    });
    if let Some(pak) = rec.str("startSound").filter(|s| !s.is_empty()) {
        commands.write_message(gd_game_core::visuals::PlaySound {
            pak: pak.to_owned(),
            at: Some(at),
        });
    }
    commands.entity(line).insert((
        AttackLine {
            caster,
            skill: cast.skill,
            level_index: cast.level_index,
            parent: cast.parent,
            hostile: cast.hostile,
            dir,
            speed,
            life: ms("time"),
            timer: 0.0,
            period: ms("hitPeriod"),
            radius: f("attackRadius"),
            effects,
            trail,
            loop_sound,
        },
        frame,
        Name::new("attack line"),
    ));
}

pub(super) fn drop_fx_and_lines(
    mut s: ParamSet<(
        (
            Commands,
            Res<Time>,
            Res<GameData>,
            Res<Nav>,
            Res<crate::collision::WorldCollision>,
            Query<(&mut GroundDrops, &Transform), With<Projectile>>,
        ),
        (
            Commands,
            Res<Time>,
            Query<(Entity, &mut AttackLine, &mut Transform), Without<Combatant>>,
            Query<&mut Transform, (Without<Combatant>, Without<AttackLine>)>,
            Query<(Entity, &Transform, &Combatant, crate::combat::VictimSide), Without<Dead>>,
            Query<crate::combat::SideData>,
            MessageWriter<SkillHit>,
            MessageWriter<crate::secondary::Activate>,
            MessageWriter<gd_game_core::visuals::PointDisturbance>,
        ),
    )>,
) {
    let (a0, a1, a2, a3, a4, a5) = s.p0();
    drop_ground_fx(a0, a1, a2, a3, a4, a5);
    let (a0, a1, a2, a3, a4, a5, a6, a7, a8) = s.p1();
    attack_lines(a0, a1, a2, a3, a4, a5, a6, a7, a8);
}

/// `Skill_AttackLine::Update`: moves the lines, attacks around them every period, ends them.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(super) fn attack_lines(
    mut commands: Commands,
    time: Res<Time>,
    mut lines: Query<(Entity, &mut AttackLine, &mut Transform), Without<Combatant>>,
    mut frames: Query<&mut Transform, (Without<Combatant>, Without<AttackLine>)>,
    foes: Query<(Entity, &Transform, &Combatant, crate::combat::VictimSide), Without<Dead>>,
    sides: Query<crate::combat::SideData>,
    mut hits: MessageWriter<SkillHit>,
    mut activations: MessageWriter<crate::secondary::Activate>,
    mut disturbances: MessageWriter<gd_game_core::visuals::PointDisturbance>,
) {
    let dt = time.delta_secs();
    for (e, mut line, mut tf) in &mut lines {
        if foes.get(line.caster).is_err() {
            // `StopSkill` (PORT: the caster gone or dead).
            end(&mut commands, e, &line);
            continue;
        }
        let line = &mut *line;
        tf.translation += line.dir * line.speed * dt;
        let at = tf.translation;
        for fx in &line.effects {
            if let Ok(mut t) = frames.get_mut(*fx) {
                *t = *tf;
            }
        }
        line.timer -= dt;
        if line.timer <= 0.0 {
            line.timer = line.period;
            let side = crate::combat::Side::lookup(&sides, line.caster, line.hostile);
            let targets: Vec<Entity> = foes
                .iter()
                .filter(|(t, ttf, cb, v)| {
                    *t != line.caster
                        && side.hits(v)
                        && cb.in_radius(&ttf.compute_affine(), at, line.radius)
                })
                .map(|(t, ..)| t)
                .collect();
            for &t in &targets {
                hits.write(SkillHit {
                    left_hand: false,
                    attacker: line.caster,
                    target: t,
                    skill: line.skill,
                    level_index: line.level_index,
                    parent: line.parent,
                    scale: 1.0,
                    projectile: false,
                    fumbled: false,
                });
            }
            activations.write_batch(crate::secondary::Activate::on_hits(
                line.caster,
                line.skill,
                line.level_index,
                &line.parent,
                targets,
                at,
            ));
            disturbances.write(gd_game_core::visuals::PointDisturbance {
                pos: at,
                radius: line.radius,
                strength: 5.0,
                falloff: true,
                splash: 1,
            });
        }
        line.life -= dt;
        if line.life <= 0.0 {
            end(&mut commands, e, line);
        }
    }
}

fn end(commands: &mut Commands, e: Entity, line: &AttackLine) {
    if let Some(s) = line.loop_sound {
        commands.entity(s).try_despawn();
    }
    for fx in &line.effects {
        commands
            .entity(*fx)
            .try_put(gd_game_core::visuals::StopEmitting);
    }
    if let Some(t) = line.trail {
        commands
            .entity(t)
            .try_put(gd_game_core::visuals::StopEmitting);
    }
    commands.entity(e).try_despawn();
}
