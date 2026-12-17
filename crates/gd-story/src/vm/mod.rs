//! Our Lua 5.1 VM: what the game's scripts need, in Rust. Source only (no precompiled chunks); the base library
//! subset, `table` and `math` (`stdlib`); no string library, coroutines, `loadstring`, `io`, `os`, `package` or
//! `debug`. Semantics follow the Lua 5.1 reference manual and, for edge cases, the Lua 5.1.5 sources
//! (MIT licence, `LUA-LICENSE` next to this file); the design is ours:
//!
//! - **Compile once** (`compile`): a lexer (which also reads Grim Dawn's `!`, `!=`, `&&`, `||`, `//` and `/* */`)
//!   and a parser that builds a small expression tree per statement and emits register bytecode (`op`) for it;
//!   statements compile directly, so no tree outlives its statement.
//! - **Values** are 8-byte NaN-boxed [`Val`]s (`value`); tables, closures, upvalues and strings live in flat arenas
//!   addressed by `u32` handles (`heap`); strings are interned, so equality is a handle compare. Tables: an array
//!   part plus an open-addressing hash part keyed by value bits (`table`).
//! - **Execution** (`exec`): one interpreter loop over a fixed, non-moving value stack; Lua-to-Lua calls push a
//!   frame, they do not recurse in Rust. Errors are `Result`s ([`Error`]); unwinding pops frames to the Rust entry.
//!   Native functions ([`NativeFn`]) are plain Rust function pointers that read their arguments from the stack
//!   ([`Args`]) and push their results.
//! - **Instruction budget**: every Lua call and loop back edge spends one tick of [`Lua::set_budget`]'s budget; at
//!   zero the running code raises "Lua instruction budget exceeded". **Memory cap**: every allocation is charged to
//!   [`Lua::set_memory_limit`]'s limit and fails with [`Error::Memory`] past it.
//! - **GC**: mark and sweep, non-incremental. The host collects between frames ([`Lua::gc_step`]); a call from the
//!   host also collects at loop back edges once the heap has doubled since the last collection, but never while a
//!   native function is running (its Rust caller may hold handles the collector cannot see). Handles Rust holds are
//!   valid until the next call into Lua unless they are reachable from the globals, kept ([`Lua::keep`],
//!   [`Function::keep`]) or permanent strings ([`LuaString::keep`]).
//! - **Host objects** are a value type (`Val::obj`, scripts see `userdata`): an object id, compared by id, whose
//!   methods are one table ([`Lua::set_object_methods`]); no allocation per object handle.
//!
//! Differences from the C VM: `pairs`/`next` order; `tostring` of tables and functions prints no address
//! (`table: 0x..` becomes `table: #<handle>`); `math.random` draws from a [`gd_rules::Rng`] seeded by
//! `math.randomseed` (the C VM used the CRT's `rand()`, so sequences differ); `__gc`, `__mode` (weak tables) and
//! `setfenv`/`getfenv` are not supported; an error value is always text.
mod api;
mod compile;
mod exec;
mod heap;
mod num;
mod op;
mod stdlib;
mod table;
mod value;

pub use api::{
    FromLua, FromLuaMulti, Function, IntoLua, IntoLuaMulti, LuaString, Methods, MultiValue, Obj,
    Table, Value,
};
pub use value::Val;

use crate::prelude::*;
use heap::Heap;

pub type Result<T, E = Error> = core::result::Result<T, E>;

#[derive(Clone)]
pub enum Error {
    /// Raised by Rust code (a native function); the VM prefixes the calling Lua position.
    Runtime(String),
    Memory,
    Syntax(String),
    /// A Lua error with its final text (positioned where it was raised).
    Lua(String),
}

impl Error {
    pub fn runtime(msg: impl Fmt) -> Self {
        Self::Runtime(msg.to_string())
    }
}

impl Fmt for Error {
    fn fmt<S: Sink + ?Sized>(&self, out: &mut S) {
        match self {
            Self::Runtime(m) | Self::Syntax(m) | Self::Lua(m) => out.put(m),
            Self::Memory => out.put("not enough memory"),
        }
    }
}

