//! A small safe binding over Lua 5.1.5 (built from the `lua-src` crate, see `build.rs`), shaped like the part of
//! `mlua` the script host uses: [`Lua`], [`Table`], [`Function`], [`LuaString`], [`AnyUserData`], [`Value`],
//! conversion traits and one-trait userdata ([`UserData`] / [`Methods`]).
//!
//! Deliberate differences from mlua:
//! - Lua 5.1 numbers are all doubles: there is no integer `Value`; thread / light-userdata values read as `nil`.
//! - Errors are three plain kinds ([`Error`]); a Rust callback's `Err` becomes a Lua error carrying its text
//!   (prefixed with the calling Lua position).
//! - Callbacks and methods are closures that capture nothing (checked at compile time); the host's data is
//!   one context value ([`Lua::set_context`] / [`Lua::context`]). The instruction hook is a plain function.
//! - The state is single-threaded (`!Send`) and has one owner, the [`Lua`] (boxed: its address is the allocator's
//!   `ud`); dropping it closes the VM (running every userdata finalizer). Handles ([`Table`], ...) are plain
//!   `u32` registry refs plus the VM's generation: every use takes the [`Lua`] explicitly and a handle of another
//!   VM is refused. A handle is a temporary of the open scope: the host's entry points and every callback release
//!   the refs they created when they end ([`Lua::mark`] / [`Lua::release_to`]); [`Function::keep`] makes one that
//!   outlives scopes until [`Function::free`]. [`Lua::call_global`] looks up and calls a global function through kept
//!   keys without making a handle.
//!
//! Memory: Lua allocates through [`lua_alloc`], which counts bytes and refuses growth past
//! [`Lua::set_memory_limit`] (Lua then raises its memory error). Rust code that runs between Lua calls (callbacks,
//! the host) may exceed the limit by [`SLACK`] bytes, so the binding's own pushes and registry refs cannot fail
//! halfway through a Rust frame.
//!
//! Errors never unwind through Rust: every Lua call from Rust is a `lua_pcall` (or a `lua_pcall`-wrapped C function
//! when a metamethod may run), and a callback reports its `Err` with `lua_error` from a frame that holds nothing
//! to drop (`callback::trampoline`). The process is `panic = "abort"`, and an error outside any protected call
//! (`lua_atpanic`) prints and aborts.
#![allow(
    clippy::multiple_unsafe_ops_per_block,
    reason = "FFI calls are grouped per Lua operation"
)]

mod callback;
mod ffi;
mod value;

pub use callback::{MetaMethod, Methods, UserData};
pub use value::{
    AnyUserData, FromLua, FromLuaMulti, Function, IntoLua, IntoLuaMulti, LuaString, MultiValue,
    Table, Value, Variadic,
};

use crate::prelude::*;
use alloc::alloc::{alloc, dealloc, realloc};
use core::alloc::Layout;
use core::any::TypeId;
use core::cell::Cell;
use core::ffi::{c_int, c_void};
use core::fmt;
use core::ptr;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use ffi::{
    LUA_ERRMEM, LUA_ERRSYNTAX, LUA_GCCOLLECT, LUA_GLOBALSINDEX, LUA_REGISTRYINDEX, LUA_TSTRING,
    lua_CFunction, lua_State,
};

pub(crate) const SLACK: usize = 1 << 20;
const ALIGN: usize = 16;

pub type Result<T, E = Error> = core::result::Result<T, E>;

#[derive(Debug, Clone)]
pub enum Error {
    Runtime(String),
    Memory,
    Syntax(String),
}

impl Error {
    pub fn runtime(msg: impl fmt::Display) -> Self {
        Self::Runtime(msg.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runtime(m) | Self::Syntax(m) => f.write_str(m),
            Self::Memory => f.write_str("not enough memory"),
        }
    }
}

impl core::error::Error for Error {}

/// The instruction hook: a plain function; the host reaches its data through [`Lua::context`].
pub type HookFn = fn(&Lua) -> Result<()>;

