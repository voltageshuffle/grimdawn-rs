//! Lua 5.1 host for the game's scripts (`Scripts.arc`: `scripts/main.lua` →
//! `libs/`, `game/`). Per binding:
//!
//! * Registration: `LuaGlue::RegisterAll` calls one `Lua<Class>::BindClass` per class
//!   (Vec, Coords, WorldCoords, Object, Entity, Actor, Character, Player, Proxy, Door,
//!   Lever, Destructible, Chest, Riftgate, Shrine, Npc, Item, AreaTrigger) and static
//!   table (Time, UI, Shared, Game + `Script.Event`, MpScript).
//!   `Script.Load/RegisterForUpdate/UnregisterForUpdate` are bound in Engine.dll
//!   `LuaScript::BindClass`; the exe also binds `Debug.AddStatisticText`.
//! * Each class table is the metatable of its objects (`__index` = itself,
//!   `__base` = parent class), so methods are also reachable as
//!   `Character.IsAlive(obj)` / `Player.HasMastery(player, id)`, which the
//!   stock scripts use; the port forwards such calls to the object method.
//! * Argument shapes: each binding's overload matcher (`LuaGlueFunction::MatchArgs`, e.g.
//!   `LuaPlayer::MatchHasItemArgs`) requires the exact argument count and Lua types; a call
//!   that matches no overload is a Lua error. PORT: the port accepts the same shapes and is
//!   lenient beyond them (missing counts default to 1).
//! * Objects are `{0, objectId}` userdata; `Class.Get(id)` returns nil unless
//!   the object exists and derives from that class (classInfo walk).
//!
//! The comment on each binding names the exe thunk and the Game.dll function it forwards
//! to. `Debug.AddStatisticText` is a no-op (no statistics display). Engine quirks are
//! preserved: `Character.Turn` is a no-op (the glue passes ms=0 to
//! `Character::RotateTowards`); `Player.GetPlayerName` returns ""; `Character.PlaySound`'s
//! chance roll matches (`Character::PlayAnimationSound`). `Object.Cache/Release`,
//! `Entity.NetworkEnable`, `Character.Say` and `Game.ScreenShake` are headless no-ops.
//! `Entity.GetAttachedCoords` reads host-published attach points
//! (`Entities::attach_coords`), else the entity coords.
//!
//! PORT: the VM is sandboxed (`ScriptHost::new`): no `os` / `io` / `package`
//! and no `dofile` / `loadfile` / `require`, a memory limit, and an instruction
//! budget per top-level call, script load or frame (`update` / `run_queued`). Precompiled chunks load like in
//! the real game (stock Lua 5.1 `luaL_loadbuffer`, `loadstring` and `string.dump` kept), so the sandbox does
//! not protect against crafted bytecode in a user mod.
//!
//! Coords are plain tables `{origin = Vec, xAxis, yAxis, zAxis}` and `Vec` is a small
//! Lua class (the scripts' `libs/vector.lua` adds methods to it).
//!
//! PORT: an update registration keeps the Lua `Function` resolved at registration
//! (`Script.RegisterForUpdate`); the engine re-resolves the name from the globals every period,
//! so a script that reassigns the global after registering keeps the old function.
//!
//! PORT (host state): callbacks are capture-free closures; they reach the host's `Ctx` through `Lua::context` and
//! work on the [`Story`] directly. Each entry point of [`ScriptHost`] takes the story it works on and binds it
//! for the call; no reference into it may be held across a call into the host. The host takes the story's
//! baked `Story::lua_conds` (conditions are evaluated by handle) and keeps the area triggers' hook names
//! (handles in `AreaTrigger::on_enter` ...).
//!
//! Condition calls: [`ScriptHost::new`] bakes each condition's path keys and string arguments into kept Lua strings
//! (`host::CondCalls`). They are immutable VM values, valid as long as the VM: one VM per host, never reset in place,
//! closed with every ref when the host drops (a session end removes it). The function itself is not cached: every
//! evaluation looks it up through the keys (`Lua::call_global`, the same steps as [`resolve_function`]), since a
//! script may reassign any table or function on the path at any time and Lua 5.1 offers no cheaper change check
//! than that lookup. Every evaluation calls the function once (no result is reused): a condition function may read
//! or change any script state.
//!
//! Layout: `api` (the object methods the class tables forward), `obj` (object methods), `game` (global and
//! class tables), `host` (the host's entry points: frame update, world objects, hooks, conversations; the baked
//! condition calls).
mod api;
mod env;
mod game;
mod host;
mod obj;

