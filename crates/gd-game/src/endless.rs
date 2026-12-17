//! The Shattered Realm's running dungeon (host side of `gd_story::endless`).
//!
//! `EndlessDungeon_Generator::Update`: while the main player stands in the active floor, the section's first
//! entry (`sectionEntered`, cleared at each generation) starts the bonus timer if no timer ever ran
//! (`timerRan`) or the last boss beat the clock (`bonusComplete`); starting it sets `timerRan` and clears
//! `bonusComplete`. Both flags last the session: once a boss is killed after the clock ran out, no later
//! section is timed (no bonus chests either). The generator activates each loaded `ProxyEndless` of the
//! floor ([`crate::monsters::EndlessProxy`]); a floor ends when all its proxies ran and their monsters are
//! dead, counted in the level state ([`ProxyStates`]) so a monster whose level streamed out is not dead.
//! `GameEngine::OnCreatureDeath`: a dungeon monster's kill (any floor; none on `blacklistedHeroes`) adds
//! hero 4 s / boss 12 s / nemesis 12 s of bonus time while the boss lives and counts toward the kill chain
//! (pays `killCountBonusTime` after [`gd_story::endless::Ruleset::kill_count_reset_ms`] without a kill once
//! `killCountMinimum` kills are in); one in the active non-boss floor adds 1 to its progress.
//! `IncrementProgress`: at the floor total the next floor becomes active, the finished floor's proxies are
//! disabled and its monsters killed (`KillMonstersInRegion`). A boss floor ends when every boss of its
//! proxies is dead (`IsReallyDead`): `bossDead`, and `bonusComplete` when the timer still ran; then the
//! bonus timer resets (event 64) and event 67 type 1 makes the HUD play `bossCompleteSound` and unlock
//! [`BOSS_TUTORIAL_PAGE`].
//!
//! The ruleset's per-difficulty fields are read at the session's mode (`gd_story::endless::Ruleset::slot`).
//!
//! A monster standing in a dungeon region is flagged `inEndlessDungeon` at its `Monster::InitialUpdate`, whatever
//! spawned it ([`crate::monsters::in_dungeon_at`]); the flag selects the dungeon's balance pak and the overrides of
//! [`dungeon_monsters`].
//!
//! Buff shrines: a shrine proxy activated after the dungeon used every accessory pool places no shrine
//! ([`spawn_activated_shrines`]); `EndlessBuffShrine::RequestToUse`: the player casts the shrine's
//! `Skill_BuffOther`, so its pets within 30 m get it too ([`use_shrine`]); the dispels reach the pets of
//! the player's pet pen ([`dispel_endless_buffs`]).
//!
//! PORT: the dungeon's monsters are its activated proxies' (the engine flags a monster in any of its regions).
//!
//! Nothing of a run reaches the save: `ExitPlayingMode` deletes the generator, `EnableGameEngine` sets
//! `dungeonsGenerated` to 0, and the dungeon objects' `SaveState` goes only into the in-memory level state.
//! A run leaves only the scripts' quests and tokens and the `PlayStats` endless souls / essence. Here the run
//! is session state (`gd_story::story::Endless`, [`ProxyStates`], [`ShrineMemory`]); the stamp rule is
//! [`drop_stale_proxies`].
use crate::monsters::{EndlessProxy, spawn_state};
use gd_game_actors::combat::MonsterKilled;
use gd_game_core::combat::Dead;
use gd_game_core::combat::Profiles;
use gd_game_core::monsters::Monster;
use gd_game_core::monsters::ProxyStates;
use gd_game_core::skill_buffs::{ReceivedBuff, ReceivedBuffs};
use gd_game_core::story::StoryRuntime;

use crate::prelude::*;

/// The tutorial page the Shattered Realm HUD unlocks when a Shard's boss dies (`tagQuickTip67`).
pub const BOSS_TUTORIAL_PAGE: u32 = 0x42;

pub fn activate_proxies(
    mut commands: Commands,
    rt: Option<NonSendMut<StoryRuntime>>,
    proxies: Query<&EndlessProxy>,
    mut states: ResMut<ProxyStates>,
    mut profiles: ResMut<Profiles>,
    rules: Res<gd_game_core::rules::CombatRules>,
    mut assets: gd_game_actors::creature::Spawner,
    factions: Option<Res<gd_game_core::factions::PlayerFactions>>,
    mode: Res<gd_game_core::session::GameMode>,
    mut anims: ResMut<gd_game_core::character::AnimCache>,
    mut clips: Local<gd_game_actors::creature::ClipLists>,
    mut new: gd_game_core::session::NewSession,
) {
    if new.begun() {
        clips.clear();
    }
    let Some(mut rt) = rt else { return };
    let story = &mut rt.story;
    let region = story.player.region;
    let st = &mut *story;
    let e = &mut st.endless;
    let Some(d) = e.dungeon.as_mut() else { return };
    let Some(floor) = d.floors.get_mut(d.active) else {
        return;
    };
    if !region.is_some_and(|r| floor.regions.contains(&r)) {
        return;
    }
    // The section's first entry: its bonus timer (`SetBonusTimer`, the `timer*` equation) only in the
    // session's first timed section or after a boss beat the clock.
    if !e.timer_started {
        e.timer_started = true;
        if e.timer_ever && !e.bonus_complete {
            debug!("endless: no timer (the last boss did not beat the clock)");
        } else {
            e.timer_ever = true;
            e.bonus_complete = false;
            if let Some(rs) = gd_story::endless::Ruleset::load(
                assets.data.db,
                &d.ruleset,
                gd_story::endless::Ruleset::slot(&mode.0),
            ) {
                let ms = rs.timer_ms(e.generated);
                st.game.survival.set_timer(ms, false);
            }
        }
    }
    // uid → proxy entity, built only while a proxy of the floor is not activated.
    let mut by_uid: Option<anvil_platform::collections::HashMap<_, &EndlessProxy>> = None;
    // PORT: the engine activates the floor's proxies in one frame; here a proxy waits until its monsters'
    // meshes and clips are parsed ([`gd_game_actors::creature::ready_to_spawn`]), at most
    // [`gd_game_actors::creature::SPAWNS_PER_FRAME`] spawns a frame.
    let mut budget = gd_game_actors::creature::SPAWNS_PER_FRAME;
    let deadline = anvil_platform::time::Instant::now() + gd_game_actors::creature::CLIPS_BUDGET;
    for p in floor.proxies.iter_mut().filter(|p| !p.activated) {
        let by_uid = by_uid.get_or_insert_with(|| {
            proxies
                .iter()
                .filter_map(|ep| Some((ep.uid?, ep)))
                .collect()
        });
        let Some(&ep) = by_uid.get(&p.entity.uid) else {
            continue;
        };
        let Some(list) = states.0.get_mut(&ep.key) else {
            continue;
        };
        let mut ready = true;
        for m in list.iter().filter(|m| m.alive && m.pending) {
            ready &= gd_game_actors::creature::ready_to_spawn(
                &mut assets,
                &mut anims,
                &mut clips,
                m.record.as_str(),
                m.variant,
                deadline,
            );
        }
        if !ready || budget == 0 {
            continue;
        }
        p.activated = true;
        debug!("endless: floor ", d.active, " activates a proxy");
        e.activated.push((d.active, ep.key));
        // `SetActive` restamps it: no longer stale.
        e.stale.retain(|k| *k != ep.key);
        for (i, m) in list.iter_mut().enumerate() {
            if m.alive && m.pending {
                m.pending = false;
                budget = budget.saturating_sub(1);
                spawn_state(
                    &mut commands,
                    &assets.data,
                    &mut assets.bodies,
                    &mut assets.meshes,
                    &rules,
                    factions.as_deref(),
                    &mut profiles,
                    m,
                    (ep.key.0, ep.key.1, i),
                    &ep.patrol,
                );
            }
        }
    }
}

