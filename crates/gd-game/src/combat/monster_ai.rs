use super::*;
use gd_formats::options::Opt;

pub(super) type MonsterQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Transform,
        &'static mut MonsterAi,
        &'static mut Combatant,
        &'static mut Character,
        Option<&'static gd_game_core::casting::RangedWeapon>,
        Has<Allied>,
        Has<crate::movement::Rooted>,
    ),
    (
        Without<Dead>,
        Without<Player>,
        Without<crate::movement::Stunned>,
        Without<gd_game_core::world::Dummy>,
        Without<gd_game_core::casting::PathCharge>,
        Without<QuestMove>,
        Without<crate::patrol::PatrolPoint>,
        Without<crate::graeae::ToggleEye>,
        Without<crate::spirit::Spirit>,
        Without<crate::spirit::Dormant>,
    ),
>;

#[derive(Default)]
pub(super) struct AiScratch {
    packs: Vec<Option<gd_game_core::monsters::FactionPack>>,
    rivals: Vec<(Entity, Vec3, f32, Option<usize>)>,
    friends_all: Vec<(
        Entity,
        Vec3,
        f32,
        Option<gd_game_core::monsters::FactionPack>,
    )>,
    foes: Vec<(Entity, Vec3, f32)>,
    pets: Vec<Entity>,
    near: Vec<usize>,
    leaders: anvil_ecs::entity::EntityHashMap<crate::patrol::Leader>,
    sides: super::ai::FoeSides,
    /// Each monster's [`FoeLists::side`], in query order: the second pass reads the first's.
    side_of: Vec<usize>,
    /// A fleeing monster's friends ([`fill_friends`]).
    friends: Vec<(Vec3, f32)>,
}

/// `out` refilled with the (position, radius) of `all` but `me` that a monster of `faction` counts as friends
/// (a monster without a pack, or of no pack, is everyone's).
fn fill_friends(
    out: &mut Vec<(Vec3, f32)>,
    all: &[(
        Entity,
        Vec3,
        f32,
        Option<gd_game_core::monsters::FactionPack>,
    )],
    me: Entity,
    faction: &Option<gd_game_core::monsters::FactionPack>,
) {
    out.clear();
    out.extend(
        all.iter()
            .filter(|f| {
                f.0 != me
                    && match (faction, &f.3) {
                        (Some(a), Some(b)) => a.is_friend(b),
                        _ => true,
                    }
            })
            .map(|f| (f.1, f.2)),
    );
}

