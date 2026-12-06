use super::*;

/// `Skill_AttackProjectileDebuf`: the profile is the `buffSkillName` record's; `GetProjectileName` =
/// `projectileNames[min(level − 1, n − 1)]` (none at level 0). `TargetResult` makes no attack and
/// runs no secondaries: per target hit (impact and explosion radius) `ApplyBuffOnTarget(buff,
/// GetCurrentLevel, (int)(skillActiveDuration with modifiers × 1000))`. It runs at the impact on the
/// caster's live skill (`SkillTargetResultConfigCmd`), so level, modifiers and devotion are the
/// caster's then, and a gone caster lands nothing. PORT: the target effect is not made.
#[derive(Clone, Debug)]
pub(super) struct ProjectileDebuf {
    pub(super) buff: Sym,
}

/// The record itself, or for the player's cast (which runs as the `buffSkillName` record) the
/// learned wrapper of that buff.
pub(super) fn projectile_debuf_wrapper<'a>(
    db: &'a gd_formats::vfs::Database,
    rec: &'a Record,
    loadout: Option<&Loadout>,
) -> Option<&'a Record> {
    const CLASS: &str = "Skill_AttackProjectileDebuf";
    if rec.class == CLASS {
        return Some(rec);
    }
    if !gd_game_core::skill_buffs::is_debuff(rec) {
        return None;
    }
    loadout?
        .skills
        .skills
        .iter()
        .filter_map(|(w, _)| db.get(w.as_str()))
        .find(|w| {
            w.class == CLASS
                && gd_sim::skills::profile_name(w)
                    .is_some_and(|b| b.eq_ignore_ascii_case(&rec.name))
        })
}

/// `Skill_AttackProjectileDebuf::GetProjectileName`.
pub(super) fn projectile_debuf_name(wrapper: &Record, level_index: usize) -> Option<String> {
    wrapper
        .strs_iter("projectileNames")
        .nth(level_index)
        .or_else(|| wrapper.strs_iter("projectileNames").last())
        .map(|n| n.to_string())
}

/// `kGravity` (Engine.dll).
const GRENADE_GRAVITY: f32 = 14.0;

/// `ProjectileGrenade`: a ballistic body (gravity 14 m/s²) launched at `launchAngle` (clamped 10–80°)
/// with the speed that reaches the target (at most `projectileVelocity`, at least 5). The first
/// ground contact (water ignored) plays `projectileBounceSound` and starts the countdown (uniform
/// `projectileMissTTLMin` / `Max`); the second freezes it. Unless `harmlessInFlight`, touching an
/// enemy (in flight or lying) shortens the countdown to its hit TTL. At the end the usual impact
/// runs, then the `aeProjectileName` area. Walls (physics meshes, closed doors) are contacts like
/// the ground. PORT: no rigid body: bounce height is `restitution` × fall speed, sliding slowed by
/// `friction`; a wall sends it back level-wise at `restitution` × its speed; a scenery hit within
/// 0.3 m of the ground is the ground contact.
#[derive(Component)]
pub(crate) struct Grenade {
    harmless: bool,
    bounce_sound: Option<String>,
    restitution: f32,
    friction: f32,
    hit_ttl: f32,
    miss_ttl: f32,
    contacts: u8,
    countdown: Option<f32>,
    frozen: bool,
}

/// `ProjectileBase::GetTargetsAlongPath`: a ray from `prev` along `step`, max(|step|, 1) m long,
/// `touch` thick; a zero step (a lying grenade) finds what it lies inside. `body` is the target's
/// world box.
fn along_path(prev: Vec3, step: Vec3, touch: f32, body: &gd_sim::bounds::Aabb) -> bool {
    let mut b = *body;
    b.half = b.half.map(|h| h + touch);
    b.ray_entry(prev.to_array(), step.normalize_or_zero().to_array()) < step.length().max(1.0)
}

/// How far from `prev` (beyond a body's half extent) [`along_path`] can find a body.
fn path_reach(step: Vec3, touch: f32) -> f32 {
    step.length().max(1.0) + touch
}

/// `SkillActivated::ExecuteRangedAttack` aims at the target's coords (its feet), so a shot descends
/// onto low breakables. PORT: a body floating clear above its coords (a hero's loot orb) is aimed at
/// its centre instead.
pub(crate) fn aim_point(point: Vec3, body: Option<&gd_sim::bounds::Aabb>) -> Vec3 {
    match body {
        Some(b) if b.center[1] - b.half[1] > point.y + 0.5 => Vec3::from(b.center),
        _ => point,
    }
}

/// Launch coordinates (`Skill::GetCoordsFromCallback`): the callback's hand attach point, else the
/// profile's `launchAttachPointName`, else the body-box centre; no character: 1.2 m above the origin.
pub(crate) fn launch_coords(
    data: &GameData,
    tf: &Transform,
    ch: Option<&Character>,
    rec: &Record,
    hand: &str,
) -> Vec3 {
    let named = rec.str("launchAttachPointName").filter(|n| !n.is_empty());
    let local = ch.and_then(|c| {
        c.posed_point(hand)
            .or_else(|| named.and_then(|n| c.posed_point(n)))
    });
    match (local, ch) {
        (Some(p), _) => tf.transform_point(p),
        (None, Some(c)) => tf.transform_point(crate::monster_skills::character_center(data, c)),
        (None, None) => tf.translation + Vec3::Y * 1.2,
    }
}

