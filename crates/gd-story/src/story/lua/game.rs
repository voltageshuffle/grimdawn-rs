//! Registration of the global tables (`Script`, `MpScript`, `Shared`, `Time`, `UI`, `Game`, `QuestState`) and the
//! class tables with their static functions.
use super::*;

/// Binds the capture-free closure `f` as the function `name` of table `t`.
fn def<A: FromLuaMulti, R: IntoLuaMulti, F: Fn(&Lua, A) -> vm::Result<R> + 'static>(
    lua: &Lua,
    t: &Table,
    name: &str,
    f: F,
) -> vm::Result<()> {
    t.set(lua, name, lua.create_function(f)?)
}

impl ScriptHost {
    pub(super) fn register(&self) -> vm::Result<()> {
        let lua = &self.lua;
        let g = lua.globals();
        lua.load(PRELUDE).set_name("prelude").exec()?;
        for name in ["dofile", "loadfile", "require"] {
            g.set(lua, name, Value::Nil)?;
        }
        g.set(lua, "Server", self.ctx.story().game.server)?;
        // `print` goes to the story's diagnostic log, which exists only in `dev` builds.
        def(lua, &g, "print", |lua, args: Variadic<Value>| {
            #[cfg(feature = "dev")]
            {
                let line = args
                    .iter()
                    .map(|v| v.to_string(lua).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\t");
                cx(lua).story().log(format_args!("lua: {line}"));
            }
            #[cfg(not(feature = "dev"))]
            let _ = (lua, args);
            Ok(())
        })?;
        // PORT: `math.random` draws from the session stream (`Story::rng`) instead of the VM's unseeded CRT
        // `rand()`, with Lua 5.1's argument rules; `math.randomseed` does nothing.
        {
            let math: Table = g.get(lua, "math")?;
            def(
                lua,
                &math,
                "random",
                |lua, (m, n): (Option<f64>, Option<f64>)| {
                    let r = cx(lua).story().rng.next() as f64 / 2_147_483_647.0;
                    let (lo, hi) = match (m, n) {
                        (None, _) => return Ok(r),
                        (Some(m), None) => (1, m as i64),
                        (Some(m), Some(n)) => (m as i64, n as i64),
                    };
                    if lo > hi {
                        return Err(vm::Error::runtime(
                            "bad argument to 'random' (interval is empty)",
                        ));
                    }
                    Ok((r * (hi - lo + 1) as f64).floor() + lo as f64)
                },
            )?;
            def(lua, &math, "randomseed", |_, _: MultiValue| Ok(()))?;
        }

        // Script (Engine.dll `LuaScript::BindClass`).
        let script = lua.create_table()?;
        // Script.Load(path) (`LuaScript::Load` → `LuaManager::Load`).
        def(lua, &script, "Load", |lua, path: String| {
            Ok(load_script(lua, cx(lua), &path))
        })?;
        // Script.RegisterForUpdate(uint id, function name, int period ms)
        // (`LuaManager::RegisterForUpdates`): an unknown function logs and is not registered; entries are
        // appended (no de-duplication) with their countdown at 0. PORT: past `MAX_UPDATE_REGS` entries the
        // call logs and registers nothing.
        def(
            lua,
            &script,
            "RegisterForUpdate",
            |lua, (id, f, period): (u32, String, Option<f64>)| {
                let Some(func) = resolve_function(lua, &f) else {
                    cx(lua).story().log(format_args!(
                        "Error registering object {id} for updates, function '{f}' does not exist!"
                    ));
                    return Ok(());
                };
                let c = cx(lua);
                if with(&c.updates, |u| u.len()) >= MAX_UPDATE_REGS {
                    c.story().log(format_args!("Error registering object {id} for updates, function '{f}': too many registrations"));
                    return Ok(());
                }
                let period = period.unwrap_or(0.0) as i32;
                let name = with(&c.update_names, |n| {
                    n.iter().position(|x| **x == *f).unwrap_or_else(|| {
                        n.push(f.into());
                        n.len() - 1
                    })
                }) as u32;
                let func = func.keep(lua)?;
                with(&c.updates, |u| {
                    u.push(UpdateReg {
                        id,
                        name,
                        func,
                        period,
                        timer: 0,
                    })
                });
                Ok(())
            },
        )?;
        // Script.UnregisterForUpdate(uint id, function name) (`LuaManager::UnregisterForUpdates`): removes
        // the first match, moving the last entry into its place.
        def(
            lua,
            &script,
            "UnregisterForUpdate",
            |lua, (id, f): (u32, String)| {
                let c = cx(lua);
                let Some(name) = with(&c.update_names, |n| n.iter().position(|x| **x == *f)) else {
                    return Ok(());
                };
                with(&c.updates, |u| {
                    if let Some(i) = u.iter().position(|r| r.id == id && r.name as usize == name) {
                        let gone = u.swap_remove(i);
                        with(&c.retired, |r| r.push(gone.func));
                    }
                });
                Ok(())
            },
        )?;
        // Script.Event(name) (`GameEngine::ScriptEvent`): only unlocks Steam achievements; passed on as an
        // effect.
        def(lua, &script, "Event", |lua, args: MultiValue| {
            let name = arg_str(lua, &args, 0);
            cx(lua)
                .story()
                .effects
                .push(Effect::ScriptEvent(name.into_owned()));
            Ok(())
        })?;
        g.set(lua, "Script", script)?;

        // MpScript.QuestEvent / QuestGlobalEvent / LuaGlobalEvent(string) (`GameEngine::QuestCommandEvent` /
        // `QuestCommandGlobalEvent` / `LuaCommandGlobalEvent`): all three call `GameEngine.questEventDispatch`
        // with the event; single player is its own server.
        let mp = lua.create_table()?;
        for name in ["QuestEvent", "QuestGlobalEvent", "LuaGlobalEvent"] {
            def(lua, &mp, name, |lua, ev: Value| {
                let f: Value = lua.globals().get(lua, "QuestEventDispatch")?;
                if let Value::Function(f) = f {
                    f.call::<()>(lua, ev)?;
                }
                Ok(())
            })?;
        }
        g.set(lua, "MpScript", mp)?;

        // Shared.Localize(tag) (`LuaShared::Localize` →
        // `LocalizationManager::LocalizeWithoutParams`; the no-argument
        // overload `LuaShared::LocalizeEmpty` returns "").
        let shared = lua.create_table()?;
        def(lua, &shared, "Localize", |lua, tag: Option<String>| {
            Ok(tag
                .map(|tag| cx(lua).env.localize(&tag).unwrap_or(tag))
                .unwrap_or_default())
        })?;
        g.set(lua, "Shared", shared)?;

        // Time.Now() (`timeGetTime`, ms). PORT: the session time in ms; differences match except while paused.
        let time = lua.create_table()?;
        def(lua, &time, "Now", |lua, ()| {
            Ok(cx(lua).story().game.time_ms as f64)
        })?;
        g.set(lua, "Time", time)?;

        // UI.Notify(tag) (`LuaUi::Notify` →
        // `GameEngine::QuestCommandUiNotify`: localise the tag and show it as
        // cinematic text).
        let ui = lua.create_table()?;
        def(lua, &ui, "Notify", |lua, tag: String| {
            cx(lua).story().effects.push(Effect::Notify(tag));
            Ok(())
        })?;
        g.set(lua, "UI", ui)?;

        // Debug.AddStatisticText(text) (`Engine::AddStatisticText`). PORT: no statistics display, a no-op.
        let debug = lua.create_table()?;
        def(lua, &debug, "AddStatisticText", |_, _: MultiValue| Ok(()))?;
        g.set(lua, "Debug", debug)?;

        // QuestState (`LuaPlayer::BindClass`: Invalid..Complete = 0..4).
        let qs = lua.create_table()?;
        for (i, n) in [
            "Invalid",
            "Unavailable",
            "Available",
            "InProgress",
            "Complete",
        ]
        .iter()
        .enumerate()
        {
            qs.set(lua, *n, i)?;
        }
        g.set(lua, "QuestState", qs)?;

        self.register_game()?;
        self.register_classes()?;
        Ok(())
    }

    fn register_game(&self) -> vm::Result<()> {
        let lua = &self.lua;
        let game = lua.create_table()?;
        // Game.Difficulty (`LuaGame::BindClass`: Normal 0, Epic 1, Legendary 2).
        let diff = lua.create_table()?;
        for (i, n) in ["Normal", "Epic", "Legendary"].iter().enumerate() {
            diff.set(lua, *n, i)?;
        }
        game.set(lua, "Difficulty", diff)?;
        // GetLocalPlayer() (`LuaGame::GetLocalPlayer`: the main player's
        // object, nil without one).
        def(lua, &game, "GetLocalPlayer", |lua, _: MultiValue| {
            let id = cx(lua).story().player.id;
            obj_value(lua, id)
        })?;
        // GetPlayer(uint index) (`LuaGame::GetPlayer`: the index-th
        // player in game, nil past the end — only index 0 in single player).
        def(lua, &game, "GetPlayer", |lua, args: MultiValue| {
            if arg_num(&args, 0) as i64 != 0 {
                return Ok(Value::Nil);
            }
            let id = cx(lua).story().player.id;
            obj_value(lua, id)
        })?;
        // GetNumPlayers / GetMinPlayerLevel / GetMaxPlayerLevel /
        // GetAveragePlayerLevel / GetGameDifficulty (`LuaGame::GetNumPlayers`,
        // `GetMinPlayerLevel`, `GetMaxPlayerLevel`, `GetAveragePlayerLevel`, `GetGameDifficulty`: fields
        // of `GameEngine::GetPlayerInfo` — count, min/max level, the rounded
        // mean level, and `GameInfo::GetDifficulty`; one player here).
        game.set(lua, "GetNumPlayers", lua.create_function(|_, ()| Ok(1))?)?;
        def(lua, &game, "GetNumPlayers", |_, ()| Ok(1))?;
        for name in [
            "GetMinPlayerLevel",
            "GetMaxPlayerLevel",
            "GetAveragePlayerLevel",
        ] {
            def(lua, &game, name, |lua, ()| Ok(cx(lua).story().player.level))?;
        }
        def(lua, &game, "GetGameDifficulty", |lua, ()| {
            Ok(cx(lua).story().game.difficulty)
        })?;
        // GetGameChallenge() (`LuaGame::GetGameChallenge` → `GameInfo::GetChallenge`).
        def(lua, &game, "GetGameChallenge", |lua, ()| {
            Ok(cx(lua).story().game.challenge)
        })?;
        // GetAscendantTokenModifier(token) (`LuaGame::GetAscendantTokenModifier` →
        // `GameEngine::GetAscendantAltarModifier`: the installed altar
        // formula's level for its `luaToken`, 0 if none).
        def(lua, &game, "GetAscendantTokenModifier", |lua, t: String| {
            Ok(cx(lua)
                .story()
                .game
                .ascendant_tokens
                .iter()
                .find(|(k, _)| *k == t)
                .map_or(0, |(_, l)| *l))
        })?;
        // GetGameTime() (`GameEngine.scriptClock`). PORT: the session milliseconds.
        def(lua, &game, "GetGameTime", |lua, ()| {
            Ok(cx(lua).story().game.time_ms as f64)
        })?;
        // IsHardcore() (`LuaGame::IsHardcore` → `GameInfo::GetHardcore`).
        def(lua, &game, "IsHardcore", |lua, ()| {
            Ok(cx(lua).story().player.hardcore)
        })?;
        // PlayersDead() (`LuaGame::PlayersDead`: true unless some player
        // in game is alive): the one player's death, mirrored by the host.
        def(lua, &game, "PlayersDead", |lua, ()| {
            Ok(cx(lua).story().player.dead)
        })?;
        // TeleportPlayer(uint playerId, WorldVec3) (`LuaGame::TeleportPlayer`:
        // the local player → `InitiatePlayerTeleport`, others → a network
        // teleport; nothing on a client).
        def(lua, &game, "TeleportPlayer", |lua, args: MultiValue| {
            let me = cx(lua).story().player.id;
            if arg_id(lua, &args, 0) == Some(me)
                && let Some(co) = args.get(1).and_then(|v| get_coords(lua, v))
            {
                cx(lua)
                    .story()
                    .effects
                    .push(Effect::TeleportPlayer { coords: co });
            }
            Ok(())
        })?;
        // UnlockNextDifficulty() (`LuaGame::UnlockNextDifficulty` →
        // `GameEngine::GameWon(local player)`).
        def(lua, &game, "UnlockNextDifficulty", |lua, _: MultiValue| {
            cx(lua).story().effects.push(Effect::UnlockNextDifficulty);
            Ok(())
        })?;
        // UnlockTutorial(uint page) (`LuaGame::UnlockTutorial` →
        // `GameEngine::UnlockTutorialPage(page, true)`).
        def(lua, &game, "UnlockTutorial", |lua, n: f64| {
            cx(lua)
                .story()
                .effects
                .push(Effect::UnlockTutorial(n as u32));
            Ok(())
        })?;
        // Crucible bindings (`LuaGame`, Game.dll `GameEngine` / `PlayStats`): Get* return 0 outside a
        // survival session; Set* / Increment* / Reset* need survival.
        macro_rules! surv {
            ($name:expr, |$sv:ident, $args:ident| $body:expr) => {{
                def(lua, &game, $name, |lua, $args: MultiValue| {
                    let $sv = cx(lua).story();
                    if !$sv.game.survival_mode {
                        return Ok(0.0);
                    }
                    Ok($body)
                })?;
            }};
        }
        fn num(a: &MultiValue, i: usize) -> f64 {
            match a.get(i) {
                Some(Value::Number(n)) => *n,
                _ => 0.0,
            }
        }
        surv!("GetSurvivalWaveTier", |st, _a| st.game.survival.wave_tier
            as f64);
        surv!("SetSurvivalWaveTier", |st, a| {
            st.game.survival.wave_tier = num(&a, 0) as u32;
            0.0
        });
        surv!("IncrementSurvivalWaveTier", |st, _a| {
            st.game.survival.wave_tier += 1;
            0.0
        });
        surv!("SetSurvivalDifficulty", |st, a| {
            st.game.survival.difficulty_ramp = num(&a, 0) as u32;
            0.0
        });
        surv!("IncrementSurvivalDifficulty", |st, _a| {
            st.game.survival.difficulty_ramp += 1;
            0.0
        });
        surv!(
            "GetSurvivalMultiplier",
            |st, _a| st.game.survival.multiplier as f64
        );
        surv!("SetSurvivalTimer", |st, a| {
            let crucible = st.game.survival_mode;
            st.game.survival.set_timer(num(&a, 0) as i32, crucible);
            0.0
        });
        surv!("ResetSurvivalTimer", |st, _a| {
            let crucible = st.game.survival_mode;
            st.game.survival.reset_timer(crucible);
            0.0
        });
        surv!("SurvivalTimerAdd", |st, a| {
            st.game.survival.timer_add(num(&a, 0) as i32);
            0.0
        });
        surv!("GetSurvivalRestarts", |st, _a| st.game.survival.restarts
            as f64);
        surv!("IncrementSurvivalRestarts", |st, _a| {
            st.game.survival.restarts += 1;
            0.0
        });
        surv!("ResetSurvivalRestarts", |st, _a| {
            st.game.survival.restarts = 0;
            0.0
        });
        surv!("StartSurvivalEvent", |st, _a| {
            st.game.survival.event_in_progress = true;
            0.0
        });
        surv!("EndSurvivalEvent", |st, _a| {
            st.game.survival.event_in_progress = false;
            0.0
        });
        surv!("ResetSurvivalEvent", |st, _a| {
            st.effects.push(Effect::SurvivalAutosave);
            st.game.survival.reset_event();
            0.0
        });
        surv!("UnlockNextSurvivalDifficulty", |st, _a| {
            let d = st.game.difficulty;
            // The top difficulty stores silently; below it the engine shows `tagDifficultyUnlocked`.
            if st.game.survival.complete_difficulty(d) && d < 2 {
                let next = st.game.survival.greatest_difficulty;
                st.effects.push(Effect::CompleteSurvivalDifficulty(next));
            }
            0.0
        });
        surv!("SaveSurvivalScore", |st, _a| {
            st.game.survival.lock_score();
            let score = st.game.survival.score;
            st.effects.push(Effect::SaveSurvivalScore(score));
            0.0
        });
        // Enable does nothing in hardcore.
        surv!("EnableRespawn", |st, _a| {
            if !st.player.hardcore {
                st.game.survival.respawn = true;
                st.game.survival.respawn_requested = true;
            }
            0.0
        });
        surv!("DisableRespawn", |st, _a| {
            st.game.survival.respawn = false;
            0.0
        });
        surv!("KillAllMonsters", |st, _a| {
            st.game.survival.kill_on_respawn = false;
            st.effects.push(Effect::KillAllMonsters);
            0.0
        });
        surv!("KillAllMonstersOnNextRespawn", |st, _a| {
            st.game.survival.kill_on_respawn = true;
            0.0
        });
        surv!("ResetMutators", |st, _a| {
            st.game.survival.mutators.clear();
            0.0
        });
        surv!("NotifyNewMutators", |st, a| {
            let plural = matches!(a.front(), Some(Value::Boolean(true)));
            st.effects.push(Effect::NotifyNewMutators(plural));
            0.0
        });
        // AddMutator(record): deduplicated by path.
        def(lua, &game, "AddMutator", |lua, p: String| {
            let st = cx(lua).story();
            let p = p.replace('\\', "/").to_ascii_lowercase();
            // The Crucible's and, while a dungeon runs, the Shattered Realm's (the engine tags them with a mode:
            // 0 / 1; PORT: both apply to every monster of the session).
            if (st.game.survival_mode || st.endless.dungeon.is_some())
                && !st.game.survival.mutators.contains(&p)
            {
                st.game.survival.mutators.push(p);
            }
            Ok(())
        })?;
        // AddObjective(tag [, int]) / RemoveObjective(tag) / ClearObjectives().
        def(
            lua,
            &game,
            "AddObjective",
            |lua, (tag, n): (String, Option<i32>)| {
                let st = cx(lua).story();
                if st.game.survival_mode {
                    let o = &mut st.game.survival.objectives;
                    match o.iter_mut().find(|(t, _)| *t == tag) {
                        Some(e) => e.1 = n.unwrap_or(0),
                        None => o.push((tag, n.unwrap_or(0))),
                    }
                }
                Ok(())
            },
        )?;
        def(lua, &game, "RemoveObjective", |lua, tag: String| {
            cx(lua)
                .story()
                .game
                .survival
                .objectives
                .retain(|(t, _)| *t != tag);
            Ok(())
        })?;
        def(lua, &game, "ClearObjectives", |lua, _: MultiValue| {
            cx(lua).story().game.survival.objectives.clear();
            Ok(())
        })?;
        // PlayFullscreenGlow / AllowNpcTalk(bool) / PlayNetSound(record).
        def(lua, &game, "PlayFullscreenGlow", |lua, _: MultiValue| {
            cx(lua).story().effects.push(Effect::FullscreenGlow);
            Ok(())
        })?;
        def(lua, &game, "AllowNpcTalk", |lua, b: bool| {
            cx(lua).story().game.survival.npc_talk = b;
            Ok(())
        })?;
        def(lua, &game, "PlayNetSound", |lua, r: String| {
            cx(lua).story().effects.push(Effect::PlaySound {
                record: r,
                at: None,
            });
            Ok(())
        })?;
        // Shattered Realm bindings (`LuaGame` exe thunks and the Game.dll
        // `GameEngine` functions).
        // GenerateEndlessDungeon(ruleset, entranceDoorId [, startTier]) -> WorldCoords of floor 0's
        // entrance (`GameEngine::GenerateEndlessDungeon`): dungeonsGenerated becomes `startTier` if given,
        // else +1. The Ultimate Veteran takes the fourth timer / adjustment slot. PORT: the entrance door
        // id is not used.
        def(
            lua,
            &game,
            "GenerateEndlessDungeon",
            |lua, args: MultiValue| {
                let ruleset = match args.front() {
                    Some(Value::String(s)) => s.to_string_lossy(lua),
                    _ => String::new(),
                };
                let start = match args.get(2) {
                    Some(Value::Number(n)) => Some(*n as u32),
                    _ => None,
                };
                let door = arg_id(lua, &args, 1);
                // No story reference may span a Lua call (`coords_value`).
                let at = 'entrance: {
                    let st = cx(lua).story();
                    let Some(db) = cx(lua).env.database() else {
                        break 'entrance [0.0; 3];
                    };
                    let difficulty = match (st.game.difficulty, st.game.challenge) {
                        (2, 3) => 3,
                        (d, _) => d as usize,
                    };
                    let Some(rs) = crate::endless::Ruleset::load(db, &ruleset, difficulty) else {
                        st.log(format_args!("GenerateEndlessDungeon: no ruleset {ruleset}"));
                        break 'entrance [0.0; 3];
                    };
                    // The host builds the map each frame it is missing (`Endless::map`), ahead of any script.
                    let Some(map) = st.endless.map.take() else {
                        break 'entrance [0.0; 3];
                    };
                    let mut rng = st.rng;
                    let e = &mut st.endless;
                    e.entrance_door = door;
                    e.generated = start.unwrap_or(e.generated + 1);
                    e.next_id += 1;
                    // `EndlessDungeon_Generator::Clear`: bossDead, the timer latch and the kill chain's
                    // counter reset; the timer-ran / bonus flags are kept.
                    e.boss_dead = false;
                    e.timer_started = false;
                    e.chain.count = 0;
                    let mut recent = core::mem::take(&mut e.recent);
                    let d = crate::endless::generate(
                        &rs,
                        db,
                        &map,
                        &mut recent,
                        &mut rng,
                        e.generated,
                        e.next_id,
                    );
                    e.recent = recent;
                    let at = d
                        .floors
                        .first()
                        .and_then(|f| f.entrance.as_ref())
                        .map_or([0.0; 3], |en| en.pos);
                    e.dungeon = Some(d);
                    e.map = Some(map);
                    st.rng = rng;
                    at
                };
                coords_value(lua, &Coords::at(at))
            },
        )?;
        def(lua, &game, "GetEndlessDungeonsGenerated", |lua, ()| {
            Ok(cx(lua).story().endless.generated)
        })?;
        // ResetEndlessDungeon() (`LuaGame::ResetEndlessDungeon`): the count back to 0, the mutators cleared.
        def(lua, &game, "ResetEndlessDungeon", |lua, ()| {
            let st = cx(lua).story();
            st.endless.generated = 0;
            st.game.survival.mutators.clear();
            Ok(())
        })?;
        def(lua, &game, "IsEndlessDungeonBossDead", |lua, ()| {
            Ok(cx(lua).story().endless.boss_dead)
        })?;
        def(lua, &game, "IsEndlessDungeonBonusComplete", |lua, ()| {
            Ok(cx(lua).story().endless.bonus_complete)
        })?;
        // InActiveEndlessDungeonFloor(): the player's region is in the active floor.
        def(lua, &game, "InActiveEndlessDungeonFloor", |lua, ()| {
            let st = cx(lua).story();
            Ok(st
                .player
                .region
                .is_some_and(|r| st.endless.in_dungeon(r, true)))
        })?;
        def(
            lua,
            &game,
            "RemoveEndlessShrineBuffs",
            |lua, _: MultiValue| {
                cx(lua)
                    .story()
                    .effects
                    .push(Effect::RemoveEndlessShrineBuffs);
                Ok(())
            },
        )?;
        def(
            lua,
            &game,
            "RemoveEndlessSoulBuffs",
            |lua, _: MultiValue| {
                cx(lua).story().effects.push(Effect::RemoveEndlessSoulBuffs);
                Ok(())
            },
        )?;
        // Game.ScreenShake(WorldVec3, float secs, float amplitude) (`LuaGame::ScreenShake`): a type-7
        // camera-shake event, seconds converted to ms.
        def(lua, &game, "ScreenShake", |lua, args: MultiValue| {
            let at = args
                .front()
                .and_then(|v| get_coords(lua, v))
                .unwrap_or(Coords::at([0.0; 3]));
            let ms = (arg_num(&args, 1) * 1000.0).max(0.0) as u32;
            let amplitude = arg_num(&args, 2) as f32;
            cx(lua)
                .story()
                .effects
                .push(Effect::ScreenShake { at, ms, amplitude });
            Ok(())
        })?;
        lua.globals().set(lua, "Game", game)
    }

