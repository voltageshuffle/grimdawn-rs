use super::*;
use gd_formats::options::Opt;

/// `SkillActivated_Suicide::ReceiveActiveUpdate` passes −100 flat life in the instant `Bonus` slot, not −100 %
/// max life. `CharacterBio::TakeBonus` scales that signed term by heal increase. `ControllerCombat::Update`
/// kills the actor only if that takes its life to zero; its last attacker gets the kill and its dying skill
/// runs as for any death.
#[derive(Component)]
pub struct Suicide;

pub(super) fn suicides(
    profiles: Res<Profiles>,
    mut commands: Commands,
    mut q: Query<
        (
            Entity,
            &Transform,
            &mut Combatant,
            Option<&mut Character>,
            Option<&Monster>,
            Has<Player>,
            &Attackers,
        ),
        (With<Suicide>, Without<Dead>),
    >,
    mut states: ResMut<ProxyStates>,
    mut killed: KillWriter,
) {
    for (e, tf, mut cb, mut ch, monster, is_player, attackers) in &mut q {
        commands.entity(e).try_strip::<Suicide>();
        cb.life = (cb.life - 100.0 * (1.0 + profiles[cb.profile].sheet.heal_increase * 0.01))
            .min(profiles[cb.profile].sheet.life);
        if cb.life > 0.0 {
            continue;
        }
        cb.life = 0.0;
        cb.target = None;
        debug!("{e} kills itself");
        kill(
            &mut commands,
            e,
            tf.translation,
            ch.as_deref_mut(),
            monster,
            is_player,
            &mut states,
            &mut killed,
            attackers.last.map(|by| (by, None)),
        );
    }
}

#[allow(clippy::too_many_arguments)] // ECS system params, one per input
pub fn kill(
    commands: &mut Commands,
    target: Entity,
    at: Vec3,
    tch: Option<&mut Character>,
    monster: Option<&Monster>,
    is_player: bool,
    states: &mut ProxyStates,
    killed: &mut KillWriter,
    killer: Option<(Entity, Option<Sym>)>,
) {
    let by = killer.as_ref().map(|k| k.0);
    if let Some(tch) = tch {
        tch.state = CharState::Death;
    }
    killed.death_notice(target, at, monster, is_player, killer);
    commands.entity(target).try_put(Dead {
        timer: dissolve_secs(is_player),
    });
    if monster.is_none()
        && !is_player
        && let Some(by) = by
    {
        commands.entity(target).try_put(super::KilledBy(by));
    }
    if let Some(m) = monster {
        mark_proxy_dead(states, m.slot);
    }
}

pub(super) fn dissolve_secs(is_player: bool) -> f32 {
    if is_player { 4.0 } else { 10.0 }
}

/// A monster's death log line and its [`MonsterKilled`]; the player's death logs only.
#[allow(clippy::too_many_arguments)] // the message's inputs
pub(super) fn death_notice(
    db: &gd_formats::vfs::Database,
    mode: gd_rules::mode::Mode,
    player_level: i32,
    target: Entity,
    at: Vec3,
    monster: Option<&Monster>,
    is_player: bool,
    killer: Option<(Entity, Option<Sym>)>,
) -> Option<MonsterKilled> {
    match monster {
        Some(m) => {
            info!(
                "killed {} (level {})",
                m.record.as_str().rsplit('/').next().unwrap_or(""),
                m.level
            );
            Some(MonsterKilled::new(
                db,
                mode,
                player_level,
                m.record,
                m.level,
                target,
                at,
                killer,
            ))
        }
        None => {
            if is_player {
                info!("the player died");
            }
            None
        }
    }
}

/// The monster's spawn slot no longer counts as alive (a streamed-out level keeps it dead).
pub(super) fn mark_proxy_dead(states: &mut ProxyStates, slot: (usize, u32, usize)) {
    if let Some(list) = states.0.get_mut(&(slot.0, slot.1))
        && let Some(s) = list.get_mut(slot.2)
    {
        s.alive = false;
    }
}

/// `Character.destroyDelay` (10000 ms): counted down once the character is dead (every death handler finished),
/// then `DestroyMe` unless `Character.destroyOnDeath` is clear (only `Corpse` clears it).
const DESTROY_DELAY: f32 = 10.0;