/// The Lua VM. Owns the state and everything the allocator and the callbacks reach through it; see the module docs.
pub struct Lua {
    state: Cell<*mut lua_State>,
    used: Cell<usize>,
    limit: Cell<usize>,
    /// The allowance past `limit`: [`SLACK`] while Rust code runs, 0 while Lua code runs.
    slack: Cell<usize>,
    hook: Cell<Option<HookFn>>,
    /// Registry refs of the userdata metatables, by type (taken and put back, never borrowed across a call).
    metatables: Cell<Vec<(TypeId, c_int)>>,
    /// The host's context ([`Lua::set_context`]), what callbacks reach through [`Lua::context`].
    context: Cell<*const ()>,
    /// Registry ref of the base library's `tostring`.
    tostring: Cell<c_int>,
    /// The registry refs of the handles made since the outermost open scope began, in creation order.
    temps: Cell<Vec<c_int>>,
    /// Identifies this VM among all that ever lived in the process; a handle carries its VM's.
    vm_id: u32,
}

static VM_IDS: AtomicU32 = AtomicU32::new(1);

impl Drop for Lua {
    fn drop(&mut self) {
        let l = self.state.get();
        if !l.is_null() {
            // SAFETY: `l` is the live state this value created; finalizers only drop Rust values.
            unsafe { ffi::lua_close(l) };
        }
    }
}

/// The allocator behind every Lua allocation: counts bytes and enforces the limit.
unsafe extern "C" fn lua_alloc(
    ud: *mut c_void,
    p: *mut c_void,
    osize: usize,
    nsize: usize,
) -> *mut c_void {
    // SAFETY: `ud` is the `Lua` passed to `lua_newstate`, alive for the whole life of the state.
    let inner = unsafe { &*(ud as *const Lua) };
    // Lua 5.1 passes garbage sizes with a null block.
    let osize = if p.is_null() { 0 } else { osize };
    if nsize == 0 {
        if !p.is_null() {
            // SAFETY: `p` was allocated here with `osize` bytes at `ALIGN`.
            unsafe { dealloc(p.cast(), Layout::from_size_align_unchecked(osize, ALIGN)) };
            inner.used.set(inner.used.get() - osize);
        }
        return ptr::null_mut();
    }
    if nsize > osize
        && inner.used.get() - osize + nsize > inner.limit.get().saturating_add(inner.slack.get())
    {
        return ptr::null_mut();
    }
    let Ok(new) = Layout::from_size_align(nsize, ALIGN) else {
        return ptr::null_mut();
    };
    let q = if p.is_null() {
        // SAFETY: `new` has a non-zero size.
        unsafe { alloc(new) }
    } else {
        // SAFETY: `p` was allocated here with `osize` bytes at `ALIGN`; `nsize` is non-zero.
        unsafe {
            realloc(
                p.cast(),
                Layout::from_size_align_unchecked(osize, ALIGN),
                nsize,
            )
        }
    };
    if !q.is_null() {
        inner.used.set(inner.used.get() - osize + nsize);
    }
    q.cast()
}

/// Lua's unprotected-error handler: nothing can recover, so report and abort.
unsafe extern "C" fn at_panic(l: *mut lua_State) -> c_int {
    use core::fmt::Write as _;
    // SAFETY: `l` is the panicking state; a string error object is read in place.
    let msg = unsafe { value::string_at(l, -1) }.map(String::from_utf8_lossy);
    let _written = writeln!(
        anvil_platform::io::Stderr,
        "lua: unprotected error: {}",
        msg.as_deref().unwrap_or("(error object is not a string)")
    );
    anvil_platform::process::abort()
}