/// `v = sqrt(d² g / (2 cos²a (d tan a - dy)))` (`dy`: target height less start's), capped by the
/// record's velocity, at least 5.
pub(crate) fn grenade_velocity(prec: &Record, flat_dir: Vec3, dist: f32, dy: f32) -> Vec3 {
    let a = prec
        .f32("launchAngle")
        .unwrap_or(30.0)
        .clamp(10.0, 80.0)
        .to_radians();
    let d = dist.max(0.1);
    let denom = 2.0 * a.cos().powi(2) * (d * a.tan() - dy);
    let v = if denom > 0.0 {
        (d * d * GRENADE_GRAVITY / denom).sqrt()
    } else {
        5.0
    };
    let cap = prec.f32("projectileVelocity").unwrap_or(20.0);
    let speed = cap.min(v.max(5.0));
    flat_dir.with_y(0.0).normalize_or(Vec3::Z) * (speed * a.cos()) + Vec3::Y * (speed * a.sin())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_projectile(
    commands: &mut Commands,
    data: &GameData,
    prec: &Record,
    attacker: Entity,
    cast: &Casting,
    start: Vec3,
    vel: Vec3,
    dist: f32,
    explosion: f32,
    drop: bool,
    mods: &ProjMods,
    left_hand: bool,
) -> Entity {
    let grenade = prec.class == "ProjectileGrenade";
    let vel = if grenade {
        let dy = vel.normalize_or_zero().y * dist;
        grenade_velocity(prec, vel, dist, dy)
    } else {
        vel
    };
    let dist = if grenade { 1.0e6 } else { dist };
    // An inverse appears out on its ring.
    let flight = flight_of(prec, start, vel, cast.target);
    let at = flight
        .as_ref()
        .and_then(|f| inverse_start(f, start))
        .unwrap_or(start);
    // An entity's forward is its local +Z (the mesh's tip / iris); `looking_to` aims −Z, so it
    // is given the reverse direction.
    let tf = Transform::from_translation(at).looking_to(-vel.normalize_or(Vec3::Z), Vec3::Y);
    let mut flight_fx = prec
        .str("projectileFlightFX")
        .and_then(|f| spawn_fx_looping(commands, data, f, tf));
    for f in &mods.effects {
        match flight_fx {
            Some(p) => {
                if let Some(e) = spawn_fx_looping(commands, data, f, tf) {
                    commands.entity(e).insert(Transform::IDENTITY);
                    commands.entity(p).add_child(e);
                }
            }
            None => flight_fx = spawn_fx_looping(commands, data, f, tf),
        }
    }
    let proj = commands.spawn_empty().id();
    // `PlaySwipeSound` as it is made, tracked with it.
    if let Some(pak) = crate::combat_sounds::projectile_launch(data, &prec.name) {
        commands.write_message(gd_game_core::visuals::PlaySoundOn {
            pak,
            on: proj,
            at: start,
        });
    }
    let skill_rec = data.db.get(cast.skill.as_str());
    let spawns_pet = skill_rec
        .as_ref()
        .is_some_and(|s| s.class == "Skill_AttackProjectileSpawnPet");
    let mut fragments: Vec<(String, u32, u32)> = skill_rec
        .and_then(|s| {
            let name = mods
                .fragments_name
                .clone()
                .or_else(|| s.str("projectileFragmentsName").map(str::to_owned))?;
            let li = cast.level_index;
            (!name.eq_ignore_ascii_case(&prec.name)).then(|| {
                let lo = level_f(s, "projectileFragmentsLaunchNumberMin", li).max(0.0) as u32;
                let hi = (level_f(s, "projectileFragmentsLaunchNumberMax", li) as u32).max(lo);
                (name, lo, hi)
            })
        })
        .into_iter()
        .collect();
    // Fragments don't split again (`ProjectileFragmenting` records are not fragments).
    let fragment = prec.name.contains("fragment") && prec.class != "ProjectileFragmenting";
    if !fragment {
        fragments.extend(mods.fragments.iter().cloned());
    }
    commands.entity(proj).insert((
        Projectile {
            attacker,
            record: prec.name.clone(),
            skill: cast.skill,
            level_index: cast.level_index,
            parent: cast.parent,
            left_hand,
            vel,
            fumbled: false,
            left: dist,
            explosion,
            impact_fx: prec
                .str("projectileExplodingImpactFX")
                .or(prec.str("projectileImpactFX"))
                .map(str::to_owned),
            flight_fx,
            drop,
            hostile: cast.hostile,
            side: None,
            fragments,
            exclude: cast.target.filter(|_| fragment),
            pierce: mods.pierce,
            passed: Vec::new(),
            origin: start,
            touch: prec.f32("actorRadius").unwrap_or(0.0).max(0.0),
            explode_on_miss: prec.bool("explodeOnMiss"),
            spawns_pet,
            debuf: None,
            chain: Vec::new(),
        },
        tf,
    ));
    if let Some(f) = fragmenting_of(prec) {
        commands.entity(proj).put(f);
    }
    // `ProjectileGo` of the self-steering classes, with the owner's centre of mass at launch.
    if let Some(flight) = flight {
        commands.entity(proj).put(flight);
        commands.queue(move |w: &mut World| {
            let center = {
                let (Some(tf), Some(ch), Some(data)) = (
                    w.get::<Transform>(attacker),
                    w.get::<Character>(attacker),
                    w.get_resource::<GameData>(),
                ) else {
                    return;
                };
                owner_center(data, tf, ch)
            };
            let Some(at) = w
                .get_mut::<Flight>(proj)
                .and_then(|mut f| go(&mut f, center))
            else {
                return;
            };
            for e in [Some(proj), flight_fx].into_iter().flatten() {
                if let Some(mut t) = w.get_mut::<Transform>(e) {
                    t.translation = at;
                }
            }
        });
    }
    // `ProjectileBase::ApplyFumbleDamage` (from `MoveStraightLine` / `MoveTrajectory`, once at launch): a
    // shooter under Fumble / Projectile Fumble totals draws two [0, 1) values and fumbles when the first is
    // <= the type 26 total or the second <= the type 27 total (totals compare as stored, so a percent
    // total always fumbles). A fumbled projectile turns about Y by yaw 8..15 and pitch 5..10 degrees, both
    // applied as Y rotations: sign pair (-, +), (+, -) or (-, -) by `next % 3`.
    commands.queue(move |w: &mut World| {
        let [fumble, projectile_fumble] = w
            .get::<crate::afflictions::Afflictions>(attacker)
            .map_or([0.0; 2], |a| a.fumble());
        if fumble <= 0.0 && projectile_fumble <= 0.0 {
            return;
        }
        let (r1, r2) = (gd_game_core::rng::f32(), gd_game_core::rng::f32());
        if r1 > fumble && r2 > projectile_fumble {
            return;
        }
        let yaw = 8.0 + gd_game_core::rng::f32() * 7.0;
        let pitch = 5.0 + gd_game_core::rng::f32() * 5.0;
        let deg = match gd_game_core::rng::u32(0..3) {
            0 => pitch - yaw,
            1 => yaw - pitch,
            _ => -yaw - pitch,
        };
        let q = Quat::from_rotation_y(deg.to_radians());
        if let Some(mut p) = w.get_mut::<Projectile>(proj) {
            p.fumbled = true;
            p.vel = q * p.vel;
        }
        if let Some(mut t) = w.get_mut::<Transform>(proj) {
            t.rotation = q * t.rotation;
        }
    });
    if grenade {
        let draw = |lo: &str, hi: &str| {
            let (a, b) = (prec.f32(lo).unwrap_or(0.0), prec.f32(hi).unwrap_or(0.0));
            a.min(b) + (a.max(b) - a.min(b)) * gd_game_core::rng::f32()
        };
        commands.entity(proj).put(Grenade {
            harmless: prec.bool("harmlessInFlight"),
            bounce_sound: prec
                .str("projectileBounceSound")
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            restitution: prec
                .f32("physicsRestitution")
                .unwrap_or(0.0)
                .clamp(0.0, 1.0),
            friction: prec.f32("physicsFriction").unwrap_or(0.0),
            hit_ttl: draw("projectileHitTTLMin", "projectileHitTTLMax"),
            miss_ttl: draw("projectileMissTTLMin", "projectileMissTTLMax"),
            contacts: 0,
            countdown: None,
            frozen: false,
        });
    }
    // `inflightGroundFxPakName` / `inflightGroundFxDropTime`: an effect dropped on the floor every
    // interval while it flies.
    if let Some(pak) = prec
        .str("inflightGroundFxPakName")
        .filter(|p| !p.is_empty())
    {
        let interval = (prec.f32("inflightGroundFxDropTime").unwrap_or(0.0) * 1000.0) as i32;
        if interval > 0 {
            commands.entity(proj).put(GroundDrops {
                pak: pak.to_owned(),
                interval: interval as f32 / 1000.0,
                left: interval as f32 / 1000.0,
            });
        }
    }
    // Trails run between the mesh's `Anchor1`/`Anchor2` and, when there, `Anchor3`/`Anchor4`; no
    // `Anchor1`, no trail (`ProjectileBase::CountWeaponTrails`). The anchors scale with the model.
    if let Some(trail) = prec.str("projectileWeaponTrail").filter(|t| !t.is_empty())
        && let Some(m) = prec.str("mesh")
    {
        let width = 0.35 * prec.f32("scale").unwrap_or(1.0).max(0.3) * 2.0;
        let scale = prec.f32("scale").unwrap_or(1.0);
        weapon_trails(commands, proj, m, trail, width, scale);
    }
    let hidden = prec
        .str("baseTexture")
        .is_some_and(|t| t.contains("invisible"))
        || prec
            .str("mesh")
            .is_some_and(|m| m.ends_with("meshfx/sphere.msh"));
    if let (Some(m), false) = (prec.str("mesh"), hidden) {
        commands.spawn((
            ProjectileMesh(
                m.to_owned(),
                prec.f32("scale").unwrap_or(1.0),
                prec.str("glowTexture")
                    .filter(|g| !g.is_empty())
                    .map(str::to_owned),
            ),
            tf,
            ProjectileModelOf(proj),
        ));
    }
    proj
}

/// A flight effect that keeps playing until removed with its projectile.
pub(crate) fn spawn_fx_looping(
    commands: &mut Commands,
    data: &GameData,
    record: &str,
    tf: Transform,
) -> Option<Entity> {
    let rec = data.db.get(record)?;
    let rec_name = if rec.class == "FxPak" || rec.get("particleEffectNames").is_some() {
        if let Some(pak) = gd_game_core::combat_sounds::fx_pak_sound(rec) {
            commands.write_message(gd_game_core::visuals::PlaySound {
                pak,
                at: Some(tf.translation),
            });
        }
        rec.strs_iter("particleEffectNames")
            .next()
            .map(|s| s.to_string())?
    } else {
        record.to_owned()
    };
    Some(
        commands
            .spawn((gd_game_core::visuals::EffectSpec::record(rec_name), tf))
            .id(),
    )
}

/// Ground effect drops (`inflightGroundFxPakName`; `ProjectileFireballLike::UpdateSelf`): the first
/// one interval after launch, then every interval, at the projectile's floor-snapped position and
/// heading; ownerless, never stopped; at most one per frame. PORT: every record class with the field
/// drops (the engine's Orbiting / Homing classes are assumed to inherit it).
#[derive(Component)]
pub(crate) struct GroundDrops {
    pak: String,
    interval: f32,
    left: f32,
}

pub(super) fn drop_ground_fx(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    nav: Res<Nav>,
    world_coll: Res<crate::collision::WorldCollision>,
    mut q: Query<(&mut GroundDrops, &Transform), With<Projectile>>,
) {
    for (mut d, tf) in &mut q {
        d.left -= time.delta_secs();
        if d.left > 0.0 {
            continue;
        }
        d.left = d.interval;
        let p = tf.translation;
        let y = nav
            .0
            .ground([p.x, p.y + 0.5, p.z])
            .or_else(|| world_coll.terrain_ground(p))
            .unwrap_or(p.y);
        let at = Transform::from_translation(Vec3::new(p.x, y, p.z)).with_rotation(tf.rotation);
        gd_game_core::visuals::spawn_fx(&mut commands, &data, &d.pak, at);
    }
}

/// Where a grenade's step `a -> b` first meets a scenery physics mesh or a closed door (not terrain).
fn grenade_wall(
    world: &crate::collision::WorldCollision,
    doors: &Query<&crate::nav::NavObstacle, With<gd_game_core::world::DoorMarker>>,
    a: Vec3,
    b: Vec3,
) -> Option<Vec3> {
    let door = doors
        .iter()
        .flat_map(|o| o.0.iter())
        .filter_map(|o| crate::collision::segment_obstacle(a, b, o))
        .min_by(|x, y| x.total_cmp(y))
        .map(|t| a + (b - a) * t);
    world
        .segment_hit(a, b)
        .filter(|(_, what)| *what != "terrain")
        .map(|h| h.0)
        .into_iter()
        .chain(door)
        .min_by(|x, y| {
            (*x - a)
                .length_squared()
                .total_cmp(&(*y - a).length_squared())
        })
}

/// The caster's skill level at the impact (the impact runs on its live skill, `GetCurrentLevel`):
/// the player's current level of the skill the cast ran as (a wrapper cast's: the learned
/// wrapper's). Monsters' and pets' levels are fixed at spawn, so the cast's index stands.
pub(crate) fn impact_level_index(
    db: &gd_formats::vfs::Database,
    p: &Projectile,
    caster: Option<(&Loadout, &gd_game_core::player::EffectiveSkills)>,
) -> usize {
    let Some((loadout, effective)) = caster else {
        return p.level_index;
    };
    let mut skill = p.skill;
    if loadout.skill_level(db, effective, skill) == 0
        && let Some(w) = loadout.skills.skills.iter().map(|(s, _)| *s).find(|s| {
            db.get(s.as_str()).is_some_and(|r| {
                gd_sim::skills::profile_name(r)
                    .is_some_and(|b| b.eq_ignore_ascii_case(p.skill.as_str()))
            })
        })
    {
        skill = w;
    }
    (loadout.skill_level(db, effective, skill).max(1) - 1) as usize
}

#[derive(Default)]
pub(super) struct FlyScratch {
    passed: Vec<Entity>,
    rehit: Vec<Entity>,
    near: Vec<usize>,
    grid: crate::combat::grid::BodyGrid,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn fly_projectiles(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    nav: Res<Nav>,
    world_coll: Res<crate::collision::WorldCollision>,
    doors: Query<&crate::nav::NavObstacle, With<gd_game_core::world::DoorMarker>>,
    mut q: Query<
        (
            Entity,
            &mut Transform,
            &mut Projectile,
            Option<&mut Grenade>,
            Option<&mut Flight>,
            Option<&mut Fragmenting>,
            Option<&mut crate::orbit::Orbiting>,
        ),
        Without<Combatant>,
    >,
    mut fx: Query<&mut Transform, (Without<Projectile>, Without<Combatant>)>,
    all: Query<
        (Entity, &Transform, &Combatant, crate::combat::VictimSide),
        (Without<Dead>, Without<Projectile>),
    >,
    sides: Query<crate::combat::SideData>,
    mut hits: MessageWriter<SkillHit>,
    mut activations: MessageWriter<crate::secondary::Activate>,
    mut debufs: MessageWriter<crate::skill_buffs::DebufTarget>,
    owners: Query<(&Transform, &Character), (With<Combatant>, Without<Dead>)>,
    (attackers, devotion, mut scratch): (
        Query<(
            Option<&gd_game_core::weapon_pool::SkillLinks>,
            Has<Player>,
            Option<(&Loadout, &gd_game_core::player::EffectiveSkills)>,
        )>,
        Option<Res<crate::devotion::DevotionState>>,
        Local<FlyScratch>,
    ),
) {
    let dt = time.delta_secs();
    // Indexed at the first projectile; candidates keep `all`'s order, so ties match the full scan.
    let FlyScratch {
        passed,
        rehit,
        near,
        grid,
    } = &mut *scratch;
    let mut list = Vec::new();
    let mut indexed = false;
    for (e, mut tf, mut p, mut grenade, mut flight, mut fragmenting, mut orbiting) in &mut q {
        let p = &mut *p;
        let side = crate::combat::Side::lookup_kept(&sides, p.attacker, p.hostile, &mut p.side);
        // By the `passed` list as the frame began (`steer` may clear it); empty for all but piercers.
        passed.clear();
        passed.extend_from_slice(&p.passed);
        rehit.clear();
        if let Some(o) = orbiting.as_ref() {
            rehit.extend(o.hits.iter().map(|h| h.0));
        }
        let (attacker, exclude) = (p.attacker, p.exclude);
        if !indexed {
            indexed = true;
            list.extend(all.iter());
            grid.rebuild(
                list.iter()
                    .map(|(_, t, c, _)| c.body_box(&t.compute_affine())),
            );
        }
        let can_hit = |i: usize| {
            let (m, _, _, v) = &list[i];
            side.hits(v)
                && *m != attacker
                && Some(*m) != exclude
                && !passed.contains(m)
                && !rehit.contains(m)
        };
        if let Some(g) = grenade.as_deref()
            && !g.frozen
        {
            p.vel.y -= GRENADE_GRAVITY * dt;
        }
        // A self-steering class sets this frame's velocity, or stops; an orbiter steers its
        // position directly (`ProjectileOrbiting::UpdateSelf` before `ProjectileFireballLike::UpdateSelf`).
        let mut stopped = false;
        let prev = tf.translation;
        if let Some(o) = orbiting.as_deref_mut() {
            let owner = owners.get(p.attacker).ok().map(|(t, _)| t.translation);
            stopped = crate::orbit::steer(o, &mut tf, dt, owner);
            if stopped {
                p.vel = Vec3::ZERO;
            }
        } else {
            if let Some(f) = flight.as_deref_mut() {
                let owner = owners
                    .get(p.attacker)
                    .ok()
                    .map(|(t, c)| owner_center(&data, t, c));
                // A homing projectile re-aims at its target's body box centre each frame
                // (`ProjectileBase::GetHitPoint`).
                let target_point = match f {
                    Flight::Homing { target, .. } => target
                        .and_then(|t| all.get(t).ok())
                        .map(|(_, t, c, _)| Vec3::from(c.body_box(&t.compute_affine()).center)),
                    _ => None,
                };
                stopped = steer(f, p, tf.translation, dt, owner, target_point);
                if stopped {
                    p.vel = Vec3::ZERO;
                }
            }
            tf.translation += p.vel * dt;
        }
        // `ProjectileTerrainFollowing::UpdateSelf`: re-seat y to floor + height, eased (past 1.25 ×
        // height it moves 0.75 of the excess); off the nav mesh it stops.
        if let Some(Flight::Terrain { height, .. }) = flight.as_deref() {
            let at = tf.translation;
            match nav.0.ground([at.x, at.y + 0.5, at.z]) {
                Some(floor) => {
                    let want = floor + height;
                    let dy = want - at.y;
                    tf.translation.y = if dy.abs() > 1.25 * height {
                        at.y + dy.signum() * (dy.abs() - 1.25 * height) * 0.75
                    } else {
                        want
                    };
                }
                None => {
                    stopped = true;
                    p.vel = Vec3::ZERO;
                }
            }
        }
        let step = tf.translation - prev;
        if flight.is_some() || orbiting.is_some() {
            // `ProjectileFireballLike::UpdateSelf`: `projectileDistance` from the launch point stops it.
            if step.length_squared() > 0.0 {
                tf.rotation = Transform::IDENTITY.looking_to(-step, Vec3::Y).rotation;
            }
            if stopped || (tf.translation - p.origin).length() >= p.left {
                p.left = 0.0;
            }
        } else {
            p.left -= step.length();
        }
        // `ProjectileFragmenting::UpdateSelf`: a split where it flies every `fragmentInterval`.
        if let Some(f) = fragmenting.as_deref_mut() {
            f.left -= dt;
            if f.left <= 0.0 {
                f.left = f.every;
                split(&mut commands, &data, p, tf.translation, None);
            }
        }
        let mut grenade_boom = false;
        if let Some(g) = grenade.as_deref_mut() {
            // A wall on the step is a contact like the ground's; a hit at floor height is the
            // ground contact below (a dungeon's floor is a physics mesh too).
            let wall = (!g.frozen && step.length_squared() > 0.0)
                .then(|| grenade_wall(&world_coll, &doors, prev, tf.translation))
                .flatten()
                .filter(|h| {
                    let floor = nav
                        .0
                        .ground([h.x, h.y + 1.0, h.z])
                        .or_else(|| world_coll.terrain_ground(*h));
                    floor.is_none_or(|f| h.y > f + 0.3)
                });
            if let Some(hit) = wall {
                g.contacts += 1;
                // Back off the surface a little along the step.
                tf.translation = hit - step.normalize_or_zero() * 0.05;
                if g.contacts == 1 {
                    if let Some(pak) = &g.bounce_sound {
                        commands.write_message(gd_game_core::visuals::PlaySoundOn {
                            pak: pak.clone(),
                            on: e,
                            at: tf.translation,
                        });
                    }
                    g.countdown = Some(g.miss_ttl);
                    let k = g.restitution;
                    p.vel.x *= -k;
                    p.vel.z *= -k;
                } else {
                    g.frozen = true;
                    p.vel = Vec3::ZERO;
                }
            }
            let at = tf.translation;
            let ground = nav
                .0
                .ground([at.x, at.y + 1.0, at.z])
                .or_else(|| world_coll.terrain_ground(at))
                .unwrap_or(f32::MIN);
            if !g.frozen && at.y <= ground + 0.1 && p.vel.y <= 0.0 {
                tf.translation.y = ground + 0.1;
                g.contacts += 1;
                if g.contacts == 1 {
                    if let Some(pak) = &g.bounce_sound {
                        commands.write_message(gd_game_core::visuals::PlaySoundOn {
                            pak: pak.clone(),
                            on: e,
                            at: tf.translation,
                        });
                    }
                    g.countdown = Some(g.miss_ttl);
                }
                if g.contacts >= 2 {
                    g.frozen = true;
                    p.vel = Vec3::ZERO;
                } else {
                    p.vel.y = -p.vel.y * g.restitution;
                    let k = 1.0 / (1.0 + g.friction * 0.05);
                    p.vel.x *= k;
                    p.vel.z *= k;
                }
            }
            // An enemy on its path (in flight or lying) shortens the countdown to the hit TTL.
            if !g.harmless || g.frozen || g.contacts > 0 {
                let from = tf.translation - step;
                grid.near(from, path_reach(step, p.touch), near);
                let touched = near
                    .iter()
                    .any(|&i| can_hit(i) && along_path(from, step, p.touch, grid.body(i)));
                if touched && !g.harmless {
                    g.countdown = Some(g.countdown.map_or(g.hit_ttl, |c| c.min(g.hit_ttl)));
                }
            }
            if let Some(c) = &mut g.countdown {
                *c -= dt;
                grenade_boom = *c <= 0.0;
            }
        }
        if let Some(f) = p.flight_fx
            && let Ok(mut ft) = fx.get_mut(f)
        {
            *ft = *tf;
        }
        let hit = if grenade.is_some() {
            // At the countdown's end: the foe the grenade lies at, if any (the radius adds the rest).
            grenade_boom
                .then(|| {
                    let from = tf.translation - step;
                    grid.near(from, path_reach(step, p.touch), near);
                    near.iter()
                        .copied()
                        .filter(|&i| can_hit(i) && along_path(from, step, p.touch, grid.body(i)))
                        .min_by(|&a, &b| {
                            (list[a].1.translation - tf.translation)
                                .length_squared()
                                .total_cmp(
                                    &(list[b].1.translation - tf.translation).length_squared(),
                                )
                        })
                })
                .flatten()
        } else if p.drop || stopped {
            None
        } else {
            let from = tf.translation - step;
            grid.near(from, path_reach(step, p.touch), near);
            near.iter()
                .copied()
                .find(|&i| can_hit(i) && along_path(from, step, p.touch, grid.body(i)))
        };
        let hit_monster = hit.map(|i| list[i].0);
        // It stops where its path meets terrain, a scenery physics mesh or a closed door, unless it
        // hit a target first. Drops land instead.
        let mut wall = None;
        if hit_monster.is_none()
            && !p.drop
            && !stopped
            && flight.as_deref().is_none_or(Flight::collides)
            && grenade.is_none()
            && step.length_squared() > 0.0
        {
            let door = doors
                .iter()
                .flat_map(|o| o.0.iter())
                .filter_map(|o| crate::collision::segment_obstacle(prev, tf.translation, o))
                .min_by(|a, b| a.total_cmp(b))
                .map(|t| (prev + step * t, "door"));
            // A terrain follower rides the ground: only scenery and doors stop it.
            let terrain_follow = matches!(flight.as_deref(), Some(Flight::Terrain { .. }));
            wall = world_coll
                .segment_hit(prev, tf.translation)
                .into_iter()
                .filter(|(_, what)| !terrain_follow || *what != "terrain")
                .chain(door)
                .min_by(|a, b| {
                    (a.0 - prev)
                        .length_squared()
                        .total_cmp(&(b.0 - prev).length_squared())
                });
            if let Some((at, what)) = wall {
                debug!(
                    "projectile {} stopped by {what} at {at:?} (from {prev:?}, launched {:?})",
                    p.skill
                        .as_str()
                        .rsplit('/')
                        .next()
                        .unwrap_or(p.skill.as_str()),
                    p.origin
                );
                commands.write_message(crate::melee::ProjectileCollided {
                    attacker: p.attacker,
                });
                tf.translation = at;
                if let Some(f) = p.flight_fx
                    && let Ok(mut ft) = fx.get_mut(f)
                {
                    *ft = *tf;
                }
            }
        }
        let landed = grenade_boom
            || (p.drop
                && nav
                    .0
                    .ground((tf.translation).to_array())
                    .is_some_and(|g| tf.translation.y <= g + 0.1));
        if hit_monster.is_none() && !landed && wall.is_none() && p.left > 0.0 {
            continue;
        }
        // The impact runs on the caster's live skill: its `GetCurrentLevel` now, not the cast's.
        p.level_index = impact_level_index(
            &data.db,
            p,
            attackers.get(p.attacker).ok().and_then(|(_, _, l)| l),
        );
        // A miss only explodes with `explodeOnMiss`.
        let boom = hit_monster.is_some() || landed || (p.explode_on_miss && p.explosion > 0.0);
        // Its sound at the target hit, else where it stopped (PORT: a drop's landing counts as a hit).
        {
            use crate::combat_sounds::ProjectileEvent as Ev;
            let exploding = p.explosion > 0.0;
            let (ev, at) = match hit {
                Some(i) => (Ev::Hit { exploding }, list[i].1.translation),
                None if landed => (Ev::Hit { exploding }, tf.translation),
                None if boom => (Ev::MissExplode, tf.translation),
                None => (Ev::Destruct, tf.translation),
            };
            if let Some(pak) = crate::combat_sounds::projectile_hit(&data, &p.record, ev) {
                commands.write_message(gd_game_core::visuals::PlaySound { pak, at: Some(at) });
            }
        }
        let mut targets: Vec<Entity> = hit_monster.into_iter().collect();
        if p.explosion > 0.0 && boom {
            grid.near(tf.translation, p.explosion, near);
            for &i in near.iter() {
                let t = list[i].0;
                if Some(t) == hit_monster
                    || !can_hit(i)
                    || !grid
                        .body(i)
                        .meets_sphere(tf.translation.to_array(), p.explosion)
                {
                    continue;
                }
                if let Some(o) = orbiting.as_deref_mut() {
                    // The explosion's list never forgets; a foe already in the hit map joins it
                    // without being hit (`FilterAndAddKnownTargets`).
                    if o.exploded.contains(&t) {
                        continue;
                    }
                    o.exploded.push(t);
                    if o.hits.iter().any(|h| h.0 == t) {
                        continue;
                    }
                    o.hits.push((t, o.rehit));
                }
                targets.push(t);
            }
        }
        // `Skill_AttackProjectileChain::TargetResult`: the impact attacks every spark entry.
        if !p.chain.is_empty() && boom {
            for &t in &p.chain {
                if !targets.contains(&t) && list.iter().any(|(m, _, _, v)| *m == t && side.hits(v))
                {
                    targets.push(t);
                }
            }
        }
        if let Some(o) = orbiting.as_deref_mut() {
            for &t in &targets {
                if !o.hits.iter().any(|h| h.0 == t) {
                    o.hits.push((t, o.rehit));
                }
            }
        }
        // Burst / ring range falloff by the distance flown, the same for every target.
        let scale = if targets.is_empty() {
            1.0
        } else {
            data.db
                .get(p.skill.as_str())
                .and_then(|r| gd_sim::actor::range_scale(r, (tf.translation - p.origin).length()))
                .unwrap_or(1.0)
        };
        if let Some(d) = &p.debuf
            && !targets.is_empty()
            && let Ok((links, player, _)) = attackers.get(p.attacker)
        {
            // `Skill_AttackProjectileDebuf::TargetResult`, on the caster's skill as it is now.
            let mods = links
                .map(|l| l.mods_of(p.skill).to_vec())
                .unwrap_or_default();
            let li = p.level_index;
            let secs = data.db.get(d.buff.as_str()).map_or(0.0, |r| {
                level_f(r, "skillActiveDuration", li)
                    + mods
                        .iter()
                        .filter_map(|(m, ml)| {
                            data.db
                                .get(m.as_str())
                                .map(|mr| level_f(mr, "skillActiveDuration", *ml))
                        })
                        .sum::<f32>()
            });
            let devotion = devotion
                .as_deref()
                .filter(|_| player)
                .map_or(0, |dv| dv.devotion_level(p.skill));
            for &t in &targets {
                debufs.write(crate::skill_buffs::DebufTarget {
                    caster: p.attacker,
                    target: t,
                    buff: d.buff,
                    skill: p.skill,
                    level_index: li,
                    mods: mods.clone(),
                    devotion,
                    secs: (secs * 1000.0) as i32 as f32 / 1000.0,
                });
            }
        } else if p.debuf.is_none() {
            for &t in &targets {
                hits.write(SkillHit {
                    attacker: p.attacker,
                    target: t,
                    skill: p.skill,
                    level_index: p.level_index,
                    parent: p.parent,
                    scale,
                    left_hand: p.left_hand,
                    projectile: true,
                    fumbled: p.fumbled,
                });
            }
            activations.write_batch(crate::secondary::Activate::on_hits(
                p.attacker,
                p.skill,
                p.level_index,
                &p.parent,
                targets,
                tf.translation,
            ));
        }
        // `Skill_AttackProjectileSpawnPet::TargetInformation`: summons at the impact / the foe hit.
        if p.spawns_pet {
            commands.write_message(SpawnPet {
                owner: p.attacker,
                skill: p.skill,
                level_index: p.level_index,
                point: tf.translation,
                target: hit_monster,
            });
        }
        if let Some(i) = &p.impact_fx
            && boom
        {
            spawn_fx(
                &mut commands,
                &data,
                i,
                Transform::from_translation(tf.translation),
            );
        }
        // `ProjectileGrenade::ProjectileStop`: its `aeProjectileName` area goes down where it ended,
        // with the skill's duration and radius.
        if grenade_boom
            && let Some(ae) = data
                .db
                .get(&p.record)
                .and_then(|r| r.str("aeProjectileName").map(str::to_owned))
            && !ae.is_empty()
            && let Some(skill) = data.db.get(p.skill.as_str())
        {
            let lf = |k: &str| level_f(skill, k, p.level_index);
            let cast = Casting {
                skill: p.skill,
                level_index: p.level_index,
                kind: Kind::Area,
                point: tf.translation,
                target: None,
                hostile: p.hostile,
                parent: p.parent,
            };
            spawn_area_of(
                &mut commands,
                &data,
                Some(&ae),
                cast,
                p.attacker,
                lf("skillActiveDuration"),
                lf("projectileExplosionRadius"),
            );
        }
        if boom {
            split(&mut commands, &data, p, tf.translation, hit_monster);
        }
        // Piercing (rolls 0.1–100 against the chance): fly on; fragments split at every hit and each
        // target is hit once.
        if let Some(m) = hit_monster
            && p.left > 0.0
            && p.pierce > 0.0
            && gd_game_core::rng::f32() * 100.0 < p.pierce
        {
            if orbiting.is_none() {
                p.passed.push(m);
            }
            debug!("projectile pierced {m:?} ({:.0} %)", p.pierce);
            continue;
        }
        // `ProjectileFragmenting` with `fragmentOnStop`: one more split as it ends.
        if fragmenting.as_deref().is_some_and(|f| f.on_stop) {
            split(&mut commands, &data, p, tf.translation, None);
        }
        // `ProjectileBase::SpecialSecondaryActivation`: the skill's special secondaries at its
        // position, no targets, on a hit and at the end alike; only `ProjectileHoming` and
        // `ProjectileChain` run it.
        if data
            .db
            .get(&p.record)
            .is_some_and(|r| matches!(r.class.as_str(), "ProjectileHoming" | "ProjectileChain"))
        {
            activations.write_batch(crate::secondary::Activate::special(
                p.attacker,
                p.skill,
                p.level_index,
                &p.parent,
                tf.translation,
            ));
        }
        if let Some(f) = p.flight_fx {
            commands.entity(f).try_despawn();
        }
        commands.entity(e).try_despawn();
    }
}

/// `ProjectileBase::ProcessFragmentation`: each set splits at `at` into fragments flying off level
/// with the ground; `target` is never hit by them.
fn split(
    commands: &mut Commands,
    data: &GameData,
    p: &Projectile,
    at: Vec3,
    target: Option<Entity>,
) {
    for (name, lo, hi) in &p.fragments {
        let Some(frec) = data.db.get(name) else {
            continue;
        };
        let n = if hi > lo {
            gd_game_core::rng::u32(*lo..=*hi)
        } else {
            *lo
        };
        let speed = frec
            .f32("projectileVelocity")
            .unwrap_or(p.vel.length())
            .max(1.0);
        let dist = frec.f32("projectileDistance").unwrap_or(10.0);
        let cast = Casting {
            skill: p.skill,
            level_index: p.level_index,
            kind: Kind::Projectile,
            point: at,
            target,
            hostile: p.hostile,
            parent: p.parent,
        };
        let mut a = 0.0f32;
        for _ in 0..n {
            a += (360 / n.max(1)) as f32 + gd_game_core::rng::i32(-30..=30) as f32;
            let dir = Vec3::new(a.to_radians().sin(), 0.0, a.to_radians().cos());
            spawn_projectile(
                commands,
                data,
                frec,
                p.attacker,
                &cast,
                at + dir * 0.3,
                dir * speed,
                dist,
                0.0,
                false,
                &ProjMods::default(),
                p.left_hand,
            );
        }
    }
}