/// The running dungeon's ruleset, loaded once per ruleset record and mode slot and shared by the systems that read
/// it (`progress`, the dungeon monsters' loot). `progress` drops it with each new session.
#[derive(Default)]
pub struct DungeonRules {
    name: String,
    slot: usize,
    rules: Option<gd_story::endless::Ruleset>,
    /// `allowedItems` as record ids.
    allowed: gd_formats::sym::SymSet,
}
anvil_ecs::resources!(DungeonRules);

impl DungeonRules {
    /// The ruleset record `name` for `slot`.
    pub fn get(
        &mut self,
        db: &gd_formats::vfs::Database,
        name: &str,
        slot: usize,
    ) -> Option<&gd_story::endless::Ruleset> {
        if self.rules.is_none() || self.name != name || self.slot != slot {
            self.rules = gd_story::endless::Ruleset::load(db, name, slot);
            self.name.clear();
            self.name.push_str(name);
            self.slot = slot;
            self.allowed.clear();
            if let Some(rs) = &self.rules {
                self.allowed
                    .extend(rs.allowed_items.iter().map(|a| Sym::new(a)));
            }
        }
        self.rules.as_ref()
    }

    /// Whether the ruleset ([`Self::get`]) lets `item` drop.
    pub fn allows(&self, item: gd_formats::name::Name) -> bool {
        self.allowed.contains(&item.sym())
    }
}

/// Kills, the kill chain's bonus time, floor progress and the boss floor.
pub fn progress(
    mut commands: Commands,
    mut players: Query<(Entity, Option<&mut ReceivedBuffs>), With<gd_game_core::player::Player>>,
    time: Res<Time>,
    mut carry: Local<f32>,
    rt: Option<NonSendMut<StoryRuntime>>,
    data: Res<gd_game_core::data::GameData>,
    mut killed: MessageReader<MonsterKilled>,
    monsters: Query<(&Monster, Has<Dead>)>,
    mut states: ResMut<ProxyStates>,
    (mut tutorial, mut stats): (
        MessageWriter<crate::tutorials::UnlockTutorial>,
        MessageWriter<crate::play_stats::PlayStat>,
    ),
    mode: Res<gd_game_core::session::GameMode>,
    (mut fresh, mut cached): (gd_game_core::session::NewSession, ResMut<DungeonRules>),
    mut keys_buf: Local<Vec<(usize, u32)>>,
) {
    if fresh.begun() {
        *cached = DungeonRules::default();
    }
    let Some(mut rt) = rt else { return };
    let rt = &mut *rt;
    let story = &mut rt.story;
    let st = &mut *story;
    let region = st.player.region;
    let e = &mut st.endless;
    let Some(d) = e.dungeon.as_mut() else {
        killed.clear();
        return;
    };
    let slot = gd_story::endless::Ruleset::slot(&mode.0);
    let Some(rs) = cached.get(data.db, &d.ruleset, slot) else {
        return;
    };
    let dt = gd_game_core::session::frame_ms(&mut carry, &time);
    let revealed = d.reveal_monsters();
    let active = d.active;
    keys_buf.clear();
    keys_buf.extend(
        e.activated
            .iter()
            .filter(|(f, _)| *f == active)
            .map(|(_, k)| *k),
    );
    let keys: &[(usize, u32)] = &keys_buf;
    let boss_floor = d.floors.get(active).is_some_and(|f| f.floor.boss);
    // `GameEngine::OnCreatureDeath`: a dungeon monster not on `blacklistedHeroes` adds bonus time while the
    // boss lives and joins the kill chain; one of the active non-boss floor adds progress and rolls its
    // essence. Boss essences come queued from `loot::on_kill`.
    let mut essences: Vec<String> = core::mem::take(&mut e.essence_queue);
    for k in killed.read() {
        let Ok((m, _)) = monsters.get(k.entity) else {
            continue;
        };
        let key = (m.slot.0, m.slot.1);
        if !e.activated.iter().any(|(_, a)| *a == key)
            || rs
                .blacklisted_heroes
                .iter()
                .any(|b| b.eq_ignore_ascii_case(m.record.as_str()))
        {
            continue;
        }
        if !e.boss_dead {
            let bonus = rs.bonus_for_class(k.class.name());
            if bonus > 0 && st.game.survival.timer_ms > 0 {
                st.game.survival.timer_add(bonus);
                info!("endless: +", bonus, " ms bonus time (", m.record, ")");
                if let Some(t) = rt.tags.get("tagEndlessDungeonHeroBonusTime") {
                    e.texts.push(gd_story::endless::bonus_text(t, None, bonus));
                }
            }
        }
        e.chain.kill(rs.kill_count_reset_ms);
        if keys.contains(&key)
            && !boss_floor
            && let Some(f) = d.floors.get_mut(active)
        {
            f.progress += 1.0;
            // `ControllerMonster::DropLoot`: `rand(0, 100) <= chance` for its classification. The item is
            // auto-picked up and used at once, so it is applied here without an item entity.
            let idx = gd_story::endless::Ruleset::essence_index(k.class.name());
            if !rs.essence_item[idx].is_empty()
                && gd_game_core::rng::f32() * 100.0 <= rs.essence_chance[idx]
            {
                essences.push(rs.essence_item[idx].clone());
            }
        }
    }
    for item in essences {
        let Some(rec) = data.db.get(&item) else {
            continue;
        };
        if let Some(f) = d.floors.get_mut(active) {
            f.progress += rec.f32("progressAmount").unwrap_or(0.0);
        }
        let Some(skill) = rec.str("skillName") else {
            continue;
        };
        let Some(buff) = data.db.get(skill).and_then(|s| s.str("buffSkillName")) else {
            continue;
        };
        // `Skill_ChargedBuffOther::IncrementCharge(skillIncrement)` (default 1), clamped to
        // `skillChargeLevel`.
        let buff_rec = data.db.get(buff);
        let max = buff_rec
            .and_then(|b| gd_sim::stats::level_value(b, "skillChargeLevel", 0))
            .unwrap_or(0.0)
            .max(0.0) as u32;
        let inc = rec.f32("skillIncrement").unwrap_or(1.0).max(0.0) as u32;
        e.soul_charges = e.soul_charges.saturating_add(inc).min(max);
        debug!("endless: essence ", item, ": soul charges ", e.soul_charges);
        if e.soul_charges == 0 {
            continue;
        }
        if let Some((player, list)) = players.single_mut() {
            // `Skill_ChargedBuffOther::TargetResult` at the charge's level.
            stats.write(crate::play_stats::PlayStat::Essence {
                buff,
                level: e.soul_charges,
            });
            // Each pickup refreshes the buff for `skillChargeDuration` at the charge level.
            let secs = buff_rec
                .and_then(|b| {
                    gd_sim::stats::level_value(
                        b,
                        "skillChargeDuration",
                        e.soul_charges as usize - 1,
                    )
                })
                .unwrap_or(0.0);
            let b = ReceivedBuff::new(
                data.db,
                Sym::new(buff),
                Sym::new(skill),
                e.soul_charges as usize - 1,
                player,
                &[],
                secs,
            );
            match list {
                Some(mut l) => {
                    l.land(b, |_| true);
                }
                None => {
                    let mut l = ReceivedBuffs::default();
                    l.land(b, |_| true);
                    commands.entity(player).try_put(l);
                }
            }
            commands
                .entity(player)
                .try_put(gd_game_core::player::ProfileDirty);
        }
    }
    // The kill chain pays out once it pauses (only a positive bonus reaches the timer).
    let kills = e.chain.count;
    if let Some(ms) = e.chain.tick(dt, e.boss_dead, rs)
        && ms > 0
        && st.game.survival.timer_ms > 0
    {
        st.game.survival.timer_add(ms);
        info!(
            "endless: kill chain of ",
            kills, ": +", ms, " ms bonus time"
        );
        if let Some(t) = rt.tags.get("tagEndlessDungeonBonusTime") {
            e.texts
                .push(gd_story::endless::bonus_text(t, Some(kills), ms));
        }
    }
    // The maps start marking the floor's last monsters.
    if !revealed && d.reveal_monsters() {
        info!(
            "endless: floor ",
            active, " at 80 %: its monsters are revealed"
        );
        gd_game_core::visuals::notify(&mut commands, "endlessreveal");
    }
    // Living monsters come from the level state, not the loaded entities (`IsReallyDead` reads the proxy's
    // spawned list). The floor rules only test for none left: 0 or 1.
    let alive = |states: &ProxyStates, keys: &[(usize, u32)], bosses_only: bool| {
        usize::from(
            keys.iter()
                .filter_map(|k| states.0.get(k))
                .flatten()
                .any(|m| {
                    m.alive
                        && !m.pending
                        && (!bosses_only
                            || matches!(
                                m.class,
                                gd_game_core::monsters::Class::Boss
                                    | gd_game_core::monsters::Class::Quest
                            ))
                }),
        )
    };
    let finish = |d: &mut gd_story::endless::Dungeon,
                  e_keys: &mut Vec<(usize, u32)>,
                  keys: &[(usize, u32)],
                  states: &mut ProxyStates| {
        if let Some(f) = d.floors.get_mut(active) {
            f.progress = f.total;
        }
        // Disabled for good: nothing held spawns later.
        for k in keys {
            if let Some(list) = states.0.get_mut(k) {
                for m in list.iter_mut().filter(|m| m.pending) {
                    m.alive = false;
                }
            }
        }
        e_keys.extend(keys);
    };
    if boss_floor {
        if !e.boss_dead && d.boss_floor_done(alive(&states, keys, true)) {
            e.boss_dead = true;
            if st.game.survival.timer_ms > 0 {
                e.bonus_complete = true;
            }
            info!("endless: the boss is dead (bonus ", e.bonus_complete, ")");
            finish(d, &mut e.kill_keys, keys, &mut states);
            // `SetEndlessTimer(0, 0, reset 1)` (event 64), then event 67 type 1: the HUD, while shown,
            // unlocks the end-of-Shard tutorial page.
            st.game.survival.reset_timer(false);
            if region.is_some_and(|r| d.floors.iter().any(|f| f.regions.contains(&r))) {
                tutorial.write(crate::tutorials::UnlockTutorial(BOSS_TUTORIAL_PAGE));
            }
            gd_game_core::visuals::notify(&mut commands, "endlessbosscomplete");
        }
        return;
    }
    if d.normal_floor_done(alive(&states, keys, false)) {
        finish(d, &mut e.kill_keys, keys, &mut states);
        d.active += 1;
        info!(
            "endless: floor ",
            active, " done, floor ", d.active, " is active"
        );
    }
}