    fn register_classes(&self) -> vm::Result<()> {
        let lua = &self.lua;
        let g = lua.globals();
        // Methods reachable through a class table (`Character.IsAlive(obj)`).
        let names = lua.create_table()?;
        for n in super::api::CLASS_METHODS.iter().copied().flatten() {
            names.set(lua, *n, true)?;
        }
        let forward: Function = lua
            .load(
                r#"local names = ...
                return { __index = function(_, k)
                    if names[k] then return function(o, ...) return o[k](o, ...) end end
                end }"#,
            )
            .set_name("class_index")
            .into_function()?;
        let class_mt: Table = forward.call(lua, names)?;
        macro_rules! classes {
            ($($cls:ident),*) => {
                $(register_class::<{ Cls::$cls as u8 }>(lua, &g, &class_mt)?;)*
            };
        }
        classes!(
            Object,
            Entity,
            Actor,
            Character,
            Player,
            Door,
            Lever,
            Chest,
            Destructible,
            Riftgate,
            Shrine,
            Npc,
            Proxy,
            Item,
            AreaTrigger
        );
        Ok(())
    }
}

/// The table of class `Cls::ALL[C]` with its static functions.
fn register_class<const C: u8>(lua: &Lua, g: &Table, class_mt: &Table) -> vm::Result<()> {
    let cls = Cls::ALL[C as usize];
    let t = lua.create_table()?;
    // <Class>.Get(uint id) (e.g. `LuaObject::Get`, `LuaEntity::Get`,
    // `LuaCharacter::Get`, `LuaPlayer::Get`, `LuaProxy::Get`): the object if it exists and is
    // of the class.
    def(lua, &t, "Get", |lua, id: Value| {
        let Some(id) = value_id(lua, &id) else {
            return Ok(Value::Nil);
        };
        let ok = has_class(cx(lua).story(), Cls::ALL[C as usize], id);
        if ok {
            obj_value(lua, id)
        } else {
            Ok(Value::Nil)
        }
    })?;
    // <Class>.IsType(uint id) (`LuaEntity::IsType`, `LuaCharacter::IsType`,
    // `LuaPlayer::IsType`, ...): the same class check.
    def(lua, &t, "IsType", |lua, id: Value| {
        let id = value_id(lua, &id);
        Ok(id.is_some_and(|id| has_class(cx(lua).story(), Cls::ALL[C as usize], id)))
    })?;
    // Create: none of the overloads places the object; `SetCoords` does.
    // * Entity.Create(record) (`LuaEntity::Create`), Item.Create, AreaTrigger.Create; the others inherit
    //   Entity.Create.
    // * Character.Create(record [, uint level, WorldVec3|nil origin]) (`LuaCharacter::CreateAtLevel`):
    //   level 0 keeps the record's limits; with an origin the host clamps the level to that region's
    //   limits. Both overloads (and `CreateNearPlayer`) enable the spawn animation.
    // * Proxy.Create(record [, WorldVec3|nil [, bool]]) (`LuaProxy::CreateAt` / `CreateAtIgnoreBoss`):
    //   the vector is `Proxy::SetLimitsLocation`, the bool `Proxy::SetIgnoreBossRestriction`.
    def(lua, &t, "Create", |lua, args: MultiValue| {
        let rec = arg_str(lua, &args, 0);
        if rec.is_empty() {
            return Ok(Value::Nil);
        }
        let id = cx(lua).create(&rec, None);
        if Cls::ALL[C as usize] == Cls::Character {
            let level = arg_num(&args, 1).max(0.0) as u32;
            let s = cx(lua).story();
            s.entities.spawn_animation.insert(id);
            if level > 0 {
                s.entities.levels.insert(id, level);
            }
            if let Some(origin) = args.get(2).and_then(|v| get_coords(lua, v)) {
                s.entities.origins.insert(id, origin.origin);
            }
        } else if Cls::ALL[C as usize] == Cls::Proxy {
            let s = cx(lua).story();
            if let Some(at) = args.get(1).and_then(|v| get_coords(lua, v)) {
                s.entities.proxy_limits.insert(id, at.origin);
            }
            if matches!(args.get(2), Some(Value::Boolean(true))) {
                s.entities.proxy_ignore_boss.insert(id);
            }
        }
        obj_value(lua, id)
    })?;
    if cls == Cls::Player {
        // Player.Teleport(WorldVec3): a static function (`LuaPlayer::Teleport`) →
        // `GameEngine::InitiatePlayerTeleport` of the main player. PORT: floats, not integers.
        def(lua, &t, "Teleport", |lua, v: Value| {
            if let Some(co) = get_coords(lua, &v) {
                cx(lua)
                    .story()
                    .effects
                    .push(Effect::TeleportPlayer { coords: co });
            }
            Ok(())
        })?;
    }
    if cls == Cls::Character {
        // Character.CreateNearPlayer(record, uint playerId, bool aggro) (`LuaCharacter::CreateNearPlayer`:
        // nil unless the id is a player; `FindSuperBossSpawnPoint`, the bool makes the player most hated).
        // PORT: placed 2 m off the player; aggro left to the host AI.
        def(lua, &t, "CreateNearPlayer", |lua, args: MultiValue| {
            let rec = arg_str(lua, &args, 0);
            let (me, p) = {
                let s = cx(lua).story();
                (s.player.id, s.player.position)
            };
            if rec.is_empty() || arg_id(lua, &args, 1).is_some_and(|id| id != me) {
                return Ok(Value::Nil);
            }
            let id = cx(lua).create(&rec, Some(Coords::at([p[0] + 2.0, p[1], p[2] + 2.0])));
            cx(lua).story().entities.spawn_animation.insert(id);
            obj_value(lua, id)
        })?;
        // Character.SoundType (`LuaCharacter::BindClass`: VoxSound 0 ..
        // VoiceSound3 11).
        let st = lua.create_table()?;
        for (i, n) in [
            "VoxSound",
            "SpecialAttackSound1",
            "SpecialAttackSound2",
            "SpecialAttackSound3",
            "SpecialAttackSound4",
            "GenericSound1",
            "GenericSound2",
            "GenericSound3",
            "GenericSound4",
            "VoiceSound1",
            "VoiceSound2",
            "VoiceSound3",
        ]
        .iter()
        .enumerate()
        {
            st.set(lua, *n, i)?;
        }
        t.set(lua, "SoundType", st)?;
    }
    if cls == Cls::Object {
        // Object.Cache/Release(record) (`ObjectManager::CacheObjectEx` / `Release`): no-op.
        def(lua, &t, "Cache", |_, _: MultiValue| Ok(()))?;
        def(lua, &t, "Release", |_, _: MultiValue| Ok(()))?;
    }
    t.set_metatable(lua, Some(*class_mt))?;
    g.set(lua, Cls::NAMES[C as usize], t)?;
    Ok(())
}