impl Lua {
    /// A VM with the base, table, string and math libraries (no `os`, `io`, `package` or `debug`). Boxed: the
    /// allocator's `ud` is the address of the value.
    pub fn new() -> Result<Box<Self>> {
        let lua = Box::new(Self {
            state: Cell::new(ptr::null_mut()),
            used: Cell::new(0),
            limit: Cell::new(usize::MAX),
            slack: Cell::new(SLACK),
            hook: Cell::new(None),
            metatables: Cell::new(Vec::new()),
            context: Cell::new(ptr::null()),
            tostring: Cell::new(0),
            temps: Cell::new(Vec::new()),
            vm_id: VM_IDS.fetch_add(1, Relaxed),
        });
        // SAFETY: `ud` points at the boxed `Lua`, which outlives the state (it closes the state when dropped).
        let l = unsafe {
            ffi::lua_newstate(lua_alloc, ptr::from_ref(&*lua).cast::<c_void>().cast_mut())
        };
        if l.is_null() {
            return Err(Error::Memory);
        }
        lua.state.set(l);
        let opens: [lua_CFunction; 4] = [
            ffi::luaopen_base,
            ffi::luaopen_table,
            ffi::luaopen_string,
            ffi::luaopen_math,
        ];
        // SAFETY: `l` is a fresh live state; each opener runs under `lua_pcall`.
        unsafe {
            ffi::lua_atpanic(l, at_panic);
            for open in opens {
                ffi::lua_pushcclosure(l, open, 0);
                if ffi::lua_pcall(l, 0, 0, 0) != 0 {
                    return Err(take_error(l, LUA_ERRMEM));
                }
            }
            ffi::lua_pushlstring(l, c"tostring".as_ptr(), 8);
            ffi::lua_rawget(l, LUA_GLOBALSINDEX);
            lua.tostring.set(ffi::luaL_ref(l, LUA_REGISTRYINDEX));
        }
        Ok(lua)
    }

    pub(crate) fn state(&self) -> *mut lua_State {
        self.state.get()
    }

    /// The `Lua` of a running thread.
    ///
    /// # Safety
    /// `l` must belong to a live VM created by [`Lua::new`], whose `Lua` outlives `'a`.
    pub(crate) unsafe fn view<'a>(l: *mut lua_State) -> &'a Lua {
        let mut ud = ptr::null_mut();
        // SAFETY: `l` is live; `ud` is the `Lua` pointer given to `lua_newstate`.
        unsafe {
            ffi::lua_getallocf(l, &mut ud);
            &*(ud as *const Lua)
        }
    }

    /// Records `r` (a registry ref just made for a handle) in the open scope.
    pub(crate) fn track(&self, r: c_int) {
        let mut temps = self.temps.take();
        temps.push(r);
        self.temps.set(temps);
    }

    /// Refuses a handle of another VM.
    pub(crate) fn check(&self, vm_id: u32) -> Result<()> {
        if vm_id == self.vm_id {
            Ok(())
        } else {
            Err(Error::runtime("the handle belongs to another Lua state"))
        }
    }

    /// Opens a scope: the handles made from now on are temporaries until [`Self::release_to`] with the result.
    pub fn mark(&self) -> usize {
        let temps = self.temps.take();
        let n = temps.len();
        self.temps.set(temps);
        n
    }

    /// Ends the scope opened at `mark`: frees the registry refs of every handle made since. Those handles (and
    /// borrows from them) must not be used afterwards.
    pub fn release_to(&self, mark: usize) {
        let mut temps = self.temps.take();
        let l = self.state();
        for r in temps.drain(mark..) {
            // SAFETY: the state is live; `r` is a ref this VM made and not yet freed.
            unsafe { ffi::luaL_unref(l, LUA_REGISTRYINDEX, r) };
        }
        self.temps.set(temps);
    }

    /// Runs `f` (a call into Lua code) with the memory limit exact instead of slack.
    pub(crate) fn in_lua<R>(&self, f: impl FnOnce() -> R) -> R {
        let prev = self.slack.replace(0);
        let r = f();
        self.slack.set(prev);
        r
    }

    /// Caps what Lua may allocate; past it Lua raises [`Error::Memory`].
    pub fn set_memory_limit(&self, bytes: usize) {
        self.limit.set(bytes);
    }

    /// Stores the host's context: callbacks and the hook reach it through [`Lua::context`] instead of capturing
    /// shared handles. The pointee must outlive the VM's last call.
    pub fn set_context<T>(&self, ctx: &T) {
        self.context.set(ptr::from_ref(ctx).cast());
    }

    /// The value given to [`Lua::set_context`].
    ///
    /// # Safety
    /// `T` must be the type stored, and it must still be alive.
    pub unsafe fn context<T>(&self) -> &T {
        debug_assert!(!self.context.get().is_null());
        // SAFETY: per the contract.
        unsafe { &*self.context.get().cast() }
    }