/// `ShowCinematicText` type 9.
pub fn show_texts(
    mut rt: Option<NonSendMut<StoryRuntime>>,
    mut out: MessageWriter<gd_game_core::story::CinematicText>,
) {
    let Some(rt) = rt.as_mut() else { return };
    let texts = core::mem::take(&mut rt.story.endless.texts);
    for t in texts {
        out.write(gd_game_core::story::CinematicText::plain(t, 9));
    }
}

/// `KillMonstersInRegion` for a finished floor: its remaining monsters die.
pub fn kill_finished_floor(
    mut commands: Commands,
    rt: Option<NonSendMut<StoryRuntime>>,
    mut monsters: Query<
        (
            Entity,
            &Monster,
            &Transform,
            &mut gd_game_core::character::Character,
            &mut gd_game_core::combat::Combatant,
        ),
        Without<Dead>,
    >,
    mut states: ResMut<ProxyStates>,
    mut killed: gd_game_actors::combat::KillWriter,
) {
    let Some(mut rt) = rt else { return };
    let keys = core::mem::take(&mut rt.story.endless.kill_keys);
    if keys.is_empty() {
        return;
    }
    for (e, m, tf, mut ch, mut cb) in &mut monsters {
        if !keys.contains(&(m.slot.0, m.slot.1)) {
            continue;
        }
        cb.life = 0.0;
        gd_game_actors::combat::kill(
            &mut commands,
            e,
            tf.translation,
            Some(&mut ch),
            Some(m),
            false,
            &mut states,
            &mut killed,
            None,
        );
    }
}

/// The HUD's objective line (`UIEndlessHud::Update`): `tagEndlessFloorBoss` (`...BossDead` once dead) in
/// the boss region, else `tagEndlessFloorNotComplete` / `tagEndlessFloorComplete`. It replaces the whole
/// objective list when it is not already the list.
pub fn sync_objectives(rt: Option<NonSendMut<StoryRuntime>>) {
    let Some(mut rt) = rt else { return };
    let story = &mut rt.story;
    let st = &mut *story;
    let Some(region) = st.player.region else {
        return;
    };
    if !st.endless.in_dungeon(region, false) {
        return;
    }
    let tag = if st.endless.is_boss_region(region) {
        if st.endless.boss_dead {
            "tagEndlessFloorBossDead"
        } else {
            "tagEndlessFloorBoss"
        }
    } else if st.endless.in_dungeon(region, true) {
        "tagEndlessFloorNotComplete"
    } else {
        "tagEndlessFloorComplete"
    };
    let obj = &mut st.game.survival.objectives;
    if !obj.iter().any(|(t, _)| t == tag) {
        *obj = vec![(tag.to_owned(), 0)];
    }
}