impl anvil_platform::error::Cause for Error {}

/// A native function: its arguments are `args` on the stack ([`Lua::arg`]); it pushes its results ([`Lua::push`])
/// and returns how many.
pub type NativeFn = fn(&mut Lua, Args) -> Result<usize>;

/// The arguments of a native call: stack slots `base .. base + len`.
#[derive(Clone, Copy)]
pub struct Args {
    pub base: u32,
    pub len: u32,
}

/// Stack slots (8 bytes each). A Lua frame needs its registers plus [`EXTRA`] free.
const STACK_SIZE: usize = 1 << 18;
const EXTRA: usize = 40;
/// Lua frames, and nested Rust → Lua entries.
const MAX_FRAMES: usize = 20_000;
const MAX_DEPTH: u32 = 200;
/// The least size at which the VM collects on its own.
const GC_MIN: usize = 16 << 20;

#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub cl: u32,
    /// The slot of the called function: results go here.
    pub func: u32,
    pub base: u32,
    /// The next instruction while another frame runs, or where an error was raised.
    pub pc: u32,
    /// Results the caller wants; -1 = all (the top is set).
    pub nres: i32,
    /// Varargs, stored just below `base`.
    pub nvar: u32,
    /// Returns to Rust.
    pub entry: bool,
    /// The closure's code, constants and upvalue handles, resolved once at the call: a return resumes the caller
    /// without looking its prototype up again. Stable: prototypes never change, and a running closure is live.
    pub code: *const u32,
    pub k: *const Val,
    pub upv: *const u32,
    pub nregs: u32,
}

/// Metamethod events, in the bit order of `Table::nomm`.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum Event {
    Index,
    NewIndex,
    Call,
    Eq,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Unm,
    Len,
    Lt,
    Le,
    Concat,
    ToString,
    Metatable,
}

const EVENT_NAMES: [&str; 17] = [
    "__index",
    "__newindex",
    "__call",
    "__eq",
    "__add",
    "__sub",
    "__mul",
    "__div",
    "__mod",
    "__pow",
    "__unm",
    "__len",
    "__lt",
    "__le",
    "__concat",
    "__tostring",
    "__metatable",
];

pub struct Lua {
    pub(crate) heap: Heap,
    pub(crate) stack: Vec<Val>,
    /// The first free slot above the running native's arguments / pushed results, or a multi-result's end.
    pub(crate) top: usize,
    pub(crate) frames: Vec<Frame>,
    /// Open upvalues, by ascending stack slot.
    pub(crate) open: Vec<u32>,
    pub(crate) globals: u32,
    /// The method table of host objects; `u32::MAX` until the host sets one.
    pub(crate) obj_methods: u32,
    pub(crate) budget: u64,
    /// Nested Rust → Lua calls running.
    pub(crate) depth: u32,
    /// Collect once the heap holds this many bytes ([`Lua::gc_step`], and loop back edges of a call from the host).
    pub(crate) gc_at: usize,
    ctx: *const (),
    roots: Vec<Val>,
    /// Scratch of `concat`.
    concat_buf: Vec<u8>,
    /// Fixed strings of the metamethod event names, by [`Event`].
    pub(crate) events: [u32; 17],
    /// Fixed strings of the type names, by [`Val::type_index`].
    pub(crate) type_names: [u32; 7],
    /// `next` (what `pairs` returns) and `ipairs`' iterator: the generic `for` runs them inline.
    pub(crate) next_fn: Val,
    pub(crate) inext_fn: Val,
    pub(crate) rng: gd_rules::Rng,
}