    /// Runs `f` every `every_nth` VM instructions (on every coroutine). An `Err` is raised as a Lua error at that
    /// point, which is how a script gets stopped.
    pub fn set_global_hook(&self, every_nth: u32, f: HookFn) {
        self.hook.set(Some(f));
        // SAFETY: the hook only reads `Lua::hook` through the state's allocator `ud`.
        unsafe {
            ffi::lua_sethook(
                self.state(),
                Some(callback::hook_trampoline),
                ffi::LUA_MASKCOUNT,
                every_nth as c_int,
            );
        }
    }

    pub fn gc_collect(&self) {
        // SAFETY: the state is live; finalizers only drop Rust values.
        unsafe { ffi::lua_gc(self.state(), LUA_GCCOLLECT, 0) };
    }

    pub fn globals(&self) -> Table {
        let l = self.state();
        // SAFETY: the state is live; the globals table is pushed and moved into a registry ref.
        unsafe {
            ffi::lua_pushvalue(l, LUA_GLOBALSINDEX);
            Table::pop(self, l)
        }
    }

    pub fn create_table(&self) -> Result<Table> {
        let l = self.state();
        // SAFETY: the state is live; the new table is moved into a registry ref.
        unsafe {
            value::ensure(l, 2)?;
            ffi::lua_createtable(l, 0, 0);
            Ok(Table::pop(self, l))
        }
    }

    pub fn create_string(&self, s: impl AsRef<[u8]>) -> Result<LuaString> {
        let l = self.state();
        let s = s.as_ref();
        // SAFETY: the state is live; the new string is moved into a registry ref.
        unsafe {
            value::ensure(l, 2)?;
            ffi::lua_pushlstring(l, s.as_ptr().cast(), s.len());
            Ok(LuaString::pop(self, l))
        }
    }

    pub fn load<'a, S: AsRef<[u8]> + ?Sized>(&'a self, src: &'a S) -> Chunk<'a> {
        Chunk {
            lua: self,
            src: src.as_ref(),
            name: b"=chunk\0".to_vec(),
        }
    }
}

/// Reads the error object on top of the stack (popping it) as an [`Error`] for pcall status `status`.
///
/// # Safety
/// `l` must be live with an error object on top.
pub(crate) unsafe fn take_error(l: *mut lua_State, status: c_int) -> Error {
    // SAFETY: `l` is live with a value on top; a string is read in place before it is popped.
    let msg = unsafe {
        let m = if ffi::lua_type(l, -1) == LUA_TSTRING {
            value::string_at(l, -1).map(|b| String::from_utf8_lossy(b).into_owned())
        } else {
            None
        };
        ffi::lua_settop(l, -2);
        m.unwrap_or_else(|| "(error object is not a string)".into())
    };
    match status {
        LUA_ERRMEM => Error::Memory,
        LUA_ERRSYNTAX => Error::Syntax(msg),
        _ => Error::Runtime(msg),
    }
}

pub struct Chunk<'a> {
    lua: &'a Lua,
    src: &'a [u8],
    name: Vec<u8>,
}

impl Chunk<'_> {
    /// The name errors report (`@file` shows as `file`, `=name` as `name`).
    pub fn set_name(mut self, name: impl AsRef<str>) -> Self {
        self.name.clear();
        self.name.extend_from_slice(name.as_ref().as_bytes());
        self.name.push(0);
        self
    }

    pub fn into_function(self) -> Result<Function> {
        let lua = self.lua;
        let l = lua.state();
        // SAFETY: the state is live; the loaded function is moved into a registry ref (or the error popped).
        unsafe {
            value::ensure(l, 2)?;
            let status = lua.in_lua(|| {
                ffi::luaL_loadbuffer(
                    l,
                    self.src.as_ptr().cast(),
                    self.src.len(),
                    self.name.as_ptr().cast(),
                )
            });
            if status != 0 {
                return Err(take_error(l, status));
            }
            Ok(Function::pop(lua, l))
        }
    }

    pub fn exec(self) -> Result<()> {
        let lua = self.lua;
        self.into_function()?.call(lua, ())
    }

    pub fn eval<R: FromLuaMulti>(self) -> Result<R> {
        let lua = self.lua;
        self.into_function()?.call(lua, ())
    }
}