/// Seconds a monster's or pet's body stays after death (`f32::INFINITY`: until an animation callback starts it,
/// or for good). `Character::InitialUpdate` picks the death handler by `deleteBehavior`:
/// - `Dissolve`: waits the `corpsePersistence` option (minutes; none with `ignoreDissolveDelay`), then dissolves
///   over `dissolveTime` s;
/// - `DissolveOnCallback`: the dissolve starts at the death animation's `dissolve` callback;
/// - `Fade`: fades over `dissolveTime` s at once;
/// - `Delete`: hidden when the handler is processed;
/// - `Corpse`: no handler, `destroyOnDeath` cleared: the body stays for good;
/// - anything else: only `DefaultDeathHandler`, finished with the death animation; the body goes
///   [`DESTROY_DELAY`] later. PORT: the countdown runs from the death (the animation's length is not added).
///
/// A dissolved / faded / hidden body is already invisible when `DestroyMe` runs, so the port removes those at the
/// handler's end.
pub fn corpse_time(rec: &gd_formats::arz::Record, persistence_min: f32) -> f32 {
    let dissolve = rec.f32("dissolveTime").unwrap_or(0.0).max(0.0);
    match DeleteBehavior::of(rec.str("deleteBehavior").unwrap_or("")) {
        DeleteBehavior::Dissolve => {
            (if rec.bool("ignoreDissolveDelay") {
                0.0
            } else {
                persistence_min.max(0.0) * 60.0
            }) + dissolve
        }
        DeleteBehavior::Fade => dissolve,
        DeleteBehavior::Delete => 0.0,
        DeleteBehavior::DissolveOnCallback | DeleteBehavior::Corpse => f32::INFINITY,
        DeleteBehavior::Default => DESTROY_DELAY,
    }
}

/// A record's `deleteBehavior`; none or `PlayEffect` is the default handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteBehavior {
    Dissolve,
    DissolveOnCallback,
    Fade,
    Delete,
    Corpse,
    Default,
}

impl DeleteBehavior {
    pub fn of(name: &str) -> Self {
        match name {
            "Dissolve" => Self::Dissolve,
            "DissolveOnCallback" => Self::DissolveOnCallback,
            "Fade" => Self::Fade,
            "Delete" => Self::Delete,
            "Corpse" => Self::Corpse,
            _ => Self::Default,
        }
    }

    /// Whether every death handler of this behavior answers true to `DeathHandler`'s boolean virtual that
    /// `SpecialCharHandler_IcyCharacter::Disable` asks (`DefaultDeathHandler`, `PlayEffectDeathHandler` and
    /// `PlaySoundDeathHandler` do; `TelkineDeathHandler` for `Delete` / `Dissolve` / `DissolveOnCallback` and
    /// `FadeActorDeathHandler` do not).
    pub fn all_handlers_keep_body(self) -> bool {
        matches!(self, Self::Corpse | Self::Default)
    }
}

/// The record's death-handler presentation data (`deleteBehavior`, `dissolve*`), kept on a monster's or pet's
/// body from the death.
#[derive(Component, Clone, Debug)]
pub struct Corpse {
    pub delete_behavior: DeleteBehavior,
    /// The dissolve / fade duration (s).
    pub dissolve_time: f32,
    pub dissolve_texture: Option<&'static str>,
    /// 0..255.
    pub dissolve_color: [f32; 3],
    /// Particle pak played while dissolving.
    pub dissolve_effect: Option<Sym>,
    /// The light that shrinks with the dissolve.
    pub dissolve_light: Option<&'static str>,
    pub ignore_dissolve_delay: bool,
    /// The `corpsePersistence` option (minutes) at the death.
    pub persistence_min: f32,
}

impl Corpse {
    fn from_record(rec: &gd_formats::arz::Record, persistence_min: f32) -> Self {
        let s = |k: &str| rec.str(k).filter(|s| !s.is_empty());
        static DISSOLVE_FX: gd_formats::arz::Side<Option<Sym>> = gd_formats::arz::Side::new();
        Self {
            delete_behavior: DeleteBehavior::of(rec.str("deleteBehavior").unwrap_or("")),
            dissolve_time: rec.f32("dissolveTime").unwrap_or(0.0).max(0.0),
            dissolve_texture: s("dissolveTexture"),
            dissolve_color: [
                rec.f32("dissolveColorR").unwrap_or(0.0),
                rec.f32("dissolveColorG").unwrap_or(0.0),
                rec.f32("dissolveColorB").unwrap_or(0.0),
            ],
            dissolve_effect: *DISSOLVE_FX.get_or_fresh(rec, || s("dissolveEffect").map(Sym::new)),
            dissolve_light: s("dissolveLight"),
            ignore_dissolve_delay: rec.bool("ignoreDissolveDelay"),
            persistence_min,
        }
    }
}