use super::Story;
use super::quest::{LuaRet, LuaValue};
use super::state::{Coords, Effect, ObjClass, WorldObject};
use super::syntax::to_lua51;
use super::trigger::{AreaTrigger, TriggerCall};
use crate::prelude::*;
use crate::vm::{
    self, FromLuaMulti, Function, IntoLua, IntoLuaMulti, Lua, MetaMethod, Methods, MultiValue,
    Table, UserData, Value, Variadic,
};
use core::cell::Cell;
use core::mem::take;
use gd_formats::sym::Sym;

pub use env::{DataEnv, ScriptEnv};

/// What every Lua callback reaches through [`Lua::context`]; boxed by the [`ScriptHost`] so its address is stable.
/// Fields a callback changes are `Cell`s whose value is taken and put back around the access.
struct Ctx {
    /// The story of the running entry point ([`ScriptHost::bind`]); null between entry points.
    story: Cell<*mut Story>,
    env: ScriptEnv,
    /// Every `LuaScript` condition by handle ([`Story::lua_conds`], baked at construction).
    conds: host::CondCalls,
    /// The kept key `__gd_vec`: [`vec_value`] looks the constructor up through it (the lookup makes no handle).
    vec_ctor: vm::LuaString,
    updates: Cell<Vec<UpdateReg>>,
    /// The functions of unregistered updates, freed by the next [`ScriptHost::update`] (a frame in flight may
    /// still hold a [`Due`] copy).
    retired: Cell<Vec<Function>>,
    /// The distinct function names of `updates`.
    update_names: Cell<Vec<Box<str>>>,
    loaded: Cell<gd_formats::sym::SymSet>,
    /// Area-trigger hook function names by handle ([`AreaTrigger::on_enter`] ...).
    hook_names: Cell<Vec<Box<str>>>,
    /// Remaining instruction-budget hook ticks of the open budget scope.
    budget: Cell<u32>,
    depth: Cell<u32>,
    /// [`ScriptHost::update`]'s due registrations (reused).
    due: Cell<Vec<Due>>,
    calls: Cell<Vec<TriggerCall>>,
    /// [`ScriptHost::eval_lua_conds`]'s scratch (reused): the dedup flags per condition handle and the handles.
    seen: Cell<Vec<bool>>,
    pending: Cell<Vec<u32>>,
}

/// PORT: the engine has no instruction limit. The outermost budget scope ([`Ctx::enter_scope`])
/// gets this many instructions, shared by everything inside it.
const INSTRUCTION_BUDGET: u32 = 10_000_000;
const HOOK_INTERVAL: u32 = 10_000;
/// PORT: the engine's Lua state has no memory limit.
const MEMORY_LIMIT: usize = 64 << 20;
/// PORT: `LuaManager::RegisterForUpdates` appends without a limit.
const MAX_UPDATE_REGS: usize = 1024;
/// PORT: the queue of Lua calls is a port construct; one drain runs at most this many and drops
/// the rest.
const MAX_QUEUED_CALLS: usize = 4096;
/// Rounds of one [`ScriptHost::run_queued`] drain (calls queue more calls).
const QUEUE_ROUNDS: usize = 64;

struct ScopeGuard<'a>(&'a Ctx);

impl Drop for ScopeGuard<'_> {
    fn drop(&mut self) {
        self.0.depth.set(self.0.depth.get() - 1);
    }
}

/// `f` over the value of `cell`, put back afterwards.
fn with<T: Default, R>(cell: &Cell<T>, f: impl FnOnce(&mut T) -> R) -> R {
    let mut v = cell.take();
    let r = f(&mut v);
    cell.set(v);
    r
}

/// The host context of the VM that runs `lua`'s callback.
fn cx(lua: &Lua) -> &Ctx {
    // SAFETY: `ScriptHost::new` stores the boxed `Ctx` as the context of the only VM these callbacks serve.
    unsafe { lua.context::<Ctx>() }
}

impl Ctx {
    /// The story of the entry point that is running. No reference to it is held across a call that may reach the
    /// other side (a Lua call, or the host's use of it).
    #[allow(
        clippy::mut_from_ref,
        reason = "single-threaded interior access; see the doc above"
    )]
    fn story(&self) -> &mut Story {
        let story = self.story.get();
        debug_assert!(
            !story.is_null(),
            "a Lua callback outside a host entry point"
        );
        // SAFETY: `ScriptHost::bind` set it from the entry point's `&mut Story`, used only through this until the guard drops.
        unsafe { &mut *story }
    }

    /// Opens a budget scope: the outermost one starts with a fresh budget,
    /// nested ones share it.
    fn enter_scope(&self) -> ScopeGuard<'_> {
        if self.depth.get() == 0 {
            self.budget.set(INSTRUCTION_BUDGET / HOOK_INTERVAL);
        }
        self.depth.set(self.depth.get() + 1);
        ScopeGuard(self)
    }
}