/// `Game.RemoveEndlessSoulBuffs` / `RemoveEndlessShrineBuffs`: the soul (`SkillBuff_PassiveCharged`) /
/// shrine (`SkillBuff_PassiveEndless`) buffs end on the main player and its pet pen's pets (not the quest
/// pet pen); the soul charges reset.
pub fn dispel_endless_buffs(
    mut commands: Commands,
    mut events: MessageReader<gd_game_core::story::StoryEffect>,
    rt: Option<NonSendMut<StoryRuntime>>,
    data: Res<gd_game_core::data::GameData>,
    players: Query<Entity, With<gd_game_core::player::Player>>,
    mut buffs: Query<(
        Entity,
        &mut ReceivedBuffs,
        Option<&gd_game_actors::pets::Pet>,
    )>,
) {
    use gd_story::story::Effect;
    let (mut souls, mut shrines) = (false, false);
    for e in events.read() {
        match e.0 {
            Effect::RemoveEndlessSoulBuffs => souls = true,
            Effect::RemoveEndlessShrineBuffs => shrines = true,
            _ => {}
        }
    }
    if !souls && !shrines {
        return;
    }
    if souls && let Some(mut rt) = rt {
        rt.story.endless.soul_charges = 0;
    }
    let Some(player) = players.single() else {
        return;
    };
    for (e, mut list, pet) in &mut buffs {
        let is_player = e == player;
        if !is_player && !pet.is_some_and(|p| p.owner == player && !p.quest) {
            continue;
        }
        let before = list.list.len();
        list.list.retain(|b| {
            let class = data.db.get_sym(b.buff).map(|r| r.class).unwrap_or("");
            !(souls && class == "SkillBuff_PassiveCharged"
                || shrines && class == "SkillBuff_PassiveEndless")
        });
        if list.list.len() != before {
            list.changed = true;
            if is_player {
                commands
                    .entity(e)
                    .try_put(gd_game_core::player::ProfileDirty);
            }
        }
    }
}

/// The soul buff ran out: its charges reset.
pub fn soul_expiry(
    mut commands: Commands,
    rt: Option<NonSendMut<StoryRuntime>>,
    data: Res<gd_game_core::data::GameData>,
    players: Query<(Entity, Option<&ReceivedBuffs>), With<gd_game_core::player::Player>>,
) {
    let Some(mut rt) = rt else { return };
    let story = &mut rt.story;
    if story.endless.soul_charges == 0 {
        return;
    }
    let Some((player, list)) = players.single() else {
        return;
    };
    let has = list.is_some_and(|l| {
        l.list.iter().any(|b| {
            data.db
                .get_sym(b.buff)
                .is_some_and(|r| r.class == "SkillBuff_PassiveCharged")
        })
    });
    if !has {
        story.endless.soul_charges = 0;
        commands
            .entity(player)
            .try_put(gd_game_core::player::ProfileDirty);
    }
}

/// `Player::CharacterIsDying`: a death in the dungeon takes the ruleset's `dyingPenalty` from the bonus
/// timer.
pub fn dying_penalty(
    profiles: Res<Profiles>,
    died: Query<(), (With<gd_game_core::player::Player>, Added<Dead>)>,
    rt: Option<NonSendMut<StoryRuntime>>,
    data: Res<gd_game_core::data::GameData>,
    mode: Res<gd_game_core::session::GameMode>,
    mut monsters: Query<
        (
            &mut gd_game_core::combat::Combatant,
            &gd_game_actors::combat::MonsterAi,
        ),
        (
            Without<Dead>,
            Without<gd_game_actors::combat::Allied>,
            With<gd_game_core::monsters::InEndlessDungeon>,
        ),
    >,
) {
    if died.is_empty() {
        return;
    }
    let Some(mut rt) = rt else { return };
    let story = &mut rt.story;
    let st = &mut *story;
    let Some(d) = st.endless.dungeon.as_ref() else {
        return;
    };
    if !st
        .player
        .region
        .is_some_and(|r| st.endless.in_dungeon(r, false))
    {
        return;
    }
    let Some(rs) = gd_story::endless::Ruleset::load(
        data.db,
        &d.ruleset,
        gd_story::endless::Ruleset::slot(&mode.0),
    ) else {
        return;
    };
    info!("endless: died, bonus timer -", rs.dying_penalty_ms, " ms");
    st.game.survival.timer_subtract(rs.dying_penalty_ms);
    // `Monster::OnKilledPlayer`: every monster that was after the player heals `healthGainOnKillPct` % of
    // its max life (from `healthGainOnKillDifficulty`; only a monster flagged `inEndlessDungeon` and not of the
    // player's faction has it: `Monster::InitialUpdate`), through `Character::TakeBonus` →
    // `CharacterBio::GetBonusLifeAmount`, so its heal modifiers apply ([`gd_game_core::casting::bonus_life`]).
    if rs.health_gain_pct > 0.0 && mode.0.challenge >= rs.health_gain_challenge {
        for (mut cb, ai) in &mut monsters {
            if ai.aggro {
                let heal = gd_game_core::casting::bonus_life(
                    &profiles[cb.profile].sheet,
                    0.0,
                    rs.health_gain_pct,
                );
                cb.life = (cb.life + heal).min(profiles[cb.profile].sheet.life);
            }
        }
    }
}

/// An exit gate (`FixedItemDungeonTeleport`): stands where the player was in a finished floor, travels to
/// the active floor's entrance when used, and goes when its dungeon is over.
pub struct EndlessGate {
    /// The dungeon stamp (`Dungeon::id`): a gate of an older dungeon is stale.
    pub stamp: u32,
    pub floor: usize,
}
anvil_ecs::components!(EndlessGate);

pub const EXIT_GATE_RECORD: &str =
    "records/endlessdungeon/doors/endlessdungeon_riftgate_personal.dbr";

/// `EndlessDungeon_Generator::Update`: while the player stands in a floor behind the active one, one exit
/// gate is created for that floor at the player's position; a gate whose dungeon stamp is stale is removed
/// (the engine waits 500 ms; PORT: at once).
pub fn exit_gates(
    mut commands: Commands,
    rt: Option<NonSend<StoryRuntime>>,
    gates: Query<(Entity, &EndlessGate)>,
    players: Query<&Transform, With<gd_game_core::player::Player>>,
) {
    let Some(rt) = rt else { return };
    let story = &rt.story;
    let d = story.endless.dungeon.as_ref();
    for (e, g) in &gates {
        if d.is_none_or(|d| d.id != g.stamp) {
            commands.entity(e).try_despawn();
        }
    }
    let (Some(d), Some(region), Some(tf)) = (d, story.player.region, players.single()) else {
        return;
    };
    let Some(k) = d.floors.iter().position(|f| f.regions.contains(&region)) else {
        return;
    };
    if k < d.active && !gates.iter().any(|(_, g)| g.stamp == d.id && g.floor == k) {
        info!("endless: exit gate for floor ", k);
        gd_game_core::visuals::notify(&mut commands, EXIT_GATE_RECORD);
        commands.spawn((
            EndlessGate {
                stamp: d.id,
                floor: k,
            },
            crate::player_orders::Interactable::fixed(1.0),
            Transform::from_translation(tf.translation),
        ));
    }
}