/// Dead monsters and pets stay for their [`corpse_time`]; the player respawns (`Character::StartRespawn`
/// teleports). The pending walk and skill move are dropped at the death:
/// `ControllerPlayer::CharacterIsDying` gives the current state's death hook, which no player state overrides, and the
/// state is replaced (`ControllerAI::BeginDeath`: `ClearTemporaryStates`, then the "Dying" state; respawn is the
/// "Respawning" state, then Idle), so nothing resumes; the respawn teleport drops them again.
#[allow(clippy::too_many_arguments)] // ECS system params, one per input
pub(super) fn dead_bodies(
    profiles: Res<Profiles>,
    mut commands: Commands,
    time: Res<Time>,
    start: Option<Res<PlayerStart>>,
    nav: Res<Nav>,
    data: Res<GameData>,
    mut callbacks: MessageReader<AnimCallback>,
    mut q: Query<(
        Entity,
        &mut Dead,
        &mut Transform,
        &mut Combatant,
        &mut Character,
        Has<Player>,
        Option<&Monster>,
        Option<&crate::pets::Pet>,
        Has<crate::survival::RespawnHeld>,
        Option<&mut crate::movement::MovePath>,
        Option<&mut gd_game_core::casting::Caster>,
    )>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    choice: Res<gd_game_core::session::Choice>,
    options: Res<gd_game_core::options::GameOptions>,
    mut dissolve_cb: Local<Vec<Entity>>,
) {
    let hardcore = gd_game_core::session::is_hardcore(loaded.as_deref(), &choice);
    dissolve_cb.clear();
    dissolve_cb.extend(
        callbacks
            .read()
            .filter(|c| c.name == gd_formats::anm::Callback::Dissolve)
            .map(|c| c.entity),
    );
    for (
        e,
        mut dead,
        mut tf,
        mut cb,
        mut ch,
        is_player,
        monster,
        pet,
        held,
        mut path,
        mut caster,
    ) in &mut q
    {
        if is_player && dead.is_added() {
            end_moves(&mut commands, e, path.as_deref_mut());
        }
        let record = monster.map(|m| m.record).or(pet.map(|p| p.record));
        if (dead.is_added() || dissolve_cb.contains(&e))
            && let Some(rec) = record.and_then(|r| data.db.get_sym(r))
        {
            if dead.is_added() {
                let persistence = options.float(Opt::CorpsePersistence);
                dead.timer = corpse_time(rec, persistence);
                commands
                    .entity(e)
                    .try_put(Corpse::from_record(rec, persistence));
            }
            if dead.timer.is_infinite()
                && dissolve_cb.contains(&e)
                && DeleteBehavior::of(rec.str("deleteBehavior").unwrap_or(""))
                    == DeleteBehavior::DissolveOnCallback
            {
                dead.timer = rec.f32("dissolveTime").unwrap_or(0.0).max(0.0);
            }
        }
        dead.timer -= time.delta_secs();
        if is_player && hardcore {
            continue;
        }
        if is_player {
            // The Crucible keeps a dead player down while respawn is disabled (`Game.DisableRespawn`).
            if held && dead.timer <= 0.0 {
                dead.timer = 0.0;
                continue;
            }
            if dead.timer <= 0.0 {
                cb.life = profiles[cb.profile].sheet.life;
                if let Some(c) = caster.as_deref_mut() {
                    c.energy = profiles[cb.profile].sheet.energy;
                    c.drain = 0.0;
                }
                cb.target = None;
                ch.state = CharState::Idle;
                end_moves(&mut commands, e, path.as_deref_mut());
                if let Some(s) = &start {
                    let y = nav
                        .0
                        .nearest(s.0.to_array(), 8.0)
                        .map(|c| nav.0.pos(c)[1])
                        .unwrap_or(s.0.y);
                    tf.translation = Vec3::new(s.0.x, y, s.0.z);
                }
                // `Character::StartRespawn` ends a throw still running and has the bio reload its values (full life,
                // energy and constitution: [`crate::constitution`]).
                commands
                    .entity(e)
                    .try_remove::<(Dead, crate::ragdoll::Ragdoll)>();
            }
        } else if dead.timer <= 0.0 {
            commands.entity(e).try_despawn();
        }
    }
}

fn end_moves(commands: &mut Commands, e: Entity, path: Option<&mut crate::movement::MovePath>) {
    if let Some(path) = path {
        path.points.clear();
    }
    commands
        .entity(e)
        .try_strip::<crate::movement::MoveToUseSkill>();
}

