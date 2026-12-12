//! The object methods (`Object`, `Entity`, `Character`, `Player`, `Door`, `Proxy`, ...): Lua userdata
//! wrapping an object id.
use super::*;

impl UserData for Obj {
    fn add_methods(m: &mut Methods<Self>) {
        m.add_meta_method(MetaMethod::Eq, |lua, a, b: Value| {
            Ok(matches!(&b, Value::UserData(u) if u.borrow::<Obj>(lua).is_ok_and(|o| o.id == a.id)))
        });
        m.add_meta_method(MetaMethod::ToString, |_, a, ()| {
            Ok(format!("Object({})", a.id))
        });
        // Object (`LuaObject::GetId` / `LuaObject::GetName`): the id; the
        // object's resource (record) name, `Object::GetObjectName`.
        m.add_method("GetId", |_, o, ()| Ok(o.id));
        m.add_method("GetName", |lua, o, ()| {
            let s = cx(lua).story();
            let record = if o.id == s.player.id {
                s.player.record
            } else {
                s.entities.get(o.id).map(|e| e.record)
            };
            Ok(record.map_or_else(String::new, |r| r.as_str().to_owned()))
        });
        // Player.GetPlayerName (`LuaPlayer::GetPlayerName`): always `Game::emptyWideString`.
        m.add_method("GetPlayerName", |_, _, _: MultiValue| Ok(String::new()));
        // `obj:IsType()`: the object already passed its fetching class's check; the static
        // `Class.IsType(id)` is on the class tables.
        m.add_method("IsType", |_, _, _: MultiValue| Ok(true));
        // Entity.IsReloaded (`LuaEntity::IsReloaded` → `Entity::IsRestored`): set by
        // `Level::RestoreState` for entities re-created from a streamed-out level's saved state.
        m.add_method("IsReloaded", |lua, o, ()| {
            Ok(cx(lua).story().host_facts.restored_objects.contains(&o.id))
        });
        // Entity.NetworkEnable (`LuaEntity::NetworkEnable` →
        // `Entity::SetShouldServerSpawn(true)`): multiplayer replication only.
        m.add_method("NetworkEnable", |_, _, _: MultiValue| Ok(()));
        // Entity.GetCoords (`LuaEntity::GetCoords` → `Entity::GetCoords`, a
        // WorldCoords; identity coords if gone).
        m.add_method("GetCoords", |lua: &Lua, o: &Obj, _: MultiValue| {
            let s = cx(lua).story();
            let c = if o.id == s.player.id {
                Coords::at(s.player.position)
            } else {
                s.entities
                    .get(o.id)
                    .map(|e| e.coords())
                    .unwrap_or(Coords::at([0.0; 3]))
            };
            coords_value(lua, &c)
        });
        // Actor.GetAttachedCoords(name) (`LuaActor::GetAttachedCoords` →
        // `Actor::GetAttachPointCoords`): the world coords of a mesh attach point. PORT: the host
        // publishes the points (`Entities::attach_coords`, name matched ignoring case); without
        // them, the entity coords.
        m.add_method("GetAttachedCoords", |lua: &Lua, o: &Obj, name: String| {
            let c = {
                let s = cx(lua).story();
                let point = s
                    .entities
                    .attach_coords
                    .get(&o.id)
                    .and_then(|ps| ps.iter().find(|(n, _)| n.eq_ignore_ascii_case(&name)))
                    .map(|(_, c)| *c);
                point.unwrap_or_else(|| {
                    Coords::at(if o.id == s.player.id {
                        s.player.position
                    } else {
                        s.entities.get(o.id).map_or([0.0; 3], |e| e.origin)
                    })
                })
            };
            coords_value(lua, &c)
        });
        // Entity.SetCoords(WorldCoords) (`LuaEntity::SetCoords`): moves an
        // entity in the world, or adds it (`World::AddEntity`) if it is not
        // in the world yet. PORT: the host shows an object from its `in_world` state and coords
        // when it first appears; an object it already spawned is not moved.
        m.add_method("SetCoords", |lua, o, v: Value| {
            let Some(c) = get_coords(lua, &v) else {
                return Ok(());
            };
            // A placed proxy runs at once (`Proxy::RunProxy`) unless its record's `delayedRun`
            // holds it until `Run()` (`Proxy::Load` sets state 1; `RunProxy` only runs in state 0).
            let delayed = cx(lua).story().entities.get(o.id).is_some_and(|e| {
                e.class == ObjClass::Proxy
                    && !e.in_world
                    && cx(lua).env.script_record(e.record).delayed
            });
            let s = cx(lua).story();
            let Some(e) = s.entities.get(o.id) else {
                return Ok(());
            };
            let (was_in_world, class, record) = (e.in_world, e.class, e.record);
            s.entities.set_coords(o.id, c);
            if was_in_world {
                return Ok(());
            }
            s.entities.set_in_world(o.id, true);
            // `World::AddEntity` runs the record's `onAddToWorld` hook: queued, since the script is
            // still running.
            cx(lua)
                .env
                .queue_hooks(s, record, o.id, &["onAddToWorld", "onInitialUpdate"]);
            if class == ObjClass::Proxy {
                if delayed {
                    s.host_facts.proxies_delayed.insert(o.id);
                    return Ok(());
                }
                s.host_facts.proxies_active.insert(o.id);
            }
            s.effects.push(Effect::Spawn {
                id: o.id,
                record: record.as_str().to_owned(),
                class,
                coords: c,
            });
            Ok(())
        });
        // Object.Destroy() (`LuaObject::Destroy`: `World::RemoveEntity` +
        // `ObjectManager::DestroyObjectEx`; the record's `onRemoveFromWorld` (if it was in the
        // world) then `onDestroy` run, queued) and the Destructible overload
        // Destroy(Vec3 direction, float force, bool) (`LuaDestructible::Destroy`
        // → `QuestCommandDestroyDestructible` → `Destructible::BreakApart`): the object breaks
        // but stays valid and in the world (the bool arms a ~1000 ms despawn, host-side);
        // `onBroken` is only fired by `Destructible::TakeAttack`.
        m.add_method("Destroy", |lua, o, args: MultiValue| {
            let s = cx(lua).story();
            if args.is_empty() {
                let in_world = s.entities.get(o.id).is_some_and(|e| e.in_world);
                if let Some(e) = s.entities.remove(o.id) {
                    // Its trigger and proxy state go with it.
                    s.triggers.retain(|t| t.id != o.id);
                    s.host_facts.proxies_active.remove(&o.id);
                    s.host_facts.proxies_delayed.remove(&o.id);
                    let hooks: &[&str] = if in_world {
                        &["onRemoveFromWorld", "onDestroy"]
                    } else {
                        &["onDestroy"]
                    };
                    cx(lua).env.queue_hooks(s, e.record, o.id, hooks);
                }
            } else if s.entities.get(o.id).is_some_and(|e| e.alive) {
                s.entities.set_alive(o.id, false);
                s.entities.cold_mut(o.id).unwrap().broken = true;
                let dir = args
                    .front()
                    .and_then(|v| get_coords(lua, v))
                    .unwrap_or(Coords::at([0.0; 3]));
                let force = arg_num(&args, 1) as f32;
                let timed = matches!(args.get(2), Some(Value::Boolean(true)));
                s.effects.push(Effect::BreakDestructible {
                    id: o.id,
                    dir,
                    force,
                    timed,
                });
            }
            Ok(())
        });
        // Door/Lever.Open/Close (`LuaDoor::Open` / `LuaDoor::Close` →
        // `GameEngine::QuestCommandOpenDoor(id, bool)`).
        fn set_door<const OPEN: bool>(lua: &Lua, o: &Obj, _: MultiValue) -> vm::Result<()> {
            let s = cx(lua).story();
            if let Some(e) = s.entities.cold_mut(o.id) {
                e.open = OPEN;
            }
            s.effects.push(Effect::SetDoor {
                id: o.id,
                open: OPEN,
            });
            Ok(())
        }
        m.add_method("Open", set_door::<true>);
        m.add_method("Close", set_door::<false>);
        // SetLocked(bool) (Door/Lever `LuaDoor::SetLocked` →
        // `QuestCommandLockDoor`; Chest `LuaChest::SetLocked` → `QuestCommandLockChest`;
        // Riftgate `LuaRiftgate::SetLocked` → `StaticTeleporter::SetLocked`; Shrine
        // `LuaShrine::SetLocked` → `StaticShrine::SetLocked`).
        m.add_method("SetLocked", |lua, o, locked: bool| {
            let s = cx(lua).story();
            if let Some(e) = s.entities.cold_mut(o.id) {
                e.locked = locked;
            }
            s.effects.push(Effect::SetLocked { id: o.id, locked });
            Ok(())
        });
        // IsLocked (Door `LuaDoor::IsLocked` `FixedDoor::IsLocked` /
        // FixedItemDoor vfunc, Lever `LuaLever::IsLocked`, Shrine `LuaShrine::IsLocked`) and
        // Lever.IsOpen (`LuaLever::IsOpen`: open/close state 2 or 3). The port
        // reads the state its own SetLocked/Open calls recorded.
        m.add_method("IsLocked", |lua, o, ()| {
            Ok(cx(lua).story().entities.get(o.id).is_some_and(|e| e.locked))
        });
        m.add_method("IsOpen", |lua, o, ()| {
            Ok(cx(lua).story().entities.get(o.id).is_some_and(|e| e.open))
        });
        // SetAutoClose(bool) (`LuaDoor::SetAutoClose` → `FixedDoor::SetAutoClose`,
        // `LuaLever::SetAutoClose` → `FixedLever::SetAutoClose`):
        // the flag plus a close countdown while the door is open; the host
        // ticks it (`Effect::SetAutoClose`).
        m.add_method("SetAutoClose", |lua, o, on: bool| {
            cx(lua)
                .story()
                .effects
                .push(Effect::SetAutoClose { id: o.id, on });
            Ok(())
        });
        // Npc.SetAvailableForConversation(bool) (`LuaNpc::SetAvailableForConversation` →
        // `Npc::SetIsAvailabeForConversations`).
        m.add_method("SetAvailableForConversation", |lua, o, v: bool| {
            if let Some(e) = cx(lua).story().entities.cold_mut(o.id) {
                e.available_for_conversation = v;
            }
            Ok(())
        });
        // Character.IsAlive (`LuaCharacter::IsAlive` → `Character::IsAlive`).
        m.add_method("IsAlive", |lua, o, ()| {
            let s = cx(lua).story();
            Ok(o.id == s.player.id || s.entities.get(o.id).is_some_and(|e| e.alive))
        });
        // Character.Kill() (`LuaCharacter::Kill`: the controller's kill).
        m.add_method("Kill", |lua, o, _: MultiValue| {
            let s = cx(lua).story();
            s.entities.set_alive(o.id, false);
            s.effects.push(Effect::Kill { id: o.id });
            Ok(())
        });
        // Character.GetLevel (`LuaCharacter::GetLevel` → `GetCharLevel`): the
        // player's level, else the charLevel the host mirrors into
        // `Entities::levels` (a script-given level, or the monster's placed
        // level from `ExperienceLevelControl`'s record equation); 1 when
        // unknown.
        m.add_method("GetLevel", |lua, o, ()| {
            let s = cx(lua).story();
            Ok(if o.id == s.player.id {
                s.player.level
            } else {
                s.entities.levels.get(&o.id).copied().unwrap_or(1)
            })
        });
        // AdjustMoney/AdjustTribute(int) (`LuaPlayer::AdjustMoney` /
        // `LuaPlayer::AdjustTribute`: Add* for > 0, Subtract*(-n) for < 0).
        m.add_method("AdjustMoney", |lua, _, n: f64| {
            let n = n as i32 as i64;
            let s = cx(lua).story();
            s.player.money = (s.player.money as i64 + n).clamp(0, u32::MAX as i64) as u32;
            if n != 0 {
                s.effects.push(Effect::GiveMoney(n));
            }
            Ok(())
        });
        m.add_method("AdjustTribute", |lua, _, n: f64| {
            let n = n as i32 as i64;
            let s = cx(lua).story();
            s.adjust_tribute(n);
            if n != 0 {
                s.effects.push(Effect::GiveTribute(n));
            }
            Ok(())
        });
        // Player.InEndlessDungeon / InEndlessActiveFloor / InEndlessBossFloor (`LuaPlayer::InEndlessDungeon` ..
        // `LuaPlayer::InEndlessBossFloor`):
        // the player's region against the generator (`IsRegionInDungeon`, `IsBossRegion`).
        m.add_method("InEndlessDungeon", |lua, _, _: MultiValue| {
            let s = cx(lua).story();
            Ok(s.player
                .region
                .is_some_and(|r| s.endless.in_dungeon(r, false)))
        });
        m.add_method("InEndlessActiveFloor", |lua, _, _: MultiValue| {
            let s = cx(lua).story();
            Ok(s.player
                .region
                .is_some_and(|r| s.endless.in_dungeon(r, true)))
        });
        m.add_method("InEndlessBossFloor", |lua, _, _: MultiValue| {
            let s = cx(lua).story();
            Ok(s.player.region.is_some_and(|r| s.endless.is_boss_region(r)))
        });
        // Player.GetSurvivalScore() (`LuaPlayer::GetSurvivalScore`: the run's current score,
        // `PlayStats.survivalScore`; 0 outside survival).
        m.add_method("GetSurvivalScore", |lua, _, _: MultiValue| {
            let s = cx(lua).story();
            Ok(if s.game.survival_mode {
                s.game.survival.score as f64
            } else {
                0.0
            })
        });
        // HasTribute(uint) (`LuaPlayer::HasTribute`: current tribute >= n).
        m.add_method("HasTribute", |lua, _, n: f64| {
            Ok(cx(lua).story().player.tribute as f64 >= n)
        });
        // GiveExperience(uint) (`LuaPlayer::GiveExperience`: nothing for 0, else
        // `CharacterExperienceOutbound`).
        m.add_method("GiveExperience", |lua, _, n: f64| {
            let n = n as u32;
            if n == 0 {
                return Ok(());
            }
            let s = cx(lua).story();
            s.player.experience = s.player.experience.saturating_add(n);
            s.effects.push(Effect::GiveExperience(n));
            Ok(())
        });
        // GiveLevels(uint) (`LuaPlayer::GiveLevels`: `IncrementCharLevel` n
        // times).
        m.add_method("GiveLevels", |lua, _, n: f64| {
            let n = n as u32;
            if n == 0 {
                return Ok(());
            }
            let s = cx(lua).story();
            s.player.level = s.player.level.saturating_add(n);
            s.effects.push(Effect::GiveLevels(n));
            Ok(())
        });
        // GiveSkillPoints(uint) (`LuaPlayer::GiveSkillPoints` → `AddSkillPoints`).
        m.add_method("GiveSkillPoints", |lua, _, n: f64| {
            cx(lua)
                .story()
                .effects
                .push(Effect::GiveSkillPoints(n as u32));
            Ok(())
        });
        // GiveFaction/SetFaction(string, number) (`LuaPlayer::GiveFaction` /
        // `LuaPlayer::SetFaction`): unknown names do nothing; the faction is unlocked
        // first if it is not, then `FactionPack::AdjustValue` / `SetValue`.
        fn adjust_faction<const SET: bool>(
            lua: &Lua,
            _: &Obj,
            (f, n): (String, f64),
        ) -> vm::Result<()> {
            let n = n as f32;
            let s = cx(lua).story();
            let slot = gd_formats::sym::Sym::get(&f).and_then(crate::story::state::faction_slot);
            let value = if SET {
                n
            } else {
                slot.map_or(0.0, |i| s.player.factions.0[i]) + n
            };
            // (bad data: an infinite or NaN standing would poison the
            // faction; the call does nothing)
            if !value.is_finite() {
                return Ok(());
            }
            if let Some(i) = slot {
                s.player.factions.0[i] = value;
            }
            s.effects.push(Effect::UnlockFaction(f.clone()));
            s.effects.push(Effect::Faction {
                faction: f,
                delta: n,
                set: SET,
            });
            Ok(())
        }
        m.add_method("GiveFaction", adjust_faction::<false>);
        m.add_method("SetFaction", adjust_faction::<true>);
        // UnlockFaction(string) (`LuaPlayer::UnlockFaction` →
        // `FactionPack::UnlockFaction`).
        m.add_method("UnlockFaction", |lua, _, f: String| {
            cx(lua).story().effects.push(Effect::UnlockFaction(f));
            Ok(())
        });
        // Player.GetFaction(string) (`LuaPlayer::GetFaction`: 0 for an unknown
        // name, else `(int)FactionPack::GetValue`, truncated toward zero).
        m.add_method("GetFaction", |lua, _, f: String| {
            Ok(cx(lua).story().player.faction(&f) as i32 as i64)
        });
        // GiveItem(record, count, bool) (`LuaPlayer::GiveItem`: `count`
        // copies via `Item::CreateItem` + give-to-character; the bool gives a
        // relic with a rolled completion bonus, `RollCompletionBonus` —
        // `Effect::GiveItem.complete_relic`, rolled host-side).
        m.add_method("GiveItem", |lua, _, args: MultiValue| {
            let (rec, n) = (
                arg_str(lua, &args, 0),
                args.get(1).map_or(1.0, |_| arg_num(&args, 1)) as i32,
            );
            if n <= 0 {
                return Ok(());
            }
            let complete_relic = matches!(args.get(2), Some(Value::Boolean(true)));
            let s = cx(lua).story();
            s.player.add_items(&rec, n as i64);
            s.effects.push(Effect::GiveItem {
                record: rec.into_owned(),
                count: n,
                complete_relic,
            });
            Ok(())
        });
        // TakeItem(record, count, bool) (`LuaPlayer::TakeItem` →
        // `QuestCommandTakeItem` → `Player::TakeItemFromStashes`; the bool is
        // `Effect::TakeItem.extra`) and Player.DestroyItem(record)
        // (`LuaPlayer::DestroyItem`: the same virtual with count 1, bool false).
        fn take(lua: &Lua, rec: &str, n: i32, extra: bool) -> vm::Result<()> {
            // Bad data: a count below 1 takes nothing.
            if n <= 0 {
                return Ok(());
            }
            let s = cx(lua).story();
            s.player.add_items(rec, -i64::from(n));
            s.effects.push(Effect::TakeItem {
                record: rec.to_owned(),
                count: n,
                extra,
            });
            Ok(())
        }
        m.add_method("TakeItem", |lua, _, args: MultiValue| {
            let n = args.get(1).map_or(1.0, |_| arg_num(&args, 1)) as i32;
            let extra = matches!(args.get(2), Some(Value::Boolean(true)));
            take(lua, &arg_str(lua, &args, 0), n, extra)
        });
        m.add_method("DestroyItem", |lua, _, args: MultiValue| {
            take(lua, &arg_str(lua, &args, 0), 1, false)
        });
        // HasItem(record, count, bool) (`LuaPlayer::HasItem` →
        // `Player::GetItemCountInStashes`(record, …, bool, 0, 1, 0) >= count; the bool is the
        // complete-only filter).
        m.add_method("HasItem", |lua, _, args: MultiValue| {
            let (rec, n) = (
                arg_str(lua, &args, 0),
                args.get(1).map_or(1.0, |_| arg_num(&args, 1)),
            );
            let complete = matches!(args.get(2), Some(Value::Boolean(true)));
            Ok(cx(lua).story().player.item_count_in_stashes(&rec, complete) as f64 >= n)
        });
        // Player.IsSpaceAvailable(record) (`LuaPlayer::IsSpaceAvailable`: false when the item
        // can't be created, else `PlayerInventoryCtrl::IsSpaceAvailable`: per sack, a not-full
        // stack of the item or a free rect of its bitmap size, against `Player::bags`).
        m.add_method("IsSpaceAvailable", |lua, _, args: MultiValue| {
            let rec = arg_str(lua, &args, 0);
            let Some(size) = cx(lua).env.item_footprint(&rec) else {
                return Ok(false);
            };
            Ok(cx(lua).story().player.bags.iter().any(|b| {
                b.items
                    .iter()
                    .any(|p| p.item.stack_room && p.item.record.eq_ignore_ascii_case(&rec))
                    || b.find_position(size).is_some()
            }))
        });
        // Player.HasToken(string) (`LuaPlayer::HasToken` →
        // `Player::HasToken`); AnyoneHasToken / ServerHasToken (both
        // `LuaPlayer::AnyoneHasToken` → `Quest2Repository::AnyoneHasToken`, the same set as
        // the one player's in single player).
        fn has_token(lua: &Lua, _: &Obj, t: String) -> vm::Result<bool> {
            Ok(cx(lua).story().player.tokens.contains(&t))
        }
        for name in ["HasToken", "AnyoneHasToken", "ServerHasToken"] {
            m.add_method(name, has_token);
        }
        // GiveToken/RemoveToken(string) (`LuaPlayer::GiveToken` /
        // `LuaPlayer::RemoveToken`: `Player::BestowToken` / `RemoveToken` on the local
        // player, whatever `self` is).
        m.add_method("GiveToken", |lua, _, t: String| {
            cx(lua).story().give_token(&t);
            Ok(())
        });
        m.add_method("RemoveToken", |lua, _, t: String| {
            cx(lua).story().remove_token(&t);
            Ok(())
        });
        // GetQuestState(uint quest) (`LuaPlayer::GetQuestState`) and
        // GetQuestTaskState(uint quest, uint task) (`LuaPlayer::GetQuestTaskState`);
        // the state rules are in `QuestLog::lua_quest_state` / `lua_task_state`.
        m.add_method("GetQuestState", |lua, _, q: f64| {
            Ok(cx(lua).story().quests.lua_quest_state(q as u32))
        });
        m.add_method("GetQuestTaskState", |lua, _, (q, t): (f64, f64)| {
            Ok(cx(lua).story().quests.lua_task_state(q as u32, t as u32))
        });
        // GrantQuest/CompleteQuest(uint quest, uint task) (
        // `LuaPlayer::GrantQuest` → `Quest2Repository::BeginQuestTask(file, task, 0)`,
        // `LuaPlayer::CompleteQuest` → `CompleteQuestTask(file, task)`; unknown quest: no-op).
        m.add_method("GrantQuest", |lua, _, (q, t): (f64, f64)| {
            let s = cx(lua).story();
            if let Some(qi) = s.quests.defs.by_id(q as u32) {
                s.begin_task(qi, t as u32, false);
            }
            Ok(())
        });
        m.add_method("CompleteQuest", |lua, _, (q, t): (f64, f64)| {
            let s = cx(lua).story();
            if let Some(qi) = s.quests.defs.by_id(q as u32) {
                s.complete_task(qi, t as u32);
            }
            Ok(())
        });
        // Player.HasMastery(int) (`LuaPlayer::HasMastery`: the id is in
        // `Character::GetSkillMasteries`).
        m.add_method("HasMastery", |lua, _, n: f64| {
            Ok(cx(lua).story().player.masteries.contains(&(n as u32)))
        });
        // Player.HasBuff(skill record) (`LuaPlayer::HasBuff`:
        // `IsSkillBuffActive || IsSkillToggled`).
        m.add_method("HasBuff", |lua, _, b: String| {
            let s = cx(lua).story();
            Ok(gd_formats::sym::Sym::get(&b).is_some_and(|b| {
                s.player.buffs.contains(&b) || s.player.toggled_skills.contains(&b)
            }))
        });
        // Character.TeleportHome() (`LuaCharacter::TeleportHome`: the Character's
        // virtual SetCoords(`Character::GetSpawnPoint`), then the monster
        // controller's `AngerManager::Clear` and `ControllerAI::GoToIdleState`).
        m.add_method("TeleportHome", |lua, o, _: MultiValue| {
            let s = cx(lua).story();
            if s.entities.get(o.id).is_some_and(|e| e.class.is_character()) {
                s.effects.push(Effect::TeleportHome { id: o.id });
            }
            Ok(())
        });
        // Character.MoveAction(uint target, WorldCoords, bool) (`LuaCharacter::MoveAction` →
        // `ControllerAI::QuestCommandMove` → `ControllerMonsterState::DefaultQuestCommandMoveResponse`:
        // the destination is the target entity's coords if it exists, else the given coords; a
        // pathable destination enters the "QuestMove" state). The bool is `AllowQuestInterruptions`
        // (`ControllerMonsterStateQuestMove` answers enemy/attack/low-health events only when set).
        m.add_method("MoveAction", |lua, o, args: MultiValue| {
            let target = arg_id(lua, &args, 0).unwrap_or(0);
            let coords = args
                .get(1)
                .and_then(|v| get_coords(lua, v))
                .unwrap_or(Coords::at([0.0; 3]));
            let interruptible = matches!(args.get(2), Some(Value::Boolean(true)));
            let s = cx(lua).story();
            if s.entities.get(o.id).is_some_and(|e| e.class.is_character()) {
                s.effects.push(Effect::MoveAction {
                    id: o.id,
                    target,
                    coords,
                    interruptible,
                });
            }
            Ok(())
        });
        // Character.UseSkillAction(string skill, uint target, bool) (`LuaCharacter::UseSkillAction`
        // → `Character::QuestCommandUseSkill`: `SkillManager::FindSkillId(name)` among the
        // character's own skills, then the "QuestUseSkill" state; `OnBegin` uses the target
        // Character's coords, any other target id makes the monster use the skill on itself). The
        // bool is stored in the same controller flag, which "QuestUseSkill" never reads.
        m.add_method("UseSkillAction", |lua, o, args: MultiValue| {
            let skill = arg_str(lua, &args, 0);
            let target = arg_id(lua, &args, 1).unwrap_or(0);
            let s = cx(lua).story();
            if !skill.is_empty() && s.entities.get(o.id).is_some_and(|e| e.class.is_character()) {
                s.effects.push(Effect::UseSkill {
                    id: o.id,
                    skill: skill.into_owned(),
                    target,
                });
            }
            Ok(())
        });
        // Shrine.IsRestored() (`LuaShrine::IsRestored` → `StaticShrine::IsCleansed`, state 6;
        // false when the id is not a StaticShrine).
        m.add_method("IsRestored", |lua, o, _: MultiValue| {
            let s = cx(lua).story();
            let is_shrine = s
                .entities
                .get(o.id)
                .is_some_and(|e| e.class == ObjClass::Shrine);
            Ok(is_shrine
                && s.host_facts
                    .object_uids
                    .get(&o.id)
                    .is_some_and(|u| s.host_facts.restored_shrines.contains(u)))
        });
        // AreaTrigger.DestroyItems() (`LuaAreaTrigger::DestroyItems`: for every id of
        // `AreaTrigger::GetItems` that is an Entity: `World::RemoveEntity`
        // + `ObjectManager::DestroyObjectEx`, replicated to clients).
        m.add_method("DestroyItems", |lua, o, _: MultiValue| {
            let s = cx(lua).story();
            if s.entities
                .get(o.id)
                .is_some_and(|e| e.class == ObjClass::AreaTrigger)
            {
                s.effects.push(Effect::DestroyItems { trigger: o.id });
            }
            Ok(())
        });
        // Proxy.LinkPatrolPointGroup(name) (`LuaProxy::LinkPatrolPointGroup`): the name must be
        // an instance group of type "Patrol Points" (else an error is logged); the host re-points
        // the proxy's spawned monsters (`ControllerMonster::ReplacePatrolPoints`).
        m.add_method("LinkPatrolPointGroup", |lua, o, args: MultiValue| {
            let s = cx(lua).story();
            if s.entities
                .get(o.id)
                .is_some_and(|e| e.class == ObjClass::Proxy)
            {
                let group = arg_str(lua, &args, 0);
                s.effects.push(Effect::LinkPatrolPointGroup {
                    proxy: o.id,
                    group: group.into_owned(),
                });
            }
            Ok(())
        });
        // Proxy.AllKilled() (`LuaProxy::AllKilled`: true when the proxy does not exist; else false
        // if any id of `Proxy::GetSpawnedIds` is a living Monster). `HostFacts::proxies_active` is
        // that list. PORT: a run proxy counts as alive until the host reports its monsters dead; a
        // proxy held back by `delayedRun` answers true.
        m.add_method("AllKilled", |lua, o, _: MultiValue| {
            let s = cx(lua).story();
            Ok(!s.host_facts.proxies_active.contains(&o.id))
        });
        // Proxy.Run() (`LuaProxy::Run` → `Proxy::DelayedRun`: only a
        // proxy in state 1 (`delayedRun`) is released, state 0, then
        // `Proxy::RunProxy` spawns its pool).
        m.add_method("Run", |lua, o, _: MultiValue| {
            let s = cx(lua).story();
            if s.host_facts.proxies_delayed.remove(&o.id)
                && let Some(e) = s.entities.get(o.id)
            {
                let (record, class, coords) = (e.record.as_str().to_owned(), e.class, e.coords());
                s.host_facts.proxies_active.insert(o.id);
                s.effects.push(Effect::Spawn {
                    id: o.id,
                    record,
                    class,
                    coords,
                });
            }
            Ok(())
        });
        // Proxy.IsAmbush() (`LuaProxy::IsAmbush`: the proxy's class is
        // `ProxyAmbush` or derives from it).
        m.add_method("IsAmbush", |lua, o, _: MultiValue| {
            let rec = cx(lua).story().entities.get(o.id).map(|e| e.record);
            Ok(rec
                .and_then(|r| cx(lua).env.record_str(r, "Class"))
                .is_some_and(|c| c.eq_ignore_ascii_case("ProxyAmbush")))
        });
        // Character.PlaySound(uint SoundType) (`LuaCharacter::PlaySound`):
        // 0 `Character::PlayVoxSound`, 1..4 `PlaySpecialAttackSound1..4` —
        // `PlayOverridableSound3d` with chance 0: the sound plays whenever the
        // character has it; 5..11 `Character::PlayAnimationSound` for
        // `genericSound1..4` / `voiceSound1..3`: the own record's
        // `<name>Chance` gates it (0 never), the roll
        // `rand() × 0.0030488 + 0.1` (0.1 .. 100). An id above 11 or a
        // non-character does nothing.
        // PORT: the story layer knows no shapeshift form, so the override
        // sound table is not consulted (the own record's entry plays); the
        // chance roll draws from the session story stream (`Story::rng`),
        // not the engine's CRT `rand`.
        m.add_method("PlaySound", |lua, o, args: MultiValue| {
            // (sound field, its `<name>Chance` field; the first five have none)
            const SLOTS: [(&str, &str); 12] = [
                ("voxSound", ""),
                ("specialAttackSound1", ""),
                ("specialAttackSound2", ""),
                ("specialAttackSound3", ""),
                ("specialAttackSound4", ""),
                ("genericSound1", "genericSound1Chance"),
                ("genericSound2", "genericSound2Chance"),
                ("genericSound3", "genericSound3Chance"),
                ("genericSound4", "genericSound4Chance"),
                ("voiceSound1", "voiceSound1Chance"),
                ("voiceSound2", "voiceSound2Chance"),
                ("voiceSound3", "voiceSound3Chance"),
            ];
            let ty = arg_num(&args, 0) as u32;
            let Some(&(slot, chance_slot)) = SLOTS.get(ty as usize) else {
                return Ok(());
            };
            let s = cx(lua).story();
            let record = if o.id == s.player.id {
                s.player.record
            } else {
                match s.entities.get(o.id) {
                    Some(e) if e.class.is_character() => Some(e.record),
                    _ => return Ok(()),
                }
            };
            let Some(rec) = record.and_then(|r| cx(lua).env.database()?.get_sym(r)) else {
                return Ok(());
            };
            let Some(pak) = rec.str(slot).filter(|p| !p.is_empty()) else {
                return Ok(());
            };
            if ty >= 5 {
                let chance = rec.f32(chance_slot).unwrap_or(0.0);
                if s.rng.unit() * 99.9 + 0.1 > chance {
                    return Ok(());
                }
            }
            let record = pak.to_owned();
            s.effects.push(Effect::PlaySound {
                record,
                at: Some(o.id),
            });
            Ok(())
        });
        // Character.PlayAnimation(uint anim, bool hold, bool allow)
        // (`LuaCharacter::PlayAnimation` → `GameEngine::QuestCommandPlayAnimation`
        // → `Character::QuestCommandPlayAnimation` → the controller's
        // "QuestPlayAnimation" state): the `AnimationSet_Type` slot plays once at speed 1; `hold`
        // keeps the pose past the clip's "End" (no return to Idle), `allow` is
        // `ControllerAI.allowQuestInterruptions` (`ControllerAI::QuestCommandPlayAnimation`; the state's
        // enemy / attack handlers answer only when set). A non-character does nothing.
        m.add_method("PlayAnimation", |lua, o, args: MultiValue| {
            let anim = arg_num(&args, 0) as u32;
            let hold = matches!(args.get(1), Some(Value::Boolean(true)));
            let allow = matches!(args.get(2), Some(Value::Boolean(true)));
            let s = cx(lua).story();
            if s.entities.get(o.id).is_some_and(|e| e.class.is_character()) {
                s.effects.push(Effect::PlayAnimation {
                    id: Some(o.id),
                    anim,
                    hold,
                    quest: Some(allow),
                });
            }
            Ok(())
        });
        // Character.Move(WorldVec3) (`LuaCharacter::Move` →
        // `Character::RequestMove`, Game.dll): the controller's
        // plain "Move" state — a walk with no quest interruptions
        // (`Effect::Move`; the quest `MoveAction` is a different command).
        m.add_method("Move", |lua, o, args: MultiValue| {
            let Some(coords) = args.front().and_then(|v| get_coords(lua, v)) else {
                return Ok(());
            };
            let s = cx(lua).story();
            if s.entities.get(o.id).is_some_and(|e| e.class.is_character()) {
                s.effects.push(Effect::Move { id: o.id, coords });
            }
            Ok(())
        });
        // Character.Attack(uint target) (`LuaCharacter::Attack` →
        // `Character::RequestAttack`, Game.dll): the controller's
        // "Pursue" state — the host engages only a faction-hostile target
        // (`Effect::Attack`).
        m.add_method("Attack", |lua, o, args: MultiValue| {
            let target = arg_id(lua, &args, 0).unwrap_or(0);
            let s = cx(lua).story();
            if s.entities.get(o.id).is_some_and(|e| e.class.is_character()) {
                s.effects.push(Effect::Attack { id: o.id, target });
            }
            Ok(())
        });
        // Character.Turn(Vec3) (`LuaCharacter::Turn`): the engine glue passes ms=0 to
        // `Character::RotateTowards`, a no-op.
        m.add_method("Turn", |_, _, _: MultiValue| Ok(()));
        // Character.Say(tag) (`LuaCharacter::Say`): a UI speech bubble over the object
        // (`Effect::Say`).
        m.add_method("Say", |lua, o, args: MultiValue| {
            let tag = arg_str(lua, &args, 0).into_owned();
            cx(lua).story().effects.push(Effect::Say { id: o.id, tag });
            Ok(())
        });
        // Character.ToggleSkills(bool) (`LuaCharacter::ToggleSkills` →
        // `GameEngine::QuestCommandEnableMonsterSkills` (Game.dll) →
        // `Monster::EnableSkills`, gated in `ControllerMonster::ChooseBestSkill`): off = only
        // basic attacks.
        m.add_method("ToggleSkills", |lua, o, on: bool| {
            let s = cx(lua).story();
            if s.entities.get(o.id).is_some_and(|e| e.class.is_character()) {
                s.effects.push(Effect::SetSkillsEnabled { id: o.id, on });
            }
            Ok(())
        });
        // Character.ToggleInvincible(bool) (`LuaCharacter::ToggleInvincible` →
        // `GameEngine::QuestCommandToggleInvincible`, Game.dll): the
        // Character's invincible byte — damage, debuffs and targeting skip it.
        m.add_method("ToggleInvincible", |lua, o, on: bool| {
            let s = cx(lua).story();
            if s.entities.get(o.id).is_some_and(|e| e.class.is_character()) {
                s.effects.push(Effect::SetInvincible { id: o.id, on });
            }
            Ok(())
        });
        // Player.GiveAffixItem(record, prefix, suffix)
        // (`LuaPlayer::GiveAffixItem`, Grim Dawn.exe): `Item::CreateItem`
        // of an `ItemReplicaInfo` with the named affixes, given to the player;
        // the host resolves them at the player's level (`Effect::GiveAffixItem`).
        m.add_method("GiveAffixItem", |lua, _, args: MultiValue| {
            let rec = arg_str(lua, &args, 0);
            if rec.is_empty() {
                return Ok(());
            }
            let s = cx(lua).story();
            s.player.add_items(&rec, 1);
            s.effects.push(Effect::GiveAffixItem {
                record: rec.into_owned(),
                prefix: arg_str(lua, &args, 1).into_owned(),
                suffix: arg_str(lua, &args, 2).into_owned(),
            });
            Ok(())
        });
        // Item.HasAffix(name) (`LuaItem::HasAffix` → `Item::HasAffix`): false unless the object is
        // an Item; then a case-sensitive match against the item's own prefix and suffix. Every item
        // object a script can name was made from its record alone, so both are empty and only ""
        // matches.
        m.add_method("HasAffix", |lua, o, args: MultiValue| {
            let name = arg_str(lua, &args, 0);
            let s = cx(lua).story();
            Ok(name.is_empty() && super::has_class(s, Cls::Item, o.id))
        });
    }
}