/// `FixedItemDungeonTeleport::RequestToUse`: in reach, the player travels to the active floor's entrance
/// and the soul buffs are dispelled (the gate is reusable).
pub fn use_exit_gate(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    gates: Query<(Entity, &GlobalTransform), With<EndlessGate>>,
    mut players: Query<
        (
            &Transform,
            &mut gd_game_actors::movement::MovePath,
            &mut gd_game_core::player_orders::InteractTarget,
            &gd_game_core::combat::Combatant,
        ),
        With<gd_game_core::player::Player>,
    >,
    rt: Option<NonSendMut<StoryRuntime>>,
    data: Res<gd_game_core::data::GameData>,
    mut travel: MessageWriter<gd_game_core::riftgates::GateTravel>,
    activity: Res<gd_game_actors::teleport::TeleportActivity>,
    #[cfg(feature = "dev")] mut fresh: gd_game_core::session::NewSession,
    #[cfg(feature = "dev")] mut tried: Local<Vec<Entity>>,
) {
    // Gate ids are the session's (a reused id is a new gate).
    #[cfg(feature = "dev")]
    if fresh.begun() {
        tried.clear();
    }
    let Some((ptf, mut path, mut interact, pcb)) = players.single_mut() else {
        return;
    };
    #[cfg(feature = "dev")]
    let test = hooks.gameplay.use_exit_gate;
    #[cfg(feature = "dev")]
    if test
        && interact.0.is_none()
        && let Some((e, _)) = gates.iter().find(|(e, _)| !tried.contains(e))
    {
        tried.push(e);
        interact.0 = Some(e);
    }
    #[cfg(not(feature = "dev"))]
    let test = false;
    // Frozen through a teleport: use the gate once it ends (a travel granted while another is pending would
    // be lost).
    if activity.active() {
        return;
    }
    let Some(e) = interact.0 else { return };
    let Ok((_, gt)) = gates.get(e) else {
        return;
    };
    let Some(mut rt) = rt else { return };
    // `actorRadius` 3, `usableRange` 4.
    let range = gd_game_core::combat::fixed_use_range(
        data.db.get(EXIT_GATE_RECORD),
        pcb.radius,
        path.points.is_empty(),
    );
    if !test && ptf.translation.distance(gt.translation()) > range {
        return;
    }
    interact.0 = None;
    path.points.clear();
    let story = &mut rt.story;
    let to = story
        .endless
        .dungeon
        .as_ref()
        .and_then(|d| d.floors.get(d.active))
        .and_then(|f| f.entrance.as_ref())
        .map(|e| Vec3::from(e.pos));
    if let Some(to) = to {
        info!("endless: exit gate -> ", to.x, ",", to.z);
        story
            .effects
            .push(gd_story::story::Effect::RemoveEndlessSoulBuffs);
        travel.write(gd_game_core::riftgates::GateTravel(to));
    }
}

/// A buff shrine (`EndlessBuffShrine`) placed by a shrine proxy's accessory pool.
pub struct EndlessShrine {
    pub record: Sym,
    /// `Actor::GetRadius`.
    pub radius: f32,
    pub used: bool,
    /// The proxy (level, entity index) that placed it.
    pub key: (usize, u32),
}
anvil_ecs::components!(EndlessShrine);

impl EndlessShrine {
    /// `EndlessBuffShrine::IsOfInterest`: state 1 (unused), or 4 without the `used` flag (PORT: not traced).
    pub fn is_of_interest(&self) -> bool {
        !self.used
    }
}

pub fn spawn_shrine(
    commands: &mut Commands,
    db: &gd_formats::vfs::Database,
    tf: Transform,
    record: &str,
    key: (usize, u32),
    used: bool,
) {
    let Some(rec) = db.get(record) else { return };
    debug!(
        "endless: shrine ",
        record, " at ", tf.translation.x, ",", tf.translation.z
    );
    let radius = gd_game_core::combat::get_radius(Some(rec), gd_game_core::combat::ACTOR_RADIUS);
    commands.spawn((
        tf,
        GlobalTransform::from(tf),
        EndlessShrine {
            record: Sym::new(rec.name),
            radius,
            used,
            key,
        },
        crate::player_orders::Interactable::fixed(radius),
        crate::monsters::LevelProp(key.0),
    ));
}

/// What the running dungeon remembers of its shrines: the pools used (`EndlessDungeon_Generator.shrinePools`)
/// and each shrine's used state. A shrine carries the stamp of the dungeon that placed it and is destroyed
/// once the stamp is stale (`EndlessBuffShrine::UpdateSelf`), so all of it resets with the next dungeon.
/// `EndlessBuffShrine::SaveState` keeps its state in the level state, so a used shrine stays used when its
/// level streams back in.
#[derive(Default)]
pub struct ShrineMemory {
    dungeon: Option<u32>,
    /// The accessory pools picked (`InitializeAccessoryPool` excludes them).
    pools: Vec<String>,
    chosen: anvil_platform::collections::HashSet<(usize, u32)>,
    used: anvil_platform::collections::HashSet<(usize, u32)>,
}
anvil_ecs::resources!(ShrineMemory);

/// A shrine proxy ran: the shrine appears at its spot (`proxyActivateSound` plays there).
#[derive(Clone)]
pub struct ShrineProxyRan {
    pub record: String,
    pub at: Vec3,
}
anvil_ecs::messages!(ShrineProxyRan);

/// A new dungeon (another stamp) ends the shrines of the old one and clears [`ShrineMemory`]; the proxies the
/// old dungeon activated become stale ([`drop_stale_proxies`]).
#[inline(never)]
pub fn shrine_memory(
    mut commands: Commands,
    rt: Option<NonSendMut<StoryRuntime>>,
    mut memory: ResMut<ShrineMemory>,
    shrines: Query<Entity, With<EndlessShrine>>,
) {
    let Some(mut rt) = rt else { return };
    let story = &mut rt.story;
    let e = &mut story.endless;
    let Some(id) = e.dungeon.as_ref().map(|d| d.id) else {
        return;
    };
    if memory.dungeon != Some(id) {
        if memory.dungeon.is_some() {
            for e in &shrines {
                commands.entity(e).try_despawn();
            }
            let old: Vec<(usize, u32)> = e.activated.drain(..).map(|(_, k)| k).collect();
            for k in old {
                if !e.stale.contains(&k) {
                    e.stale.push(k);
                }
            }
        }
        *memory = ShrineMemory {
            dungeon: Some(id),
            ..default()
        };
    }
}

