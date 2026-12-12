use super::*;
use gd_formats::anm::Callback;

#[inline(never)]
pub(super) fn sync_ranged(
    mut commands: Commands,
    data: Res<GameData>,
    inv: Res<gd_game_core::inventory::Inventory>,
    players: Query<(Entity, Option<&RangedWeapon>), With<Player>>,
) {
    let Some((e, cur)) = players.single() else {
        return;
    };
    if !inv.is_changed() && !inv.is_added() {
        return;
    }
    let ranged = inv.equipped[12]
        .as_ref()
        .and_then(|i| ranged_weapon(&data, &i.base_name))
        .map(|mut r| {
            r.off_projectile = inv
                .is_attached(13)
                .then(|| inv.equipped[13].as_ref())
                .flatten()
                .and_then(|i| ranged_weapon(&data, &i.base_name))
                .map(|off| off.projectile);
            r
        });
    match ranged {
        Some(r)
            if cur.is_none_or(|c| {
                c.projectile != r.projectile || c.off_projectile != r.off_projectile
            }) =>
        {
            commands.entity(e).put(r);
        }
        None if cur.is_some() => {
            commands.entity(e).try_strip::<RangedWeapon>();
        }
        _ => {}
    }
}

/// A point-aimed attack can have several hit callbacks in one animation.
#[derive(Component)]
pub(super) struct ShotAim {
    play: u32,
    point: Vec3,
}

#[allow(clippy::too_many_arguments)] // ECS system params, one per input
pub(super) fn ranged_swings(
    profiles: Res<Profiles>,
    mut commands: Commands,
    mut events: MessageReader<AnimCallback>,
    data: Res<GameData>,
    q: Query<
        (
            &Transform,
            &Combatant,
            &RangedWeapon,
            Option<&AimPoint>,
            Option<&ShotAim>,
            Has<MonsterAi>,
            Option<&crate::weapon_pool::PoolPick>,
            Option<&gd_game_core::skill_fx::WeaponEnchantments>,
            Has<Player>,
            Option<&gd_game_core::character::Character>,
            Option<&gd_game_core::character::CharPose>,
        ),
        Without<Casting>,
    >,
    targets: Query<&Transform, Without<Dead>>,
    mut procs: MessageWriter<ProcCast>,
    options: Res<gd_game_core::options::GameOptions>,
    mut holdings: crate::combat_sounds::Holdings,
    meshes: Res<Assets<Msh>>,
) {
    for ev in events.read() {
        if ev.cast || !matches!(ev.name, Callback::RightHandHit | Callback::LeftHandHit) {
            continue;
        }
        let Ok((tf, cb, rw, aim, saved_aim, monster, pick, ench, player, ch, pose)) =
            q.get(ev.entity)
        else {
            continue;
        };
        let point = if let Some(a) = aim {
            if let Some(ch) = ch {
                commands.entity(ev.entity).put(ShotAim {
                    play: ch.sent_play,
                    point: a.0,
                });
            }
            commands.entity(ev.entity).try_strip::<AimPoint>();
            a.0
        } else if let Some(a) = saved_aim.filter(|a| ch.is_some_and(|c| c.sent_play == a.play)) {
            a.point
        } else if let Some(t) = cb.target.and_then(|t| targets.get(t).ok()) {
            t.translation
        } else {
            continue;
        };
        if let Some(cast) = pick
            .filter(|p| p.is_for(default_attack()))
            .and_then(|p| p.pick)
            .and_then(|p| crate::weapon_pool::pick_cast(&data, p, None, point, cb.target, monster))
        {
            procs.write(ProcCast {
                caster: ev.entity,
                cast,
                left_hand: ev.name == Callback::LeftHandHit,
            });
            continue;
        }
        let Some(prec) = data.db.get_sym(gd_game_core::skill_fx::weapon_projectile(
            data.db,
            rw.projectile_for(ev.name == Callback::LeftHandHit),
            ench,
            player,
            &options,
        )) else {
            continue;
        };
        debug!(
            "ranged shot ({}) at {point:?}",
            if monster { "monster" } else { "player side" }
        );
        let cast = Casting {
            skill: default_attack(),
            level_index: 0,
            kind: Kind::Projectile,
            point,
            target: cb.target,
            hostile: monster,
            parent: None,
        };
        // `AddProjectileEffects` of the default attack, no modifiers.
        let mods = ProjMods {
            effects: [
                None,
                data.db
                    .get_sym(default_attack())
                    .and_then(|r| gd_game_core::skill_fx::projectile_fx(r, &[])),
            ],
            ..default()
        };
        fire_weapon_projectile(
            &mut commands,
            &data,
            &meshes,
            prec,
            ev.entity,
            &cast,
            tf,
            proj_speed(&profiles, cb, 0.0),
            &holdings.of(ev.entity),
            &mods,
            ch.zip(pose),
            if ev.name == Callback::LeftHandHit {
                "L Hand"
            } else {
                "R Hand"
            },
        );
    }
}

/// `ProjectileBase::GetTotalSpeed`: velocity × (1 + `skillProjectileSpeedModifier` %), the skill's own
/// value plus the character's (`GetTotalSkillAttribute(3)`).
pub fn proj_speed(profiles: &Profiles, cb: &Combatant, own: f32) -> f32 {
    (1.0 + (own
        + gd_sim::stat_map::StatsExt::val(
            &profiles[cb.profile].totals,
            gd_sim::stat!("skillProjectileSpeedModifier"),
        ))
        * 0.01)
        .max(0.0)
}

/// The skill's `skillHitSound` at the launch point.
pub(crate) fn skill_launch_sound(commands: &mut Commands, data: &GameData, skill: Sym, at: Vec3) {
    if let Some(pak) =
        crate::combat_sounds::spell_hit(data, skill, crate::combat_sounds::HitAt::Launch)
    {
        commands.write_message(gd_game_core::visuals::PlaySound { pak, at: Some(at) });
    }
}

/// One weapon projectile from the hand towards `cast.point`, with the weapon's shot sound.
#[allow(clippy::too_many_arguments)] // ECS system params, one per input
pub(super) fn fire_weapon_projectile(
    commands: &mut Commands,
    data: &GameData,
    meshes: &Assets<Msh>,
    prec: &Record,
    attacker: Entity,
    cast: &Casting,
    tf: &Transform,
    speed_factor: f32,
    held: &crate::combat_sounds::Held,
    mods: &ProjMods,
    ch: Option<(&Character, &CharPose)>,
    hand: &str,
) {
    // The enchantment's hit sound and the weapon's (`Weapon::PlayHitSound`).
    for pak in crate::combat_sounds::shot(data, held).into_iter().flatten() {
        commands.write_message(gd_game_core::visuals::PlaySound {
            pak,
            at: Some(tf.translation),
        });
    }
    let speed = prec.f32("projectileVelocity").unwrap_or(30.0).max(1.0) * speed_factor;
    let dist = prec.f32("projectileDistance").unwrap_or(MAX_RANGE).max(1.0);
    let start = launch_coords(meshes, tf, ch, prec, hand);
    // No height lift (`SkillActivated::ExecuteRangedAttack`: direction = point − launch coords).
    let aim = (cast.point - start).normalize_or(gd_game_core::character::facing(tf));
    skill_launch_sound(commands, data, cast.skill, tf.translation);
    spawn_projectile(
        commands,
        data,
        prec,
        attacker,
        cast,
        start,
        aim * speed,
        dist,
        0.0,
        false,
        mods,
        hand == "L Hand",
    );
}