#[allow(clippy::too_many_arguments)] // ECS system params, one per input
pub(super) fn monster_ai(
    time: Res<Time>,
    mut scratch: Local<gd_sim::nav::PathScratch>,
    nav: Res<Nav>,
    players: Query<
        (Entity, &Transform, &Combatant, Has<crate::pets::Pet>),
        (
            Or<(With<Player>, With<crate::pets::Pet>)>,
            Without<Dead>,
            Without<MonsterAi>,
            Without<JoinedPack>,
        ),
    >,
    mut set: ParamSet<(
        Query<(Entity, &Transform, &MonsterAi, &Combatant), Without<Dead>>,
        MonsterQuery,
        Query<&mut MonsterAi>,
    )>,
    joined: Query<
        (Entity, &Transform, &Combatant, &JoinedPack),
        (Without<Dead>, Without<MonsterAi>),
    >,
    patrol_points: crate::patrol::Points,
    corpses: Query<(Entity, &Transform, &Combatant), With<Dead>>,
    data: Res<gd_game_core::data::GameData>,
    mut sound: MessageWriter<gd_game_core::visuals::PlaySound>,
    mut slot_q: crate::melee::SlotQuery,
    skills: Query<&crate::monster_skills::MonsterSkills>,
    starts: Query<&gd_game_core::casting::ChargeStarts>,
    (mut commands, mode, lead_targets, mut crowd, sleepers, charging, living, mut lists_scratch): (
        Commands,
        Res<gd_game_core::session::GameMode>,
        Query<
            (
                &Character,
                Option<&crate::movement::MovePath>,
                Option<&crate::pets::Pet>,
            ),
            Without<MonsterAi>,
        >,
        Query<&mut crate::movement::CrowdAgent>,
        super::ai::Sleepers,
        Query<(
            Has<gd_game_core::casting::Charge>,
            Option<&crate::casting::ChargePursuit>,
        )>,
        crate::anger_rolls::Living,
        Local<AiScratch>,
    ),
) {
    let dt = time.delta_secs();
    // The hit-anger and distress timers decay once per frame over every monster (dead, stunned and
    // dormant included; `ControllerMonster::Update`), before `anger_from_hits` arms new ones.
    for mut ai in set.p2().iter_mut() {
        if ai.anger_timer > 0.0 {
            ai.anger_timer -= dt;
        }
        if ai.distress.timer > 0.0 {
            ai.distress.timer -= dt;
        }
    }
    let mut slots = crate::melee::Slots::new(&mut slot_q, &mut scratch);
    // Every living `targetable` monster is a possible enemy of foe-faction monsters (stunned,
    // charging or walking ones too). Packs are shared `Arc`s, so `same` is a pointer compare; a
    // rival names its pack by index.
    let AiScratch {
        packs,
        rivals,
        friends_all,
        foes,
        pets,
        near,
        leaders,
        sides,
        side_of,
        friends,
    } = &mut *lists_scratch;
    packs.clear();
    rivals.clear();
    rivals.extend(
        set.p0()
            .iter()
            .filter(|(_, _, ai, _)| ai.as_target.targetable)
            .map(|(e, tf, ai, cb)| (e, tf.translation, cb.radius, pack_index(packs, &ai.faction))),
    );
    rivals.extend(
        joined
            .iter()
            .map(|(e, tf, cb, j)| (e, tf.translation, cb.radius, pack_index(packs, &j.pack))),
    );
    let mut monsters = set.p1();
    // The leaders the monsters follow (`Monster::GetLeader`): living monsters, the player and his
    // pets, and corpses not yet gone.
    leaders.clear();
    let mut fleeing = false;
    for (_, _, ai, ..) in &monsters {
        fleeing |= ai.flee.request.is_some() || ai.flee.run.is_some();
        let Some(l) = ai.patrol.leader else { continue };
        if leaders.contains_key(&l) {
            continue;
        }
        let found = if let Ok((_, ltf, _, lcb, ..)) = monsters.get(l) {
            Some((ltf.translation, lcb.radius, true))
        } else if let Ok((_, ltf, lcb)) = corpses.get(l) {
            Some((ltf.translation, lcb.radius, false))
        } else if let Ok((_, ltf, lcb, _)) = players.get(l) {
            Some((ltf.translation, lcb.radius, true))
        } else {
            None
        };
        if let Some((pos, radius, alive)) = found {
            leaders.insert(
                l,
                crate::patrol::Leader {
                    entity: l,
                    pos,
                    radius,
                    alive,
                },
            );
        }
    }
    friends_all.clear();
    if fleeing {
        friends_all.extend(
            monsters
                .iter()
                .map(|(e, tf, ai, cb, ..)| (e, tf.translation, cb.radius, ai.faction)),
        );
    }
    foes.clear();
    foes.extend(
        players
            .iter()
            .map(|(e, t, c, _)| (e, t.translation, c.radius)),
    );
    pets.clear();
    pets.extend(players.iter().filter(|p| p.3).map(|p| p.0));
    let mut lists = FoeLists::new(foes, packs, rivals, sides);
    // `ControllerMonster::FindEnemyUpdate`: every 200 ms `AngerManager::GetNewTarget` picks the
    // angriest living, attackable foe on the anger list whose anger (× 1.3 for the current target)
    // reaches `AngerTolerance`; none: no enemy. The attack / pursue states drop an enemy that fails
    // `IsEnemyValid` (alive, foe, `InPursuitRange`) and return.
    side_of.clear();
    for (_, tf, mut ai, _, _, _, allied, _) in &mut monsters {
        let side = lists.side(&ai.faction, allied);
        side_of.push(side);
        let foes = lists.get(side);
        ai.patrol.leader_pos = ai
            .patrol
            .leader
            .and_then(|l| leaders.get(&l))
            .map(|l| l.pos);
        // The Hidden and Startup states' `EnemyFound` is the empty handler.
        if ai.hidden.is_none() && ai.startup == SpawnStartup::Done {
            find_enemy(
                &mut ai,
                tf.translation,
                foes,
                pets,
                |e| super::ai::asleep(&sleepers, e),
                &living,
                dt,
            );
        }
    }

    for (i, (e, mut tf, mut ai, mut cb, mut ch, ranged, allied, rooted)) in
        (&mut monsters).into_iter().enumerate()
    {
        let side = side_of[i];
        let foes = lists.get_mut(side);
        // Only tick while positive: an unconditional write would dirty `Combatant` every frame for
        // its `Changed<Combatant>` consumers; `<= 0.0` means ready either way.
        if cb.cooldown > 0.0 {
            cb.cooldown -= dt;
        }
        // `Character::CrowdAgentError`: the move stops and the state's `PathFailed` runs. The
        // idle-time states and DodgeAttack do what the path's end does; Flee's is "Return".
        let mut agent = crowd.get_mut(e).ok();
        let path_failed = agent.as_mut().is_some_and(|a| a.take_path_failed());
        if path_failed {
            debug!("monster {e}: path failed");
            ai.path.clear();
            ai.melee.note_path_failed();
        }
        if matches!(ch.state, CharState::KnockedDown | CharState::GettingUp) {
            continue;
        }
        // A weapon charge's warm-up: a dash after the cast is the casting's move; the Pursue's
        // warm-up ends as the attack begins, the Pursue ends or a stun / death took the charge.
        let (charge, marked) = charging.get(e).unwrap_or((false, None));
        if charge && marked.is_none() {
            continue;
        }
        let mut pursuit = marked.map(|p| (p.skill, p.bonus, p.cap));
        let busy = matches!(ch.state, CharState::Attack | CharState::Cast);
        if pursuit.is_some() && (busy || !charge || ai.melee.st != crate::melee::St::Pursue) {
            commands
                .entity(e)
                .try_remove::<(gd_game_core::casting::Charge, crate::casting::ChargePursuit)>();
            pursuit = None;
        }
        ai.melee.note_swing(busy);
        if busy {
            // Flee and DodgeAttack switch the state at once (`SetState`): the swing / cast is cut
            // short, its hit and its cast never land.
            if ai.flee.request.is_none() && ai.dodge.start.is_none() {
                continue;
            }
            debug!("monster {e}: flee / dodge cuts its attack short");
            ch.state = CharState::Idle;
            ch.cast_anim = None;
            commands.entity(e).try_remove::<(
                gd_game_core::casting::Casting,
                crate::casting::AimPoint,
                crate::monster_skills::AllyCast,
            )>();
        }
        if ai.startup == SpawnStartup::Pending {
            ai.startup = if ch.play_scripted(gd_sim::anim::AnimType::Spawn) {
                debug!("monster {e} plays its Spawn animation");
                SpawnStartup::Playing
            } else {
                SpawnStartup::Done
            };
        }
        if ai.startup == SpawnStartup::Playing {
            if ch.state == CharState::Scripted {
                ai.flee.request = None;
                continue;
            }
            ai.startup = SpawnStartup::Done;
        }
        // "AlertBeforePursue": turns to its enemy every update, ignores every event; at the Alert
        // animation's "End" the Pursue under it goes on.
        if let Some(foe) = ai.alert.on {
            ai.flee.request = None;
            ai.dodge.start = None;
            if ch.state == CharState::Alert {
                if let Some((_, fp, _)) = foes.get(foe) {
                    ch.turn.look_at(fp);
                }
                continue;
            }
            ai.alert.on = None;
        }
        if let Some(mut h) = ai.hidden {
            ai.flee.request = None;
            match h.target {
                None => {
                    let me = tf.translation;
                    let closest = foes.nearest(me, ai.view, near);
                    if let Some((foe, d)) = closest
                        && d < h.appear
                    {
                        debug!("hidden monster {e} appears for {foe}");
                        h.target = Some(foe);
                        if h.dissolve_ms != 0 {
                            commands
                                .entity(e)
                                .try_put(AmbushDissolve::begin(h.dissolve_ms));
                        }
                        if !ch.play_scripted(gd_sim::anim::AnimType::Spawn) {
                            h.target = None;
                            ai.hidden = None;
                            ai.enemy = Some(foe);
                            ai.aggro = true;
                        }
                    }
                }
                Some(foe) if ch.state != CharState::Scripted => {
                    ai.hidden = None;
                    ai.enemy = Some(foe);
                    ai.aggro = true;
                }
                Some(_) => {}
            }
            if let Some(slot) = ai.hidden.as_mut() {
                *slot = h;
                continue;
            }
        }
        // DodgeAttack: run to the point at run speed, ignoring every event; its end (or a failed
        // path, or being held in place) is "Return". A frame that does not move it does not end it.
        if let Some(path) = ai.dodge.start.take() {
            ai.path = path;
            ai.dodge.running = true;
            ai.reposition = None;
        }
        if ai.dodge.running {
            ai.flee.request = None;
            let moving = !rooted
                && advance_steered(
                    &mut tf,
                    &mut ai.path,
                    run_speed(&ch),
                    dt,
                    &mut ch.turn,
                    agent.as_deref_mut(),
                );
            if let Some(g) =
                nav.0
                    .ground([tf.translation.x, tf.translation.y + 0.5, tf.translation.z])
            {
                tf.translation.y = g;
            }
            if ai.path.is_empty() || rooted {
                ai.dodge.running = false;
                ai.path.clear();
                ai.give_up = true;
            }
            let want = if moving {
                CharState::Run
            } else {
                CharState::Idle
            };
            if ch.state != want {
                ch.state = want;
            }
            continue;
        }
        if !ai.class.can_move() {
            ai.flee.request = None;
        }
        ai.flee.tick(dt);
        if let Some(enemy) = ai.flee.request.take() {
            debug!(
                "monster flees from {enemy} (flee {} of {})",
                ai.flee.count() + 1,
                ai.flee.max()
            );
            if ai
                .flee
                .enter(enemy, ch.anims.has(gd_sim::anim::AnimType::Flee))
            {
                sound.write(gd_game_core::visuals::PlaySound {
                    pak: ai.flee.sound.unwrap_or_default(),
                    at: Some(tf.translation),
                });
            }
            if ai
                .flee
                .run
                .as_ref()
                .is_some_and(|r| r.roar != crate::flee::Roar::None)
            {
                debug!("monster flees: roar first");
            } else {
                fill_friends(friends, &friends_all[..], e, &ai.faction);
                do_flee(
                    &mut ai,
                    tf.translation,
                    cb.radius,
                    enemy,
                    foes.all(),
                    &friends[..],
                    &nav,
                    slots.scratch,
                );
            }
        }
        // `DoFlee` waits for the roar's "End" (an interruption leaves the state).
        if let Some(run) = ai.flee.run.as_mut() {
            match run.roar {
                crate::flee::Roar::Pending => {
                    run.roar = crate::flee::Roar::Playing;
                    ch.state = CharState::Roar;
                    continue;
                }
                crate::flee::Roar::Playing if ch.state == CharState::Roar => {
                    continue;
                }
                crate::flee::Roar::Playing => {
                    run.roar = crate::flee::Roar::None;
                    let enemy = run.enemy;
                    fill_friends(friends, &friends_all[..], e, &ai.faction);
                    do_flee(
                        &mut ai,
                        tf.translation,
                        cb.radius,
                        enemy,
                        foes.all(),
                        &friends[..],
                        &nav,
                        slots.scratch,
                    );
                }
                crate::flee::Roar::None => {}
            }
        }
        if ai.flee.run.is_some() {
            let run = ai.flee.run.as_mut().unwrap();
            run.timer -= dt;
            let expired = run.timer < 0.0;
            let moving = !rooted
                && advance_steered(
                    &mut tf,
                    &mut ai.path,
                    run_speed(&ch),
                    dt,
                    &mut ch.turn,
                    agent.as_deref_mut(),
                );
            if expired || ai.path.is_empty() {
                end_flee(&mut ai, tf.translation);
                if path_failed {
                    ai.give_up = true;
                }
            }
            if let Some(g) =
                nav.0
                    .ground([tf.translation.x, tf.translation.y + 0.5, tf.translation.z])
            {
                tf.translation.y = g;
            }
            let want = if moving {
                CharState::Run
            } else {
                CharState::Idle
            };
            if ch.state != want {
                ch.state = want;
            }
            continue;
        }
        if core::mem::take(&mut ai.give_up) {
            let mut cx = crate::patrol::Cx {
                id: e,
                slots: &mut slots,
                me: tf.translation,
                radius: cb.radius,
                view_y: ai.view_y,
                leader: ai.patrol.leader.and_then(|l| leaders.get(&l).copied()),
                lost: false,
                nav: &nav,
                points: &patrol_points,
            };
            let ai = &mut *ai;
            ai.melee.leave(cx.slots, e);
            ai.aggro = false;
            ai.returning = true;
            cb.target = None;
            ai.reposition = None;
            ai.patrol.interrupt();
            if ai.class.can_move() {
                ai.patrol.enter_return(&mut cx, &mut ai.home, &mut ai.path);
            }
        }
        if !ai.aggro || ai.flee.run.is_some() {
            ai.reposition = None;
        }
        if let Some(p) = ai.reposition {
            if !ai.repos_pathed {
                ai.repos_pathed = true;
                match nav.0.find_path(
                    slots.scratch,
                    tf.translation.to_array(),
                    p.to_array(),
                    crate::nav::PATH_BUDGET,
                ) {
                    Some(path) => {
                        ai.path.clear();
                        ai.path.extend(path.into_iter().skip(1).map(Vec3::from));
                    }
                    None => ai.reposition = None,
                }
            }
            if ai.reposition.is_some() {
                let moving = !rooted
                    && advance_steered(
                        &mut tf,
                        &mut ai.path,
                        run_speed(&ch),
                        dt,
                        &mut ch.turn,
                        agent.as_deref_mut(),
                    );
                if ai.path.is_empty() {
                    ai.reposition = None;
                }
                if let Some(g) =
                    nav.0
                        .ground([tf.translation.x, tf.translation.y + 0.5, tf.translation.z])
                {
                    tf.translation.y = g;
                }
                let want = if moving {
                    CharState::Run
                } else {
                    CharState::Idle
                };
                if ch.state != want {
                    ch.state = want;
                }
                continue;
            }
            ai.repos_pathed = false;
        } else {
            ai.repos_pathed = false;
        }
        let player = ai.enemy.and_then(|t| foes.get(t));
        let want = match player {
            Some((pe, pp, pr)) if ai.aggro => {
                cb.target = Some(pe);
                // The fight states (melee.rs): Pursue, WaitToAttack, Attack and RepositionForAttack
                // bring the monster to its enemy through the enemy's attack slots. Ranged weapons
                // shoot from their reach. No line-of-sight test: `Skill::GetRequiresLOS` is false
                // for every weapon attack class.
                let approach = crate::monster_skills::approach(
                    skills.get(e).ok(),
                    cb.radius + pr,
                    ranged,
                    starts.get(e).ok(),
                );
                let mut frame = crate::melee::Frame {
                    me: e,
                    pos: tf.translation,
                    radius: cb.radius,
                    dt,
                    foe: (pe, pp, pr),
                    app: &approach,
                    can_move: !rooted && ai.class.can_move(),
                    stationary: !ai.class.can_move(),
                    swing_ready: cb.cooldown <= 0.0,
                    view_y: ai.view_y,
                    leader: ai.patrol.leader,
                    walk: ai.walk,
                    nav: &nav,
                    slots: &mut slots,
                };
                // `DefaultEnemyFoundResponse`: a new enemy (or none in the states yet) is pursued.
                let found = ai.melee.st == crate::melee::St::Idle || ai.melee.enemy() != Some(pe);
                let act = {
                    let ai = &mut *ai;
                    ai.melee.update(&mut frame, &mut ai.path)
                };
                // `Attack::OnBegin` zeroes the swing timer (charge skills).
                if ai.melee.take_swing_reset() {
                    cb.cooldown = 0.0;
                }
                let alerted = found && ai.melee.st == crate::melee::St::Pursue && {
                    let far = tf.translation.distance(pp) > data.engine().alert_distance;
                    let diff = ai.anger_diff(pe);
                    let can_play = ch.anims.has(gd_sim::anim::AnimType::Alert);
                    let (alerted, pak) = ai.alert.enemy_found(pe, can_play, far, diff);
                    if let Some(pak) = pak {
                        sound.write(gd_game_core::visuals::PlaySound {
                            pak,
                            at: Some(tf.translation),
                        });
                    }
                    alerted
                };
                // The Pursue's move carries its skill (`ControllerAI::MoveTo`): a weapon charge warms
                // up on it and moves at the warmed-up run speed below.
                let key = ai.melee.key();
                let pursue = !alerted
                    && act == crate::melee::Act::Run
                    && ai.melee.st == crate::melee::St::Pursue
                    && key.is_some();
                if !(pursue && pursuit.as_ref().is_some_and(|p| Some(p.0) == key)) {
                    if pursuit.take().is_some() {
                        commands
                            .entity(e)
                            .try_remove::<(gd_game_core::casting::Charge, crate::casting::ChargePursuit)>(
                            );
                    }
                    if pursue {
                        let li = skills.get(e).ok().and_then(|ms| {
                            ms.attack
                                .iter()
                                .map(|a| (&a.0, a.1))
                                .chain(ms.specials().iter().map(|s| (&s.skill, s.level_index)))
                                .find(|(s, _)| Some(**s) == key)
                                .map(|(_, li)| li)
                        });
                        crate::casting::begin_pursuit_charge(
                            &mut commands,
                            &data,
                            e,
                            pe,
                            key.unwrap_or_else(crate::secondary::no_skill),
                            li.unwrap_or(0),
                            &tf,
                            ai.faction.is_some() && !allied,
                        );
                    }
                }
                if alerted {
                    debug!("monster {e} is alerted by {pe}");
                    ch.turn.look_at(pp);
                    CharState::Alert
                } else {
                    match act {
                        crate::melee::Act::Return => {
                            ai.give_up = true;
                            ai.melee.leave(&mut slots, e);
                            CharState::Idle
                        }
                        crate::melee::Act::Swing => {
                            // The swing timer re-arms as the attack starts (`ResetSwingTimer`,
                            // `min/maxSwingPause`); `ControllerMonster::Update` counts it down.
                            ai.path.clear();
                            // `AttackEnemyOrReturn`: the swing's attack action turns to the enemy.
                            ch.begin_swing(&tf, Some((pe, pp)), pp);
                            cb.cooldown = ai.swing_pause.0
                                + gd_game_core::rng::f32()
                                    * (ai.swing_pause.1 - ai.swing_pause.0).max(0.0);
                            // `LeadTarget` for a ranged weapon's plain shot.
                            if let Some(rw) = ranged
                                && crate::lead::roll(&ai.lead, mode.0.difficulty)
                            {
                                let tch = lead_targets.get(pe).ok();
                                let path_target = tch.and_then(|(_, p, pet)| {
                                    p.and_then(|p| p.points.last().copied())
                                        .or_else(|| pet.and_then(|p| p.path_target()))
                                });
                                let vel = crate::lead::velocity(pp, path_target, tch.map(|t| t.0));
                                if let Some(p) = crate::lead::aim_projectile(
                                    &data,
                                    rw.projectile,
                                    tf.translation,
                                    (pp, vel),
                                    crate::lead::delay(&data, &ch),
                                    rw.reach,
                                ) {
                                    commands.entity(e).try_put(crate::casting::AimPoint(p));
                                }
                            }
                            CharState::Attack
                        }
                        crate::melee::Act::Stand => {
                            if ai.melee.in_attack() {
                                ch.turn.look_at(pp);
                            }
                            CharState::Idle
                        }
                        crate::melee::Act::Run => {
                            // A warmed-up weapon charge: the move clip at the warmed-up run speed
                            // (`ForceSpeedUpdate`).
                            let paced = pace_speed(&ch, ai.melee.pace(), &ai.walk);
                            let (speed, state, rate) = match &pursuit {
                                Some((_, bonus, cap)) if paced.1 != CharState::Idle => {
                                    let (s, st, r) =
                                        charge_move(&ch, paced.1, Some((*bonus, *cap)));
                                    (s, st, Some(r))
                                }
                                _ => paced,
                            };
                            if !rooted
                                && advance_steered(
                                    &mut tf,
                                    &mut ai.path,
                                    speed,
                                    dt,
                                    &mut ch.turn,
                                    agent.as_deref_mut(),
                                )
                            {
                                ch.move_rate = rate;
                                state
                            } else {
                                CharState::Idle
                            }
                        }
                    }
                }
            }
            _ => {
                let ai = &mut *ai;
                ai.melee.leave(&mut slots, e);
                // Leash: forget the player and walk home. Idle-time states (patrol.rs): patrol,
                // roam, wander, follow the leader; "Return" first after a fight.
                let lost = slots.take_lost(e);
                let mut cx = crate::patrol::Cx {
                    id: e,
                    slots: &mut slots,
                    me: tf.translation,
                    radius: cb.radius,
                    view_y: ai.view_y,
                    leader: ai.patrol.leader.and_then(|l| leaders.get(&l).copied()),
                    lost,
                    nav: &nav,
                    points: &patrol_points,
                };
                if ai.aggro {
                    ai.aggro = false;
                    cb.target = None;
                    ai.patrol.interrupt();
                    if ai.class.can_move() {
                        ai.patrol.enter_return(&mut cx, &mut ai.home, &mut ai.path);
                    }
                }
                if !ai.class.can_move() {
                    ai.path.clear();
                } else if let Some(at) = ai.patrol.update(dt, &mut cx, &mut ai.home, &mut ai.path) {
                    tf.translation = at;
                }
                let walk = ai.patrol.walking();
                let speed = if walk {
                    walk_speed(&ch)
                } else {
                    run_speed(&ch)
                };
                if !rooted
                    && advance_steered(
                        &mut tf,
                        &mut ai.path,
                        speed,
                        dt,
                        &mut ch.turn,
                        agent.as_deref_mut(),
                    )
                {
                    if walk {
                        CharState::Walk
                    } else {
                        CharState::Run
                    }
                } else {
                    CharState::Idle
                }
            }
        };
        if let Some(g) = nav
            .0
            .ground([tf.translation.x, tf.translation.y + 0.5, tf.translation.z])
        {
            tf.translation.y = g;
        }
        if ch.state != want {
            ch.state = want;
        }
    }
}