/// A `RegisterForUpdate` function: its name (an index into [`Ctx::update_names`], for the error log) and the
/// function resolved at registration (PORT, module doc), a [`Function::keep`] handle freed through
/// [`Ctx::retired`].
struct UpdateReg {
    id: u32,
    name: u32,
    func: Function,
    period: i32,
    timer: i32,
}

/// An update registration that is due this frame. A copy, so the frame keeps calling a function a script
/// unregisters meanwhile.
struct Due {
    id: u32,
    name: u32,
    func: Function,
}

/// A script's handle on an object: its id.
#[derive(Clone, Copy)]
struct Obj {
    id: u32,
}

const PRELUDE: &str = r#"
Vec = {}
Vec.__index = Vec
setmetatable(Vec, { __call = function(_, x, y, z) return setmetatable({ x = x or 0, y = y or 0, z = z or 0 }, Vec) end })
Vec.__add = function(a, b) return Vec(a.x + b.x, a.y + b.y, a.z + b.z) end
Vec.__sub = function(a, b) return Vec(a.x - b.x, a.y - b.y, a.z - b.z) end
Vec.__mul = function(a, b)
    if type(a) == "number" then return Vec(b.x * a, b.y * a, b.z * a) end
    if type(b) == "number" then return Vec(a.x * b, a.y * b, a.z * b) end
    return Vec(a.x * b.x, a.y * b.y, a.z * b.z)
end
Vec.__unm = function(a) return Vec(-a.x, -a.y, -a.z) end
Vector = Vec
WorldVec = Vec
__gd_vec = function(x, y, z) return Vec(x, y, z) end
"#;

fn get_vec(lua: &Lua, v: &Value) -> Option<[f32; 3]> {
    let t = v.as_table()?;
    let n = |k: &str| t.get::<f64>(lua, k).ok().map(|x| x as f32);
    Some([n("x")?, n("y")?, n("z")?])
}

fn get_coords(lua: &Lua, v: &Value) -> Option<Coords> {
    let t = v.as_table()?;
    if let Ok(o) = t.get::<Value>(lua, "origin")
        && let Some(origin) = get_vec(lua, &o)
    {
        let mut c = Coords::at(origin);
        for (i, k) in ["xAxis", "yAxis", "zAxis"].iter().enumerate() {
            if let Some(a) = t
                .get::<Value>(lua, *k)
                .ok()
                .as_ref()
                .and_then(|a| get_vec(lua, a))
            {
                c.axes[i] = a;
            }
        }
        return Some(c);
    }
    get_vec(lua, v).map(Coords::at)
}

fn vec_value(lua: &Lua, v: [f32; 3]) -> vm::Result<Value> {
    lua.call_global(
        core::slice::from_ref(&cx(lua).vec_ctor),
        (v[0], v[1], v[2]),
        || (),
    )
    .unwrap_or_else(|| Err(vm::Error::runtime("function expected, got nil")))
}

fn coords_value(lua: &Lua, c: &Coords) -> vm::Result<Table> {
    let t = lua.create_table()?;
    t.set(lua, "origin", vec_value(lua, c.origin)?)?;
    t.set(lua, "xAxis", vec_value(lua, c.axes[0])?)?;
    t.set(lua, "yAxis", vec_value(lua, c.axes[1])?)?;
    t.set(lua, "zAxis", vec_value(lua, c.axes[2])?)?;
    Ok(t)
}

/// An argument read as text: borrowed from the Lua string when it is valid UTF-8.
enum ArgStr<'a> {
    Lua(&'a str),
    Owned(String),
}

impl ArgStr<'_> {
    fn into_owned(self) -> String {
        match self {
            Self::Lua(s) => s.to_owned(),
            Self::Owned(s) => s,
        }
    }
}

impl core::ops::Deref for ArgStr<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        match self {
            Self::Lua(s) => s,
            Self::Owned(s) => s,
        }
    }
}

