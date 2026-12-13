//! The host's entry points: the frame update, world objects coming and going, record hooks and conversations.
use super::*;

impl ScriptHost {
    /// The call's result; `None` when the function does not exist or raised an error.
    fn eval_lua_condition(&self, function: &str, args: &[LuaValue]) -> Option<LuaRet> {
        self.scoped(|| {
            let args = self.lua_values(args);
            self.call_in(function, args)
        })
    }

    /// Evaluates the conditions `fill` collects from the story into the reused scratch lists. A failed call leaves
    /// no result, so the condition reads false.
    fn eval_lua_conds(&self, fill: impl FnOnce(&Story, &mut [bool], &mut Vec<u32>)) {
        let (mut seen, mut pending) = (self.ctx.seen.take(), self.ctx.pending.take());
        seen.resize(self.ctx.conds.len(), false);
        fill(self.ctx.story(), &mut seen, &mut pending);
        for &h in &pending {
            let c = &self.ctx.conds[h as usize];
            let r = self.eval_lua_condition(&c.function, &c.args);
            let results = &mut self.ctx.story().lua_results;
            match r {
                Some(r) => {
                    results.insert(c.key, r);
                }
                None => {
                    results.remove(&c.key);
                }
            }
        }
        self.ctx.seen.set(seen);
        self.ctx.pending.set(pending);
    }

    fn eval_quest_lua_conditions(&self) {
        self.eval_lua_conds(Story::pending_lua_conditions);
    }

    /// Refreshes the Lua conditions of the quest events that can run now (AVAILABLE tasks' incentives,
    /// IN_PROGRESS tasks' rewards) so a begin/complete from this entry point reads live results.
    pub(super) fn eval_event_lua_conditions(&self) {
        self.eval_lua_conds(Story::event_lua_conditions);
    }

    /// One frame: quests (with Lua conditions), update registrations, area triggers against the player,
    /// queued Lua actions; all in one budget scope.
    pub fn update(&self, story: &mut Story, dt_ms: i32) {
        let _bound = self.bind(story);
        let ctx = &*self.ctx;
        let _scope = ctx.enter_scope();
        // No frame is in flight: nothing holds a copy of a retired registration's function.
        with(&ctx.retired, |r| {
            for f in r.drain(..) {
                f.free(&self.lua);
            }
        });
        let story = ctx.story();
        story.game.time_ms += dt_ms.max(0) as u64;
        if story.quests.timer_ms - dt_ms <= 0 {
            self.eval_quest_lua_conditions();
        }
        ctx.story().update_quests(dt_ms);
        self.run_queued_in();

        let mut due = ctx.due.take();
        // `LuaManager::Update` (Engine.dll): a positive countdown
        // drops by the frame time; at <= 0 the function runs with the
        // object id and the countdown restarts at the period.
        with(&ctx.updates, |updates| {
            for r in updates {
                if r.timer > 0 {
                    r.timer -= dt_ms;
                }
                if r.timer <= 0 {
                    r.timer = r.period;
                    due.push(Due {
                        id: r.id,
                        name: r.name,
                        func: r.func,
                    });
                }
            }
        });
        if !due.is_empty() {
            self.eval_event_lua_conditions();
        }
        for d in due.drain(..) {
            self.scoped(|| {
                if let Err(e) = self.call_function(&d.func, d.id) {
                    let name = with(&ctx.update_names, |n| n[d.name as usize].clone());
                    self.log(format_args!("Lua error in {name}: {e}"));
                }
            });
        }
        ctx.due.set(due);

        let mut calls = ctx.calls.take();
        let hooked = ctx.story().update_triggers(dt_ms, &mut calls);
        let names = ctx.hook_names.take();
        for h in hooked {
            self.eval_event_lua_conditions();
            // `AreaTrigger::ShouldTrigger` → `AreaTrigger::CallHook`: accepted only on a boolean true; an error,
            // a missing function or any other result rejects.
            let function = &names[h.function as usize];
            let accepted = h
                .inside
                .into_iter()
                .filter(|&id| matches!(self.call_in(function, id), Some(LuaRet::Bool(true))))
                .collect();
            ctx.story().fire_trigger(h.trigger, accepted, &mut calls);
        }
        if !calls.is_empty() {
            self.eval_event_lua_conditions();
        }
        for c in calls.drain(..) {
            self.call_in(&names[c.function as usize], c.entity);
        }
        ctx.hook_names.set(names);
        ctx.calls.set(calls);
        self.run_queued_in();
    }