impl Lua {
    pub fn new() -> Result<Box<Self>> {
        let mut heap = Heap::new(usize::MAX);
        let globals = heap.new_table(0, 64)?;
        let mut events = [0; 17];
        for (e, n) in events.iter_mut().zip(EVENT_NAMES) {
            *e = heap.intern_fixed(n.as_bytes())?;
        }
        let mut type_names = [0; 7];
        for (t, n) in type_names.iter_mut().zip(value::TYPE_NAMES) {
            *t = heap.intern_fixed(n.as_bytes())?;
        }
        let mut lua = Box::new(Self {
            heap,
            stack: vec![Val::NIL; STACK_SIZE],
            top: 0,
            frames: Vec::with_capacity(64),
            open: Vec::new(),
            globals,
            obj_methods: u32::MAX,
            budget: u64::MAX,
            depth: 0,
            gc_at: GC_MIN,
            ctx: core::ptr::null(),
            roots: Vec::new(),
            concat_buf: Vec::new(),
            events,
            type_names,
            next_fn: Val::NIL,
            inext_fn: Val::NIL,
            rng: gd_rules::Rng(1),
        });
        stdlib::open(&mut lua)?;
        Ok(lua)
    }

    /// Caps the bytes the VM may hold; growth past it raises [`Error::Memory`].
    pub fn set_memory_limit(&mut self, bytes: usize) {
        self.heap.mem.limit = bytes;
    }

    /// Sets the remaining instruction budget (calls and loop back edges); `u64::MAX` is unbounded.
    pub fn set_budget(&mut self, ticks: u64) {
        self.budget = ticks;
    }

    /// Makes `ctx` what native functions reach through [`Lua::context`]. It must outlive every call into the VM.
    pub fn set_context<T>(&mut self, ctx: &T) {
        self.ctx = (ctx as *const T).cast();
    }

    /// The context set by [`Lua::set_context`].
    ///
    /// # Safety
    /// `T` must be the type passed to `set_context`, and the value still alive; the caller picks the lifetime.
    pub unsafe fn context<'a, T>(&self) -> &'a T {
        debug_assert!(!self.ctx.is_null());
        // SAFETY: per the contract.
        unsafe { &*self.ctx.cast::<T>() }
    }

    /// Collects garbage now; does nothing while Lua code is active (a native's caller may hold unrooted handles).
    pub fn gc_collect(&mut self) {
        if self.frames.is_empty() {
            self.collect();
        }
    }

    /// Collects garbage when the VM has doubled since the last collection; between calls only.
    pub fn gc_step(&mut self) {
        if self.heap.mem.used >= self.gc_at {
            self.gc_collect();
        }
    }

    /// Marks from the roots (globals, kept values, the object methods, the stack below `top`, the running frames'
    /// closures, the open upvalues) and frees the rest.
    pub(crate) fn collect(&mut self) {
        let mut roots = Vec::with_capacity(self.roots.len() + self.top + self.frames.len() + 2);
        roots.push(Val::table(self.globals));
        if self.obj_methods != u32::MAX {
            roots.push(Val::table(self.obj_methods));
        }
        roots.extend_from_slice(&self.roots);
        roots.extend_from_slice(&self.stack[..self.top]);
        roots.extend(self.frames.iter().map(|f| Val::func(f.cl)));
        self.heap.collect(roots.into_iter(), &self.open);
        self.gc_at = (self.heap.mem.used * 2).max(GC_MIN);
    }

    /// Keeps `v` alive across collections until [`Lua::unkeep`].
    pub fn keep(&mut self, v: Val) {
        self.roots.push(v);
    }

    /// Drops one [`Lua::keep`] of `v`.
    pub fn unkeep(&mut self, v: Val) {
        if let Some(i) = self.roots.iter().position(|r| *r == v) {
            self.roots.swap_remove(i);
        }
    }

    pub fn globals(&self) -> Table {
        Table(self.globals)
    }

    /// Sets the method table of host objects (`obj:Method()`, `obj.Method`).
    pub fn set_object_methods(&mut self, t: Table) {
        self.obj_methods = t.0;
    }

    /// Argument `i` of a native call (`nil` past the end).
    #[inline(always)]
    pub fn arg(&self, args: Args, i: usize) -> Val {
        if i < args.len as usize {
            // SAFETY: the arguments are stack slots below the top.
            unsafe { *self.stack.get_unchecked(args.base as usize + i) }
        } else {
            Val::NIL
        }
    }