/// `ProxyEndless::RestoreState`: a proxy whose level comes back with the stamp of an older dungeon is reset
/// to dormant, so a floor used again by a later dungeon runs its proxies afresh. While the level stays
/// loaded nothing changes. Here: a stale proxy's [`ProxyStates`] (and accessory chests) are dropped once its
/// level is unloaded. The engine also disables (state 2) a proxy restored with no generator or in a region
/// the generator does not list; that only happens to a dungeon level loaded outside a running dungeon, which the
/// port never does, so there is no such state here. A stale proxy whose level stayed loaded and that a new dungeon
/// activates keeps its spent state. The dungeon kill rules follow `activated`; the engine decides by the
/// monster's region (`IsRegionInDungeon`), so a leftover old-dungeon monster outside the new floors gets
/// the normal rules in both.
pub fn drop_stale_proxies(
    rt: Option<NonSendMut<StoryRuntime>>,
    levels: Res<gd_game_core::levels::Levels>,
    mut states: ResMut<ProxyStates>,
    mut chests: ResMut<gd_game_core::world::ChestStates>,
) {
    let Some(mut rt) = rt else { return };
    let story = &mut rt.story;
    let stale = &mut story.endless.stale;
    if stale.is_empty() {
        return;
    }
    stale.retain(|k| {
        if levels.loaded.contains_key(&k.0) {
            return true;
        }
        states.0.remove(k);
        chests.accessories.remove(k);
        false
    });
}

/// A shrine proxy's shrine exists only once the generator activated the proxy: the shrines of the activated
/// proxies of loaded levels are placed here, and again when their level streams back in.
/// `ProxyEndless::InitializeAccessoryPool`: at activation the proxy picks an accessory pool the dungeon has
/// not used yet; the shrine rolled at level load keeps only its spot. With every pool used there is no
/// candidate and the proxy places no shrine ([`gd_sim::proxy::pick_endless_accessory`]).
pub fn spawn_activated_shrines(
    mut commands: Commands,
    rt: Option<NonSend<StoryRuntime>>,
    mut chests: ResMut<gd_game_core::world::ChestStates>,
    mut memory: ResMut<ShrineMemory>,
    proxies: Query<&EndlessProxy>,
    shrines: Query<&EndlessShrine>,
    data: Res<gd_game_core::data::GameData>,
    mode: Res<gd_game_core::session::GameMode>,
    mut ran: MessageWriter<ShrineProxyRan>,
) {
    let Some(rt) = rt else { return };
    let story = &rt.story;
    for (_, key) in &story.endless.activated {
        let Some(proxy) = proxies.iter().find(|p| p.key == *key) else {
            continue;
        };
        if shrines.iter().any(|s| s.key == *key) {
            continue;
        }
        let Some(list) = chests.accessories.get_mut(key) else {
            continue;
        };
        let fresh = memory.chosen.insert(*key);
        let is_shrine = |rec: &str| {
            data.db
                .get(rec)
                .is_some_and(|r| r.class == "EndlessBuffShrine")
        };
        if fresh {
            // The generator's pick replaces the shrine rolled at the level load; no pick: no shrine for as
            // long as the dungeon lasts.
            let mut rng = gd_rules::Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
            let mut item = gd_sim::proxy::pick_endless_accessory(
                data.db,
                proxy.record.as_str(),
                mode.0.difficulty,
                &memory.pools,
                &mut rng,
            )
            .and_then(|(pool, item)| {
                memory.pools.push(pool);
                item
            });
            list.retain_mut(|(rec, pos, _)| {
                if !is_shrine(rec) {
                    return true;
                }
                let Some(new) = item.take() else {
                    debug!("endless: proxy places no shrine");
                    return false;
                };
                *rec = new;
                ran.write(ShrineProxyRan {
                    record: rec.clone(),
                    at: *pos,
                });
                true
            });
        }
        for (rec, pos, yaw) in list.iter() {
            if !is_shrine(rec) {
                continue;
            }
            let tf = Transform::from_translation(*pos).with_rotation(Quat::from_rotation_y(*yaw));
            spawn_shrine(
                &mut commands,
                data.db,
                tf,
                rec,
                *key,
                memory.used.contains(key),
            );
        }
    }
}

/// `SkillBuff_PassiveEndless` (`damageAbsorptionPercent` 100) absorbs all damage: a
/// [`gd_game_core::casting::ShieldKind::Shrine`] entry of the holder's [`gd_game_core::casting::Shields`]
/// while a received shrine buff with an absorb is on.
pub fn shrine_shield(
    data: Res<gd_game_core::data::GameData>,
    rt: Option<NonSend<StoryRuntime>>,
    mut holders: Query<(&ReceivedBuffs, &mut gd_game_core::casting::Shields)>,
) {
    use gd_game_core::casting::ShieldKind;
    // Without a running dungeon no shrine buff can be on anyone.
    let Some(rt) = rt else { return };
    if rt.story.endless.dungeon.is_none() {
        return;
    }
    for (buffs, mut shields) in &mut holders {
        let absorb = buffs.list.iter().find_map(|b| {
            let r = data
                .db
                .get_sym(b.buff)
                .filter(|r| r.class == "SkillBuff_PassiveEndless")?;
            let pct = r.f32("damageAbsorptionPercent").filter(|p| *p > 0.0)?;
            Some({
                let absorb = gd_sim::combat::Absorb {
                    pct,
                    flat: 0.0,
                    pool: false,
                    types: gd_game_core::casting::qualifying_types(r),
                };
                (b.buff, absorb)
            })
        });
        let has = shields.0.iter().any(|s| s.kind == ShieldKind::Shrine);
        match (absorb, has) {
            (Some((skill, absorb)), false) => shields.add(gd_game_core::casting::Shield {
                skill,
                absorb,
                left: None,
                kind: ShieldKind::Shrine,
            }),
            (None, true) => shields.0.retain(|s| s.kind != ShieldKind::Shrine),
            _ => {}
        }
    }
}

/// `EndlessBuffShrine::RequestToUse`: in reach, an unused shrine of the running dungeon is used at once by
/// the main player, who casts the record's `skillName` (a `Skill_BuffOther`) on itself;
/// `Skill_BuffOther::ActivateNow` buffs every friend within `skillTargetRadius`, the pets too. Here the cast
/// is a [`gd_game_core::story::PlayerSkillCast`]. PORT: only while a dungeon runs.
pub fn use_shrine(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut shrines: Query<(Entity, &GlobalTransform, &mut EndlessShrine)>,
    mut players: Query<
        (
            &Transform,
            &mut gd_game_actors::movement::MovePath,
            &mut gd_game_core::player_orders::InteractTarget,
            &gd_game_core::combat::Combatant,
        ),
        With<gd_game_core::player::Player>,
    >,
    rt: Option<NonSend<StoryRuntime>>,
    data: Res<gd_game_core::data::GameData>,
    mut memory: ResMut<ShrineMemory>,
    mut cast: MessageWriter<gd_game_core::story::PlayerSkillCast>,
) {
    let Some((ptf, mut path, mut interact, pcb)) = players.single_mut() else {
        return;
    };
    #[cfg(feature = "dev")]
    let test = hooks.gameplay.use_buff_shrine;
    #[cfg(feature = "dev")]
    if test && interact.0.is_none() {
        let nearest = shrines
            .iter()
            .filter(|(_, _, s)| !s.used)
            .min_by(|a, b| {
                let d = |g: &GlobalTransform| g.translation().distance(ptf.translation);
                d(a.1).total_cmp(&d(b.1))
            })
            .map(|(e, ..)| e);
        interact.0 = nearest;
    }
    #[cfg(not(feature = "dev"))]
    let test = false;
    let Some(e) = interact.0 else { return };
    let Ok((_, gt, mut shrine)) = shrines.get_mut(e) else {
        return;
    };
    let Some(rt) = rt else { return };
    let Some(rec) = data.db.get_sym(shrine.record) else {
        interact.0 = None;
        return;
    };
    let reach = gd_game_core::player_orders::usable_range(
        pcb.radius,
        shrine.radius,
        gd_game_core::combat::fixed_usable_range(Some(rec)),
        path.points.is_empty(),
    );
    if !test && ptf.translation.distance(gt.translation()) > reach {
        return;
    }
    interact.0 = None;
    path.points.clear();
    if shrine.used || rt.story.endless.dungeon.is_none() {
        return;
    }
    let Some(skill) = rec.str("skillName").filter(|s| !s.is_empty()) else {
        return;
    };
    shrine.used = true;
    memory.used.insert(shrine.key);
    info!("endless: shrine ", shrine.record, " used");
    cast.write(gd_game_core::story::PlayerSkillCast(skill.to_owned()));
}