    /// A world object came into existence: registers it (class/conversation from its record, triggers for
    /// `BoxTrigger`s) and calls its `onAddToWorld` hook with the object id.
    pub fn add_object(&self, story: &mut Story, id: u32, rec: Sym, coords: Coords) {
        let _bound = self.bind(story);
        let env = &self.ctx.env;
        let facts = env.script_record(rec);
        let class = facts.class;
        let conversation = facts
            .conversation
            .and_then(|c| self.ctx.story().dialogs.index_of(c));
        // The lock / open state starts from the record; a `FixedItemDoor` reads no `open`.
        self.ctx.story().entities.insert(
            id,
            class,
            coords,
            true,
            WorldObject {
                record: rec,
                locked: facts.locked,
                open: facts.open,
                broken: false,
                conversation,
                available_for_conversation: true,
                scripted: false,
            },
        );
        // A level-placed proxy publishes its state like a script-placed one: `delayedRun` holds it back until
        // `Proxy:Run()`, else it is active and `AllKilled` is false until the host reports its monsters dead.
        if class == ObjClass::Proxy {
            let s = self.ctx.story();
            if facts.delayed {
                s.host_facts.proxies_delayed.insert(id);
            } else {
                s.host_facts.proxies_active.insert(id);
            }
        }
        if class == ObjClass::AreaTrigger {
            let t = with(&self.ctx.hook_names, |names| {
                let mut intern = |n: &str| match names.iter().position(|x| &**x == n) {
                    Some(i) => i as u32,
                    None => {
                        names.push(n.into());
                        names.len() as u32 - 1
                    }
                };
                AreaTrigger::from_record(
                    id,
                    rec,
                    coords,
                    |k| env.record_field(rec.as_str(), k),
                    &mut intern,
                )
            });
            self.ctx.story().triggers.push(t);
        }
        // `Entity::LoadScriptHooks`: event 0 `onAddToWorld`, 2 `onInitialUpdate`. PORT: the engine fires the
        // latter on the object's first update (caller not located); here right after.
        self.call_hooks(rec, &["onAddToWorld", "onInitialUpdate"], id);
        self.run_queued_in();
    }

    /// Calls each of the record's non-empty `hooks` with `arg`; whether any ran.
    fn call_hooks(&self, rec: Sym, hooks: &[&str], arg: u32) -> bool {
        let mut ran = false;
        for hook in hooks {
            if let Some(f) = self.ctx.env.record_str(rec, hook) {
                self.eval_event_lua_conditions();
                self.call_in(f, arg);
                ran = true;
            }
        }
        ran
    }

    /// Streamed out: the record's `onRemoveFromWorld` then `onDestroy` hooks, then forget it
    /// (`Level::UnloadEntities`, then `Level::DestroyAllEntities`).
    pub fn remove_object(&self, story: &mut Story, id: u32) {
        let _bound = self.bind(story);
        let rec = self.ctx.story().entities.get(id).map(|e| e.record);
        if let Some(rec) = rec {
            self.call_hooks(rec, &["onRemoveFromWorld", "onDestroy"], id);
        }
        let s = self.ctx.story();
        s.entities.remove(id);
        s.triggers.retain(|t| t.id != id);
        s.host_facts.proxies_active.remove(&id);
        s.host_facts.proxies_delayed.remove(&id);
    }

    pub fn object_hook(&self, story: &mut Story, id: u32, hook: &str) {
        self.object_hook_arg(story, id, hook, id);
    }

    /// Calls object `id`'s record hook with `arg` (a proxy's `onSpawn` gets the spawned entity's id).
    pub fn object_hook_arg(&self, story: &mut Story, id: u32, hook: &str, arg: u32) {
        let _bound = self.bind(story);
        self.object_hook_in(id, hook, arg);
    }

    fn object_hook_in(&self, id: u32, hook: &str, arg: u32) {
        let rec = self.ctx.story().entities.get(id).map(|e| e.record);
        if let Some(rec) = rec
            && self.call_hooks(rec, &[hook], arg)
        {
            self.run_queued_in();
        }
    }

    /// A use of a door or lever: its `onInteract` hook with (object id, user id). Returns whether the hook
    /// returned boolean `true`, which stops the use (`Entity::RunUseHook`).
    pub fn interact_hook(&self, story: &mut Story, id: u32) -> bool {
        let _bound = self.bind(story);
        let (rec, user) = {
            let s = self.ctx.story();
            (s.entities.get(id).map(|e| e.record), s.player.id)
        };
        let Some(f) = rec.and_then(|rec| self.ctx.env.record_str(rec, "onInteract")) else {
            return false;
        };
        self.eval_event_lua_conditions();
        let handled = matches!(self.call_in(f, (id, user)), Some(LuaRet::Bool(true)));
        self.run_queued_in();
        handled
    }

    /// A creature died: kill counters + its `onDie` hook.
    pub fn on_kill(&self, story: &mut Story, id: u32) {
        let _bound = self.bind(story);
        let rec = self.ctx.story().entities.get(id).map(|e| e.record);
        if let Some(rec) = rec {
            self.ctx
                .story()
                .on_kill(&crate::story::Kill::record_only(rec));
            self.object_hook_in(id, "onDie", id);
        }
    }

    pub fn on_died(&self, story: &mut Story, id: u32) {
        self.object_hook(story, id, "onDie");
    }

    fn eval_conversation_lua(&self, npc: u32) {
        self.eval_lua_conds(|s, _, out| {
            out.clear();
            if let Some(c) = s.entities.cold(npc).and_then(|e| e.conversation) {
                out.extend_from_slice(s.dialogs.lua_conds(c));
            }
        });
    }

    /// Player interacts with an NPC: its conversation's Lua conditions are evaluated, then the first available
    /// speech is shown.
    pub fn talk(&self, story: &mut Story, npc: u32) -> Option<crate::story::DialogView> {
        let _bound = self.bind(story);
        self.eval_conversation_lua(npc);
        self.eval_event_lua_conditions();
        let v = self.ctx.story().talk(npc);
        self.run_queued_in();
        v
    }

    pub fn choose(&self, story: &mut Story, response: u32) -> Option<crate::story::DialogView> {
        let _bound = self.bind(story);
        let npc = self.ctx.story().dialogs.session.as_ref().map(|s| s.npc);
        if let Some(npc) = npc {
            self.eval_conversation_lua(npc);
        }
        self.eval_event_lua_conditions();
        let v = self.ctx.story().choose(response);
        self.run_queued_in();
        v
    }
}