fn arg_str<'a>(lua: &'a Lua, args: &'a MultiValue, i: usize) -> ArgStr<'a> {
    match args.get(i) {
        Some(Value::String(s)) => match s.to_str(lua) {
            Ok(s) => ArgStr::Lua(s),
            Err(_) => ArgStr::Owned(s.to_string_lossy(lua)),
        },
        Some(Value::Number(n)) => ArgStr::Owned(n.to_string()),
        _ => ArgStr::Owned(String::new()),
    }
}

fn arg_num(args: &MultiValue, i: usize) -> f64 {
    match args.get(i) {
        Some(Value::Number(n)) => *n,
        Some(Value::Boolean(b)) => *b as i32 as f64,
        _ => 0.0,
    }
}

fn arg_id(lua: &Lua, args: &MultiValue, i: usize) -> Option<u32> {
    args.get(i).and_then(|v| value_id(lua, v))
}

fn value_id(lua: &Lua, v: &Value) -> Option<u32> {
    match v {
        Value::Number(n) => Some(*n as u32),
        Value::UserData(u) => u.borrow::<Obj>(lua).ok().map(|o| o.id),
        _ => None,
    }
}

/// The classes of the Lua class tables.
#[derive(Clone, Copy, PartialEq)]
enum Cls {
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
    AreaTrigger,
}

impl Cls {
    /// Index order = declaration order (the const parameter of the class registration).
    const ALL: [Self; 15] = [
        Self::Object,
        Self::Entity,
        Self::Actor,
        Self::Character,
        Self::Player,
        Self::Door,
        Self::Lever,
        Self::Chest,
        Self::Destructible,
        Self::Riftgate,
        Self::Shrine,
        Self::Npc,
        Self::Proxy,
        Self::Item,
        Self::AreaTrigger,
    ];
    const NAMES: [&'static str; 15] = [
        "Object",
        "Entity",
        "Actor",
        "Character",
        "Player",
        "Door",
        "Lever",
        "Chest",
        "Destructible",
        "Riftgate",
        "Shrine",
        "Npc",
        "Proxy",
        "Item",
        "AreaTrigger",
    ];
}

/// Whether object `id` passes `<cls>.Get`/`IsType`'s classInfo check (`LuaEntity::Get`).
/// Objects the port could not classify (`ObjClass::Entity`/`ScriptEntity`) pass every
/// non-character check.
fn has_class(s: &Story, cls: Cls, id: u32) -> bool {
    if id == s.player.id {
        return matches!(
            cls,
            Cls::Object | Cls::Entity | Cls::Actor | Cls::Character | Cls::Player
        );
    }
    let Some(e) = s.entities.get(id) else {
        return false;
    };
    let want = match cls {
        Cls::Object | Cls::Entity => return true,
        Cls::Actor | Cls::Character => return e.class.is_character(),
        Cls::Player => return false,
        Cls::Npc => ObjClass::Npc,
        Cls::Proxy => ObjClass::Proxy,
        Cls::Door => ObjClass::Door,
        Cls::Lever => ObjClass::Lever,
        Cls::Chest => ObjClass::Chest,
        Cls::Destructible => ObjClass::Destructible,
        Cls::Riftgate => ObjClass::Riftgate,
        Cls::Shrine => ObjClass::Shrine,
        Cls::Item => ObjClass::Item,
        Cls::AreaTrigger => ObjClass::AreaTrigger,
    };
    e.class == want || matches!(e.class, ObjClass::Entity | ObjClass::ScriptEntity)
}

/// Resolves `a.b.c` from the globals (the engine strips anything from `(`).
fn resolve_function(lua: &Lua, path: &str) -> Option<Function> {
    let path = path.split('(').next().unwrap_or("").trim();
    let mut cur = Value::Table(lua.globals());
    for part in path.split('.') {
        cur = match cur {
            Value::Table(t) => t.get(lua, part).ok()?,
            _ => return None,
        };
    }
    match cur {
        Value::Function(f) => Some(f),
        _ => None,
    }
}

fn obj_value(lua: &Lua, id: u32) -> vm::Result<Value> {
    Obj { id }.into_lua(lua)
}

impl Ctx {
    fn create(&self, record: &str, at: Option<Coords>) -> u32 {
        let rec = Sym::new(record);
        let facts = self.env.script_record(rec);
        let class = facts.class;
        let s = self.story();
        let id = s.entities.create(rec, class);
        s.entities.cold_mut(id).unwrap().conversation =
            facts.conversation.and_then(|c| s.dialogs.index_of(c));
        if let Some(c) = at {
            s.entities.set_coords(id, c);
            s.entities.set_in_world(id, true);
            s.effects.push(Effect::Spawn {
                id,
                record: rec.as_str().to_owned(),
                class,
                coords: c,
            });
            // `World::AddEntity`'s `onAddToWorld` hook, then `onInitialUpdate`.
            self.env
                .queue_hooks(s, rec, id, &["onAddToWorld", "onInitialUpdate"]);
        }
        id
    }
}