/// `GD_ENDLESS_FLOOR=<floor record>`: floor 0 of every generated section is the named floor, through
/// [`gd_story::endless::EndlessMap::forced_floor`]; this system builds the map ahead of the first generation
/// and keeps the field set. While set, placed monsters log their level once armed.
#[cfg(feature = "dev")]
pub fn force_floor(
    hooks: Res<gd_game_core::hooks::Hooks>,
    rt: Option<NonSendMut<StoryRuntime>>,
    layout: Res<gd_game_core::save::MapLayout>,
    groups: Res<crate::unique::InstanceGroups>,
    armed: Query<(&gd_game_core::story::StoryActor, &Monster), Added<Monster>>,
) {
    let Some(force) = hooks.gameplay.endless_floor.as_deref() else {
        return;
    };
    for (actor, m) in &armed {
        // Story monsters carry the story's slot marker (`arm_story_characters`).
        if m.slot.0 == usize::MAX {
            info!(
                "endless: forced floor's story monster ",
                m.record, " (id ", actor.0, ") level ", m.level
            );
        }
    }
    let Some(mut rt) = rt else { return };
    let st = &mut rt.story;
    if st.endless.map.is_none() {
        st.endless.map = Some(Box::new(gd_story::endless::EndlessMap::from_world(
            &layout.0, &groups.0,
        )));
    }
    if let Some(map) = st.endless.map.as_mut()
        && map.forced_floor.as_deref() != Some(force)
    {
        map.forced_floor = Some(force.to_owned());
    }
}

/// What a ruleset overrides on its dungeon's monsters (`EndlessDungeon_Generator::LoadFromDatabase`).
pub struct DungeonOverrides {
    /// `factionOverride`; none when empty.
    faction: Option<gd_game_core::monsters::FactionPack>,
    /// `distressCallGroupOverride`; none when empty.
    call_group: Option<Sym>,
    /// `viewDistanceOverride`, `distressCallRangeOverride`.
    view: f32,
    distress_range: f32,
    /// `roamBehaviorOverride` is `Roam` (default `NeverRoam`).
    roam: bool,
}

/// `Monster::InitialUpdate` for a monster flagged `inEndlessDungeon` ([`gd_game_core::monsters::InEndlessDungeon`], set
/// wherever it spawned): unless it is of the player's faction its faction pack becomes the ruleset's
/// `factionOverride`, so the dungeon's monsters of every stock faction are friends and no longer fight each other;
/// one standing in the boss floor also takes `viewDistanceOverride` (the controller's `ViewDistance`),
/// `distressCallRangeOverride`, `distressCallGroupOverride` and `roamBehaviorOverride`; the controller also takes
/// `distressResponseGroupOverride` (`ControllerMonster::GetDistressResponseGroup` has no reader, so it changes
/// nothing). `ControllerMonster::ShouldCareAboutDistressCall` with `RespondToSameGroup` compares the two monsters'
/// `distressCallGroup` strings, empty unless this override sets it. The boss-floor monsters' boss tracker
/// is the progress rule of [`progress`]. The engine reads the dungeon at the monster's `InitialUpdate`; here
/// the system runs once the flagged monster exists.
pub fn dungeon_monsters(
    rt: Option<NonSend<StoryRuntime>>,
    layout: Option<Res<gd_game_core::save::MapLayout>>,
    data: Res<gd_game_core::data::GameData>,
    mut fresh: gd_game_core::session::NewSession,
    mut cached: Local<Option<(u32, DungeonOverrides)>>,
    mut monsters: Query<
        (&Transform, &mut gd_game_actors::combat::MonsterAi),
        Added<gd_game_core::monsters::InEndlessDungeon>,
    >,
) {
    if fresh.begun() {
        *cached = None;
    }
    if monsters.is_empty() {
        return;
    }
    let Some(rt) = rt else { return };
    let story = &rt.story;
    let Some(d) = story.endless.dungeon.as_ref() else {
        return;
    };
    if cached.as_ref().is_none_or(|(id, _)| *id != d.id) {
        let r = data.db.get(&d.ruleset);
        let f = |k: &str| r.as_ref().and_then(|r| r.f32(k)).unwrap_or(0.0);
        *cached = Some((
            d.id,
            DungeonOverrides {
                faction: r
                    .as_ref()
                    .and_then(|r| r.str("factionOverride"))
                    .and_then(|p| gd_game_core::monsters::FactionPack::of_pack(data.db, p)),
                call_group: r
                    .as_ref()
                    .and_then(|r| r.str("distressCallGroupOverride"))
                    .filter(|g| !g.is_empty())
                    .map(Sym::new),
                view: f("viewDistanceOverride"),
                distress_range: f("distressCallRangeOverride"),
                roam: r.as_ref().and_then(|r| r.str("roamBehaviorOverride")) == Some("Roam"),
            },
        ));
    }
    let o = &cached.as_ref().unwrap().1;
    for (tf, mut ai) in &mut monsters {
        // `GetOriginalFaction` 0 / the player's own faction: no override at all.
        if ai.faction.is_none_or(|p| p.mine() == 0) {
            continue;
        }
        if o.faction.is_some() {
            ai.faction = o.faction;
        }
        if layout.as_ref().is_some_and(|l| {
            gd_game_core::levels::region_at(&l.0, tf.translation)
                .is_some_and(|r| story.endless.is_boss_region(r))
        }) {
            ai.view = o.view;
            ai.override_distress_range(o.distress_range);
            ai.override_call_group(o.call_group);
            ai.patrol.settings.roam = o.roam;
        }
    }
}