    /// Pushes one result of a native call.
    #[inline(always)]
    pub fn push(&mut self, v: Val) -> Result<()> {
        if self.top >= STACK_SIZE {
            return Err(Error::runtime("stack overflow"));
        }
        // SAFETY: bounds checked above.
        unsafe { *self.stack.get_unchecked_mut(self.top) = v };
        self.top += 1;
        Ok(())
    }

    pub fn create_table(&mut self) -> Result<Table> {
        Ok(Table(self.heap.new_table(0, 0)?))
    }

    pub fn create_table_with(&mut self, narr: usize, nhash: usize) -> Result<Table> {
        Ok(Table(self.heap.new_table(narr, nhash)?))
    }

    pub fn create_string(&mut self, s: impl AsRef<[u8]>) -> Result<LuaString> {
        Ok(LuaString(self.heap.intern(s.as_ref())?))
    }

    /// Compiles `src`; run it with [`Chunk::exec`] / [`Chunk::eval`].
    pub fn load<'a, S: AsRef<[u8]> + ?Sized>(&'a mut self, src: &'a S) -> Chunk<'a> {
        Chunk {
            lua: self,
            src: src.as_ref(),
            name: None,
        }
    }

    /// The metamethod `e` of metatable `mt` (`nil` if absent), caching absence in the table.
    #[inline]
    pub(crate) fn metamethod(&mut self, mt: u32, e: Event) -> Val {
        let bit = 1u32 << e as u8;
        let t = self.heap.table(mt);
        if t.nomm & bit != 0 {
            return Val::NIL;
        }
        let v = t.get_bits(Val::str(self.events[e as usize]));
        if v.is_nil() {
            self.heap.table_mut(mt).nomm |= bit;
        }
        v
    }

    /// The metatable of `v`: tables only (host objects index their method table directly).
    #[inline]
    pub(crate) fn metatable_of(&self, v: Val) -> Option<u32> {
        if v.is_tag(value::T_TABLE) && !v.is_num() {
            let m = self.heap.table(v.handle()).meta;
            (m != 0).then(|| m - 1)
        } else {
            None
        }
    }

    pub(crate) fn mm_of(&mut self, v: Val, e: Event) -> Val {
        match self.metatable_of(v) {
            Some(mt) => self.metamethod(mt, e),
            None => Val::NIL,
        }
    }

    /// `tostring(v)` without `__tostring`, appended to `out`.
    pub(crate) fn write_plain(&self, v: Val, out: &mut String) {
        if let Some(n) = v.get_num() {
            num::fmt_num(n, out);
            return;
        }
        match v.tag() {
            value::T_NIL => out.push_str("nil"),
            value::T_BOOL => out.push_str(if v.truthy() { "true" } else { "false" }),
            value::T_STR => out.push_str(&String::from_utf8_lossy(self.heap.str(v.handle()))),
            value::T_TABLE => fmt!(out, "table: #", v.handle()),
            value::T_FUNC => fmt!(out, "function: #", v.handle()),
            value::T_NATIVE => {
                fmt!(
                    out,
                    "function: builtin: ",
                    "0x",
                    Hex(v.0 & 0xFFFF_FFFF_FFFF)
                )
            }
            _ => fmt!(out, "Object(", v.handle(), ")"),
        }
    }
}

/// A chunk to compile and run ([`Lua::load`]).
pub struct Chunk<'a> {
    lua: &'a mut Lua,
    src: &'a [u8],
    name: Option<String>,
}

impl Chunk<'_> {
    /// The chunk name in error messages: `@path` prints as `path`, `=text` as `text`; the default is the source.
    pub fn set_name(mut self, name: impl AsRef<str>) -> Self {
        self.name = Some(name.as_ref().to_owned());
        self
    }

    pub fn into_function(self) -> Result<Function> {
        let name = self.name.as_deref().map_or(self.src, str::as_bytes);
        Ok(Function(compile::compile(self.lua, self.src, name)?))
    }

    pub fn exec(self) -> Result<()> {
        self.eval::<()>()
    }

    pub fn eval<R: FromLuaMulti>(self) -> Result<R> {
        let name = self.name.as_deref().map_or(self.src, str::as_bytes);
        let f = Function(compile::compile(self.lua, self.src, name)?);
        f.call(self.lua, ())
    }
}