/// Owns the Lua VM (the only owner: handles are registry refs checked against it) and the host context its
/// callbacks reach ([`Lua::context`]). Every entry point takes the [`Story`] it works on and binds it for the call.
pub struct ScriptHost {
    lua: Box<Lua>,
    ctx: Box<Ctx>,
}

/// The scope of one entry point: clears the story the callbacks work on and frees the handles made meanwhile
/// when it ends.
struct Bound<'a> {
    ctx: &'a Ctx,
    lua: &'a Lua,
    mark: usize,
}

impl Drop for Bound<'_> {
    fn drop(&mut self) {
        self.ctx.story.set(core::ptr::null_mut());
        self.lua.release_to(self.mark);
    }
}

/// The instruction-budget hook: errors out of a call that exceeds [`INSTRUCTION_BUDGET`].
fn budget_hook(lua: &Lua) -> vm::Result<()> {
    let c = cx(lua);
    // A direct chunk outside a scope runs unbounded.
    if c.depth.get() == 0 {
        return Ok(());
    }
    let left = c.budget.get();
    if left == 0 {
        return Err(vm::Error::runtime("Lua instruction budget exceeded"));
    }
    c.budget.set(left - 1);
    Ok(())
}

impl ScriptHost {
    /// Takes the story's [`Story::lua_conds`] and runs `scripts/main.lua` on `story`.
    pub fn new(story: &mut Story, env: ScriptEnv) -> vm::Result<Self> {
        let lua = Lua::new()?;
        lua.set_memory_limit(MEMORY_LIMIT);
        let mark = lua.mark();
        let vec_ctor = lua.create_string("__gd_vec")?.keep(&lua)?;
        lua.release_to(mark);
        let ctx = Box::new(Ctx {
            story: Cell::new(core::ptr::null_mut()),
            env,
            conds: host::CondCalls::bake(&lua, take(&mut story.lua_conds))?,
            vec_ctor,
            updates: Cell::default(),
            retired: Cell::default(),
            update_names: Cell::default(),
            loaded: Cell::default(),
            hook_names: Cell::default(),
            budget: Cell::new(0),
            depth: Cell::new(0),
            due: Cell::default(),
            calls: Cell::default(),
            seen: Cell::default(),
            pending: Cell::default(),
        });
        lua.set_context(&*ctx);
        let host = Self { lua, ctx };
        {
            let _bound = host.bind(story);
            host.register()?;
            host.lua.set_global_hook(HOOK_INTERVAL, budget_hook);
            host.load_in("scripts/main.lua");
        }
        Ok(host)
    }