/// Life regen for every living character (`CharacterBio::Update`, monsters and pets included). Negative regen is
/// a non-lethal drain (zeroed when it would take the life to 0, or the life is already ≤ 1).
pub(super) fn player_regen(
    profiles: Res<Profiles>,
    time: Res<Time>,
    mut q: Query<(&mut Combatant, Has<Invincible>), (With<Character>, Without<Dead>)>,
) {
    let dt = time.delta_secs();
    for (mut cb, invincible) in &mut q {
        // A character killed this frame (not `Dead` yet) does not regen.
        if cb.life <= 0.0 {
            continue;
        }
        let max = profiles[cb.profile].sheet.life;
        let mut regen = profiles[cb.profile].sheet.life_regen_per_sec * dt;
        if regen < 0.0 && (-regen >= cb.life || cb.life <= 1.0) {
            regen = 0.0;
        }
        let mut life = (cb.life + regen).min(max);
        // `SkillActivatedBuffSelf::ApplyActiveCosts`: the active self buffs' life costs, `skillActiveLifeCost` per
        // second, then `skillActivePercentLifeCost` of max life per second, each paid only while life is above 1 and
        // above the cost (`SkillManager::SubtractLife`: an `IsInvincible` character loses none).
        if !invincible {
            let [flat, _, pct] = profiles[cb.profile].active_costs;
            let cost = flat * dt;
            if cost > 0.0 && cost < life && life > 1.0 {
                life -= cost;
            }
            let cost = dt * pct * 0.01 * max;
            if pct > 0.0 && cost < life && life > 1.0 {
                life -= cost;
            }
        }
        if life != cb.life {
            cb.life = life;
        }
    }
}

/// The candidate frustum's stand-in: the ray passes within 0.4 m of a body box (the engine's sub-frustum is 0.011
/// of the viewport wide each way).
const NEAR_CURSOR: f32 = 0.4;
/// While a held click is pathing to an enemy / repeated (`InGameUI::HandleMouseEvent`: frustum factor 0.035).
const NEAR_CURSOR_HELD: f32 = NEAR_CURSOR * (0.035 / 0.011);

/// The monster (alive) under the cursor ray (`InGameUIActorCapture::PickObjectUnderCursor`): of the candidates
/// near the cursor, the one whose mesh the ray meets first; none: the one whose centre of mass is nearest to the
/// ray. PORT: the world box ([`Combatant::body_box`]) stands in for the mesh test and the frustum, its centre for
/// the centre of mass.
pub fn pick_monster<'a>(
    ray: Ray3d,
    monsters: impl Iterator<Item = (Entity, &'a GlobalTransform, &'a Combatant)>,
) -> Option<Entity> {
    let (o, d) = (ray.origin.to_array(), ray.direction.to_array());
    let mut hit: Option<(f32, Entity)> = None;
    let mut near: Option<(f32, Entity)> = None;
    for (e, gt, cb) in monsters {
        let b = cb.body_box(&gt.affine());
        let t = b.ray_entry(o, d);
        if t < f32::INFINITY {
            if hit.is_none_or(|(bt, _)| t < bt) {
                hit = Some((t, e));
            }
            continue;
        }
        let mut grown = b;
        grown.half = grown.half.map(|h| h + NEAR_CURSOR);
        if grown.ray_entry(o, d) < f32::INFINITY {
            let c = Vec3::from(b.center);
            let k = (c - ray.origin).dot(*ray.direction).max(0.0);
            let dist = ray.get_point(k).distance(c);
            if near.is_none_or(|(bd, _)| dist < bd) {
                near = Some((dist, e));
            }
        }
    }
    hit.or(near).map(|b| b.1)
}

/// The hover / combat enemy under the cursor: of the enemies the cursor touches, the one nearest to the player.
/// PORT: the engine picks nearest to the player only for controller targeting (`InGameUI::PickNearestEnemy`);
/// its mouse path is [`pick_monster`]'s. `wide`: [`NEAR_CURSOR_HELD`].
pub fn pick_enemy<'a>(
    ray: Ray3d,
    monsters: impl Iterator<Item = (Entity, &'a GlobalTransform, &'a Combatant)>,
    player: Vec3,
    wide: bool,
) -> Option<Entity> {
    let margin = if wide { NEAR_CURSOR_HELD } else { NEAR_CURSOR };
    let (o, d) = (ray.origin.to_array(), ray.direction.to_array());
    let mut best: Option<(f32, Entity)> = None;
    for (e, gt, cb) in monsters {
        let b = cb.body_box(&gt.affine());
        let mut grown = b;
        grown.half = grown.half.map(|h| h + margin);
        if grown.ray_entry(o, d) < f32::INFINITY {
            let dist = Vec3::from(b.center).distance(player);
            if best.is_none_or(|(bd, _)| dist < bd) {
                best = Some((dist, e));
            }
        }
    }
    best.map(|b| b.1)
}