/// The story's generator reads the world map ([`gd_game_core::save::MapLayout`]), pre-built here; while a
/// dungeon exists the player's map region is kept in `Player::region` (the first region whose box holds the
/// player on the ground plane).
pub fn sync_endless(
    mut commands: Commands,
    rt: Option<NonSendMut<StoryRuntime>>,
    layout: Res<gd_game_core::save::MapLayout>,
    groups: Res<crate::unique::InstanceGroups>,
    player: Query<&Transform, With<gd_game_core::player::Player>>,
    graves: Query<(Entity, &Transform), With<crate::death::Gravestone>>,
    // The dungeon stamp and regions seen last frame.
    mut last: Local<Option<(u32, Vec<usize>)>>,
    mut fresh: gd_game_core::session::NewSession,
) {
    use gd_game_core::levels::region_distance;
    if fresh.begun() {
        *last = None;
    }
    let Some(mut rt) = rt else { return };
    let map = &layout.0;
    let story = &mut rt.story;
    // Built here, not inside the first `GenerateEndlessDungeon` Lua call.
    if story.endless.map.is_none() {
        story.endless.map = Some(Box::new(gd_story::endless::EndlessMap::from_world(
            map, &groups.0,
        )));
    }
    if story.endless.dungeon.is_none() {
        story.player.region = None;
        return;
    }
    // `GameEngine::RemoveGravestoneInDungeon`: a new dungeon removes the gravestones in the old one.
    if let Some(d) = story.endless.dungeon.as_ref()
        && last.as_ref().is_none_or(|(id, _)| *id != d.id)
    {
        if let Some((_, regions)) = last.as_ref() {
            for (e, t) in &graves {
                let at = t.translation;
                if regions
                    .iter()
                    .any(|i| region_distance(&map.regions[*i], at) == 0.0)
                {
                    commands.entity(e).try_despawn();
                }
            }
        }
        let regions = d
            .floors
            .iter()
            .flat_map(|f| f.regions.iter().copied())
            .collect();
        *last = Some((d.id, regions));
    }
    let Some(t) = player.single() else { return };
    let p = t.translation;
    story.player.region = map
        .regions
        .iter()
        .position(|r| region_distance(r, p) == 0.0);
}

pub struct EndlessPlugin;

impl Plugin for EndlessPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<ShrineMemory>()
            .init_default::<DungeonRules>()
            .add_message::<ShrineProxyRan>()
            .add_systems(
                Update,
                (
                    // First: a new dungeon's stamp retires the old one's activated proxies before the
                    // activation and the progress read `Endless::activated`.
                    shrine_memory,
                    activate_proxies.run_if(resource_exists::<gd_game_core::rules::CombatRules>),
                    progress,
                    floor_upkeep,
                    buff_upkeep,
                    exit_gates,
                    shrine_upkeep,
                    use_exit_gate.before(crate::riftgates::use_gate),
                    use_shrine.before(crate::riftgates::use_gate),
                )
                    .chain()
                    .run_if(resource_exists::<ProxyStates>),
            );
        app.add_systems(Update, dungeon_monsters.after(activate_proxies));
        #[cfg(feature = "dev")]
        app.add_systems(Update, force_floor.before(crate::story::tick_story));
        app.add_systems(
            Update,
            sync_endless
                .after(gd_game_core::story::StoryStage::Sync)
                .before(gd_game_core::story::StoryStage::Tick)
                .run_if(resource_exists::<gd_game_core::save::MapLayout>),
        );
    }
}

/// The floor's texts, the finished floor's kills and the objective sync, in this order.
#[inline(never)]
fn floor_upkeep(
    mut s: ParamSet<(
        (
            Option<NonSendMut<StoryRuntime>>,
            MessageWriter<gd_game_core::story::CinematicText>,
        ),
        (
            Commands,
            Option<NonSendMut<StoryRuntime>>,
            Query<
                (
                    Entity,
                    &Monster,
                    &Transform,
                    &mut gd_game_core::character::Character,
                    &mut gd_game_core::combat::Combatant,
                ),
                Without<Dead>,
            >,
            ResMut<ProxyStates>,
            gd_game_actors::combat::KillWriter,
        ),
        (Option<NonSendMut<StoryRuntime>>,),
    )>,
) {
    let (a0, a1) = s.p0();
    show_texts(a0, a1);
    let (a0, a1, a2, a3, a4) = s.p1();
    kill_finished_floor(a0, a1, a2, a3, a4);
    let (a0,) = s.p2();
    sync_objectives(a0);
}

/// The dispelled buffs, then the expired soul buffs.
fn buff_upkeep(
    mut s: ParamSet<(
        (
            Commands,
            MessageReader<gd_game_core::story::StoryEffect>,
            Option<NonSendMut<StoryRuntime>>,
            Res<gd_game_core::data::GameData>,
            Query<Entity, With<gd_game_core::player::Player>>,
            Query<(
                Entity,
                &mut ReceivedBuffs,
                Option<&gd_game_actors::pets::Pet>,
            )>,
        ),
        (
            Commands,
            Option<NonSendMut<StoryRuntime>>,
            Res<gd_game_core::data::GameData>,
            Query<(Entity, Option<&ReceivedBuffs>), With<gd_game_core::player::Player>>,
        ),
    )>,
) {
    let (a0, a1, a2, a3, a4, a5) = s.p0();
    dispel_endless_buffs(a0, a1, a2, a3, a4, a5);
    let (a0, a1, a2, a3) = s.p1();
    soul_expiry(a0, a1, a2, a3);
}

/// Stale proxy cleanup, the activated shrines, the shrine shield and the dying penalty, in this order.
fn shrine_upkeep(
    mut s: ParamSet<(
        (
            Option<NonSendMut<StoryRuntime>>,
            Res<gd_game_core::levels::Levels>,
            ResMut<ProxyStates>,
            ResMut<gd_game_core::world::ChestStates>,
        ),
        (
            Commands,
            Option<NonSend<StoryRuntime>>,
            ResMut<gd_game_core::world::ChestStates>,
            ResMut<ShrineMemory>,
            Query<&EndlessProxy>,
            Query<&EndlessShrine>,
            Res<gd_game_core::data::GameData>,
            Res<gd_game_core::session::GameMode>,
            MessageWriter<ShrineProxyRan>,
        ),
        (
            Res<gd_game_core::data::GameData>,
            Option<NonSend<StoryRuntime>>,
            Query<(&ReceivedBuffs, &mut gd_game_core::casting::Shields)>,
        ),
        (
            Res<Profiles>,
            Query<(), (With<gd_game_core::player::Player>, Added<Dead>)>,
            Option<NonSendMut<StoryRuntime>>,
            Res<gd_game_core::data::GameData>,
            Res<gd_game_core::session::GameMode>,
            Query<
                (
                    &mut gd_game_core::combat::Combatant,
                    &gd_game_actors::combat::MonsterAi,
                ),
                (
                    Without<Dead>,
                    Without<gd_game_actors::combat::Allied>,
                    With<gd_game_core::monsters::InEndlessDungeon>,
                ),
            >,
        ),
    )>,
) {
    let (a0, a1, a2, a3) = s.p0();
    drop_stale_proxies(a0, a1, a2, a3);
    let (a0, a1, a2, a3, a4, a5, a6, a7, a8) = s.p1();
    spawn_activated_shrines(a0, a1, a2, a3, a4, a5, a6, a7, a8);
    let (a0, a1, a2) = s.p2();
    shrine_shield(a0, a1, a2);
    let (p, a0, a1, a2, a3, a4) = s.p3();
    dying_penalty(p, a0, a1, a2, a3, a4);
}