    /// Makes `story` the one the callbacks work on until the guard drops. No reference into it is used while the
    /// guard lives except through [`Ctx::story`].
    fn bind(&self, story: &mut Story) -> Bound<'_> {
        debug_assert!(self.ctx.story.get().is_null());
        self.ctx.story.set(story);
        Bound {
            ctx: &self.ctx,
            lua: &self.lua,
            mark: self.lua.mark(),
        }
    }

    /// `f` with the handles it makes freed afterwards.
    fn scoped<R>(&self, f: impl FnOnce() -> R) -> R {
        let mark = self.lua.mark();
        let r = f();
        self.lua.release_to(mark);
        r
    }

    /// `f` over the VM with `story` bound: for direct chunks (a console's code, tests). The handles `f` makes
    /// are freed when it returns, so its result must not hold one.
    pub fn with_lua<R>(&self, story: &mut Story, f: impl FnOnce(&Lua) -> R) -> R {
        let _bound = self.bind(story);
        f(&self.lua)
    }

    fn log(&self, line: core::fmt::Arguments<'_>) {
        self.ctx.story().log(line);
    }

    /// `Script.Load` for `scripts/main.lua`: errors are logged, like the engine's "Failed to load Lua script".
    fn load_in(&self, path: &str) -> bool {
        load_script(&self.lua, &self.ctx, path)
    }

    /// Whether the global function `path` (`a.b.c`) exists.
    pub fn has_function(&self, path: &str) -> bool {
        self.scoped(|| resolve_function(&self.lua, path).is_some())
    }

    /// Calls the global function `path`; its first result, `None` when the call did not run (logged).
    pub fn call(&self, story: &mut Story, path: &str, args: impl IntoLuaMulti) -> Option<LuaRet> {
        let _bound = self.bind(story);
        self.call_in(path, args)
    }

    fn call_in(&self, path: &str, args: impl IntoLuaMulti) -> Option<LuaRet> {
        self.scoped(|| {
            let Some(f) = resolve_function(&self.lua, path) else {
                self.log(format_args!("Lua function '{path}' does not exist!"));
                return None;
            };
            match self.call_function(&f, args) {
                Ok(v) => Some(match v.front() {
                    Some(Value::Boolean(b)) => LuaRet::Bool(*b),
                    Some(Value::Number(n)) => LuaRet::Number(*n),
                    Some(Value::String(s)) => LuaRet::Str(s.to_string_lossy(&self.lua)),
                    _ => LuaRet::Nil,
                }),
                Err(e) => {
                    self.log(format_args!("Lua error in {path}: {e}"));
                    None
                }
            }
        })
    }

    /// Calls a resolved function in a budget scope.
    fn call_function(&self, f: &Function, args: impl IntoLuaMulti) -> vm::Result<MultiValue> {
        let _scope = self.ctx.enter_scope();
        let r = f.call::<MultiValue>(&self.lua, args);
        if let Err(e) = &r {
            after_memory_error(&self.lua, e);
        }
        r
    }

    fn lua_values(&self, args: &[LuaValue]) -> MultiValue {
        MultiValue::from_vec(
            args.iter()
                .map(|a| match a {
                    LuaValue::Nil => Value::Nil,
                    LuaValue::Bool(b) => Value::Boolean(*b),
                    LuaValue::Number(n) => Value::Number(*n),
                    LuaValue::Str(s) => self
                        .lua
                        .create_string(s)
                        .map(Value::String)
                        .unwrap_or(Value::Nil),
                })
                .collect(),
        )
    }

    /// Runs Lua functions queued by quest/conversation actions until the queue settles: one budget
    /// scope, at most `QUEUE_ROUNDS` rounds and `MAX_QUEUED_CALLS` calls.
    pub fn run_queued(&self, story: &mut Story) {
        let _bound = self.bind(story);
        self.run_queued_in();
    }

    fn run_queued_in(&self) {
        let _scope = self.ctx.enter_scope();
        let mut ran = 0;
        for _ in 0..QUEUE_ROUNDS {
            let calls = take(&mut self.ctx.story().lua_calls);
            if calls.is_empty() {
                return;
            }
            // The quest events these calls may run read live Lua results.
            self.eval_event_lua_conditions();
            for c in calls {
                if ran == MAX_QUEUED_CALLS {
                    self.ctx.story().lua_calls.clear();
                    self.log(format_args!(
                        "Lua action queue overflow: queued calls dropped"
                    ));
                    return;
                }
                ran += 1;
                self.scoped(|| {
                    let args = self.lua_values(&c.args);
                    self.call_in(&c.function, args)
                });
            }
        }
        self.log(format_args!("Lua action queue did not settle"));
    }
}

/// `Script.Load` / `LuaManager::Load` (Engine.dll): the path is normalised (`\\` → `/`, lower
/// case); a loaded path returns true without running again; a missing file logs and returns false
/// (not listed); otherwise the path is listed before the chunk runs, so a failed script is not retried.
fn load_script(lua: &Lua, ctx: &Ctx, path: &str) -> bool {
    let norm = path.replace('\\', "/").to_ascii_lowercase();
    let id = gd_formats::sym::Sym::new(&norm);
    if with(&ctx.loaded, |l| l.contains(&id)) {
        return true;
    }
    let Some(bytes) = ctx.env.read(&norm) else {
        ctx.story().log(format_args!(
            "Failed to load Lua script '{path}', file doesn't exist!"
        ));
        return false;
    };
    with(&ctx.loaded, |l| l.insert(id));
    let src = to_lua51(&String::from_utf8_lossy(&bytes));
    let _scope = ctx.enter_scope();
    match lua.load(&src).set_name(format!("@{norm}")).exec() {
        Ok(()) => true,
        Err(e) => {
            after_memory_error(lua, &e);
            ctx.story()
                .log(format_args!("Failed to load Lua script '{path}': {e}"));
            false
        }
    }
}

fn after_memory_error(lua: &Lua, e: &vm::Error) {
    if matches!(e, vm::Error::Memory) {
        lua.gc_collect();
    }
}