/// Attacks a foe target as with the button held (re-arms [`crate::player_orders::PrimaryUse`] every frame).
#[cfg(feature = "dev")]
pub(super) fn auto_fight(
    hooks: Res<gd_game_core::hooks::Hooks>,
    mut players: Query<
        (
            &Transform,
            &mut Combatant,
            &mut crate::player_orders::PrimaryUse,
        ),
        (With<Player>, Without<Dead>),
    >,
    targets: Query<
        (Entity, &Transform, SideData),
        (With<Combatant>, Without<Player>, Without<Dead>),
    >,
) {
    if !hooks.gameplay.auto_fight {
        return;
    }
    let Some((tf, mut cb, mut primary)) = players.single_mut() else {
        return;
    };
    let foe = |s: &SideDataItem| Side::Player.foe(side_ref_of(s));
    if cb
        .target
        .is_none_or(|t| !targets.get(t).is_ok_and(|(_, _, s)| foe(&s)))
    {
        cb.target = targets
            .iter()
            .filter(|(_, _, s)| foe(s))
            .map(|(e, t, _)| (e, t.translation.distance(tf.translation)))
            .filter(|(_, d)| *d < hooks.gameplay.auto_fight_range)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(e, _)| e);
    }
    primary.0 = cb.target.is_some();
}

/// The player's attack order on its clicked target: one use of the primary attack
/// ([`crate::player_orders::PrimaryUse`]): walk into reach, swing once; the held button re-arms it.
/// Once spent, the target stays while the swing runs and is dropped after. A pending-action skill
/// goes first. A target no path leads closer to is dropped (`ControllerPlayerStateMoveTo`'s
/// `PathFailed` goes to Idle). A "Kick" breakable is kicked instead (`SelectPrimaryAction`).
/// An evade's recovery is cancelable here; a held swing that ends chains into the next the same
/// frame (`finish_actions` runs before this, `drive_characters` after).
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // ECS system params and query tuples
pub(super) fn player_attack(
    profiles: Res<Profiles>,
    mut commands: Commands,
    mut scratch: Local<gd_sim::nav::PathScratch>,
    mut players: Query<
        (
            Entity,
            &mut Transform,
            &mut MovePath,
            &mut Combatant,
            &mut Character,
            &CharCold,
            &mut gd_game_core::casting::Caster,
            (
                &gd_game_core::player::Loadout,
                &gd_game_core::player::EffectiveSkills,
            ),
            Option<&gd_game_core::casting::RangedWeapon>,
            Option<&gd_game_core::weapon_pool::SkillLinks>,
            Has<crate::movement::Rooted>,
            &mut crate::player_orders::PrimaryUse,
            Option<&gd_game_core::casting::Casting>,
            Option<&gd_game_core::casting::LastCast>,
        ),
        (
            With<Player>,
            Without<Dead>,
            Without<gd_game_core::casting::SpellAttacker>,
            Without<crate::movement::Stunned>,
        ),
    >,
    targets: Query<
        (
            Entity,
            &Transform,
            &Combatant,
            Option<&Character>,
            Has<MonsterAi>,
            SideData,
        ),
        (Without<Player>, Without<Dead>),
    >,
    coll: Res<crate::collision::WorldCollision>,
    data: Res<GameData>,
    meshes: Res<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    breakables: Query<&gd_game_core::world::Breakable>,
    options: Option<Res<gd_game_core::options::GameOptions>>,
    nav: Res<Nav>,
    time: Res<Time>,
    mut pool_rng: ResMut<crate::weapon_pool::PoolRng>,
) {
    let Some((
        e,
        mut tf,
        mut path,
        mut cb,
        mut ch,
        cold,
        mut caster,
        (loadout, effective),
        ranged,
        links,
        rooted,
        mut primary,
        casting,
        last_cast,
    )) = players.single_mut()
    else {
        return;
    };
    if cb.cooldown > 0.0 {
        cb.cooldown -= time.delta_secs();
    }
    let Some(t) = cb.target else { return };
    if !primary.0 {
        if !matches!(ch.state, CharState::Attack | CharState::Cast) {
            cb.target = None;
        }
        return;
    }
    // The held button's repeat of the running skill is dropped (`AttackAction::QueryActionPermission`):
    // it spends the armed use without a new swing, so a press attacks once and only a repeat past the
    // clip's `AllowInterrupt` chains the next.
    if matches!(ch.state, CharState::Attack | CharState::Cast) {
        let running = crate::casting::running_skill(&ch, casting, last_cast);
        let same = caster.slots[gd_game_core::casting::SLOT_LEFT]
            .is_some_and(|s| crate::casting::repeats_running(&data, running, s));
        if same || !ch.allow_interrupt {
            primary.0 = false;
            return;
        }
    }
    if matches!(ch.state, CharState::KnockedDown | CharState::GettingUp) {
        return;
    }
    // A target that is no longer the player's to aim at (an `Allied` monster, a guard, a converted
    // one) is dropped.
    let Ok((_, ttf, tcb, tch, is_monster, tside)) = targets.get(t) else {
        cb.target = None;
        return;
    };
    if !super::player_target(breakables.get(t).ok(), &tside) {
        cb.target = None;
        return;
    }
    // The Move slot keeps a breakable as its target only with `breakingMoveTo`, never a character
    // (`InGameUI::HandleMouseEvent`); a target it may not keep is walked to, not attacked.
    if caster.slots[gd_game_core::casting::SLOT_LEFT].is_some_and(crate::hotbar::is_move_to)
        && !crate::hotbar::move_slot_keeps(
            false,
            breakables.get(t).is_ok(),
            options.is_none_or(|o| o.flag(Opt::BreakingMoveTo)),
        )
    {
        cb.target = None;
        return;
    }
    let to = ttf.translation - tf.translation;
    // The kick is melee whatever the weapon (`Skill_Kick::GetValidTarget`).
    let kick = breakables.get(t).is_ok_and(|b| {
        data.db
            .get_sym(b.record)
            .is_some_and(crate::hotbar::kicks_breakable)
    });
    let reach = if kick {
        cb.reach(tcb)
    } else {
        ranged.map_or(cb.reach(tcb), |r| r.reach.max(cb.reach(tcb)))
    };
    // A ranged shot at a character needs line of sight (`IsTargetInLOS`). PORT: the plain ranged
    // swing repositions too.
    let blocked = !kick && ranged.is_some() && is_monster && {
        let (head, aim) = crate::monster_skills::sight_ray(&meshes, &ch, &tf, ttf, tch);
        !crate::monster_skills::target_in_los(&coll, head, ttf.translation, aim)
    };
    // `ControllerPlayerStateUseSkill::GetSkillUseTolerance`: 2.0 when the target is the current
    // target and moving, else 1.0.
    let tolerance = if tch.is_some_and(|c| {
        matches!(
            c.state,
            CharState::Run | CharState::Walk | CharState::Charge
        )
    }) {
        2.0
    } else {
        1.0
    };
    if !blocked && Vec2::new(to.x, to.z).length() <= reach + tolerance {
        path.points.clear();
        if !matches!(ch.state, CharState::Attack | CharState::Cast)
            && !(ch.state == CharState::Evade && ch.evade_warmup)
            && !matches!(
                cold.queued,
                Some(gd_game_core::character::QueuedAction::Cast(_))
            )
        {
            if ch.state == CharState::Evade {
                commands
                    .entity(e)
                    .try_remove::<(crate::evade::Evading, gd_game_core::casting::Leap)>();
            }
            if kick {
                primary.0 = !crate::casting::try_cast(
                    &mut commands,
                    &data,
                    e,
                    &mut tf,
                    &mut caster,
                    loadout,
                    effective,
                    links,
                    &profiles[cb.profile].totals,
                    &mut ch,
                    &mut path,
                    crate::casting::default_kick(),
                    ttf.translation,
                    Some(t),
                    cb.radius + tcb.radius,
                    gd_game_core::casting::Use::Request,
                    gd_game_core::casting::Walk::new(false, 0, true),
                );
            } else {
                ch.state = CharState::Attack;
                ch.begin_swing(&tf, Some((t, ttf.translation)), ttf.translation);
                crate::weapon_pool::start_swing(&mut commands, e, links, &mut pool_rng.0);
                primary.0 = false;
            }
        }
    } else if !matches!(ch.state, CharState::Attack | CharState::Cast)
        && !(ch.state == CharState::Evade && ch.evade_warmup)
        && path.points.is_empty()
        && !rooted
    {
        if ch.state == CharState::Evade {
            commands
                .entity(e)
                .try_remove::<(crate::evade::Evading, gd_game_core::casting::Leap)>();
            ch.state = CharState::Run;
        }
        let dest = if blocked {
            crate::monster_skills::los_spot(
                &coll,
                &nav,
                &mut scratch,
                tf.translation,
                ttf.translation,
                reach,
                ch.center().y,
            )
            .unwrap_or(ttf.translation)
        } else {
            ttf.translation
        };
        match nav.0.find_path(
            &mut scratch,
            tf.translation.to_array(),
            dest.to_array(),
            crate::nav::PATH_BUDGET_LONG,
        ) {
            Some(p) => {
                path.points.clear();
                path.points.extend(p.into_iter().skip(1).map(Vec3::from));
            }
            None => cb.target = None,
        }
    }
}
