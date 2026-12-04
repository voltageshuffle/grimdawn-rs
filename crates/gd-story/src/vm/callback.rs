//! Rust values inside Lua: callbacks (closures as C closures over a userdata), userdata with methods, and the
//! instruction hook.
//!
//! Every Rust value Lua owns lives in a full userdata laid out as `[TypeId][padding][T]`, with a metatable whose
//! `__gc` drops the `T` (and clears the `TypeId`, so a second drop, or a method call on the dead value, finds no
//! match). A callback is a boxed `dyn Fn` in such a userdata, held as upvalue 1 of [`trampoline`].
use super::ffi::*;
use super::value::{FromLuaMulti, Function, IntoLua, IntoLuaMulti, ensure, string_at};
use super::{Error, Lua, Result, SLACK};
use crate::prelude::*;
use core::any::TypeId;
use core::ffi::c_int;
use core::marker::PhantomData;
use core::{mem, ptr};

/// A callback: reads its arguments from the stack of the calling thread, pushes its results and returns how many.
type RawFn = Box<dyn Fn(&Lua, *mut lua_State) -> Result<c_int>>;

/// Lua aligns userdata blocks to 8 bytes.
const MAX_ALIGN: usize = 8;

const fn data_offset<T>() -> usize {
    mem::size_of::<TypeId>().next_multiple_of(mem::align_of::<T>())
}

/// Pushes a new userdata holding `value`, with the metatable at registry slot `mt`.
///
/// # Safety
/// `l` must be live with a free slot; `mt` must be a registry slot holding a metatable whose `__gc` is `gc::<T>`.
unsafe fn push_userdata<T: 'static>(l: *mut lua_State, value: T, mt: c_int) {
    const { assert!(mem::align_of::<T>() <= MAX_ALIGN) };
    // SAFETY: the block is `data_offset + size_of::<T>()` bytes at an 8-aligned address; the header is written
    // unaligned and the value at its aligned offset.
    unsafe {
        let p = lua_newuserdata(l, data_offset::<T>() + mem::size_of::<T>()).cast::<u8>();
        ptr::write_unaligned(p.cast::<TypeId>(), TypeId::of::<T>());
        ptr::write(p.add(data_offset::<T>()).cast::<T>(), value);
        lua_rawgeti(l, LUA_REGISTRYINDEX, mt);
        lua_setmetatable(l, -2);
    }
}

/// # Safety
/// `l` must be live and `idx` valid; the pointer is valid while the userdata is alive.
unsafe fn userdata_ptr<T: 'static>(l: *mut lua_State, idx: c_int) -> Option<*mut T> {
    // SAFETY: the size and type id are checked before the value pointer is formed; a userdata made here always has
    // the header (no other userdata exist: no library creates one).
    unsafe {
        if lua_type(l, idx) != LUA_TUSERDATA
            || lua_objlen(l, idx) < data_offset::<T>() + mem::size_of::<T>()
        {
            return None;
        }
        let p = lua_touserdata(l, idx).cast::<u8>();
        (ptr::read_unaligned(p.cast::<TypeId>()) == TypeId::of::<T>())
            .then(|| p.add(data_offset::<T>()).cast::<T>())
    }
}

/// # Safety
/// As [`userdata_ptr`]; the caller picks `'a` and keeps the userdata alive for it.
pub(crate) unsafe fn userdata_ref<'a, T: 'static>(l: *mut lua_State, idx: c_int) -> Option<&'a T> {
    // SAFETY: per the contract.
    unsafe { userdata_ptr::<T>(l, idx).map(|p| &*p) }
}

unsafe extern "C" fn gc<T: 'static>(l: *mut lua_State) -> c_int {
    // SAFETY: the userdata at 1 is checked; its header is cleared before the drop so nothing can reach it again.
    unsafe {
        if let Some(p) = userdata_ptr::<T>(l, 1) {
            ptr::write_bytes(
                p.cast::<u8>().sub(data_offset::<T>()),
                0,
                mem::size_of::<TypeId>(),
            );
            ptr::drop_in_place(p);
        }
    }
    0
}

unsafe fn push_str(l: *mut lua_State, s: &str) {
    // SAFETY: a slice is a valid byte region; the caller guarantees a free slot.
    unsafe { lua_pushlstring(l, s.as_ptr().cast(), s.len()) };
}

unsafe fn push_metatable<T: 'static>(l: *mut lua_State) {
    // SAFETY: the caller guarantees free slots; `rawset` stores into the fresh table.
    unsafe {
        lua_createtable(l, 0, 4);
        push_str(l, "__gc");
        lua_pushcclosure(l, gc::<T>, 0);
        lua_rawset(l, -3);
    }
}

/// # Safety
/// `lua`'s state must be live.
pub(crate) unsafe fn register_closure_metatable(lua: &Lua) -> Result<()> {
    let l = lua.state();
    // SAFETY: per the contract; the metatable is moved into the registry.
    unsafe {
        ensure(l, 4)?;
        push_metatable::<RawFn>(l);
        let r = luaL_ref(l, LUA_REGISTRYINDEX);
        lua.0
            .metatables
            .borrow_mut()
            .push((TypeId::of::<RawFn>(), r));
    }
    Ok(())
}

fn metatable_of(lua: &Lua, id: TypeId) -> Option<c_int> {
    lua.0
        .metatables
        .borrow()
        .iter()
        .find(|(t, _)| *t == id)
        .map(|&(_, r)| r)
}

/// # Safety
/// `l` must be a live thread of `lua` with free slots.
unsafe fn push_closure(lua: &Lua, l: *mut lua_State, f: RawFn) -> Result<()> {
    let mt = metatable_of(lua, TypeId::of::<RawFn>())
        .ok_or_else(|| Error::runtime("no callback metatable"))?;
    // SAFETY: per the contract; the userdata becomes the closure's only upvalue.
    unsafe {
        push_userdata(l, f, mt);
        lua_pushcclosure(l, trampoline, 1);
    }
    Ok(())
}

/// The C function behind every callback. It owns nothing: [`dispatch`] does the work and drops everything, so the
/// `lua_error` longjmp skips no destructors.
unsafe extern "C" fn trampoline(l: *mut lua_State) -> c_int {
    // SAFETY: Lua calls this closure on a live thread with the callback userdata as upvalue 1.
    let n = unsafe { dispatch(l) };
    if n < 0 {
        // SAFETY: `dispatch` pushed the error message and returned with every Rust value dropped.
        unsafe { lua_error(l) }
    } else {
        n
    }
}

#[inline(never)]
unsafe fn dispatch(l: *mut lua_State) -> c_int {
    // SAFETY: per `trampoline`; the callback is called with the thread that called it.
    unsafe {
        let lua = Lua::view(l);
        let Some(f) = userdata_ref::<RawFn>(l, lua_upvalueindex(1)) else {
            return fail(l, Error::runtime("not a callback"), true);
        };
        let prev = lua.0.slack.replace(SLACK);
        let r = f(&lua, l);
        lua.0.slack.set(prev);
        match r {
            Ok(n) => n,
            Err(e) => fail(l, e, true),
        }
    }
}

/// Pushes `e`'s text (prefixed with the position of the calling Lua code when `at`) and returns -1.
///
/// # Safety
/// `l` must be live with two free slots.
unsafe fn fail(l: *mut lua_State, e: Error, at: bool) -> c_int {
    let mut text = String::new();
    // SAFETY: per the contract; the position string is copied out before it is popped.
    unsafe {
        if at {
            luaL_where(l, 1);
            if let Some(w) = string_at(l, -1) {
                text.push_str(&String::from_utf8_lossy(w));
            }
            lua_settop(l, -2);
        }
        text.push_str(&e.to_string());
        lua_pushlstring(l, text.as_ptr().cast(), text.len());
    }
    -1
}

pub(crate) unsafe extern "C" fn hook_trampoline(l: *mut lua_State, _: *mut lua_Debug) {
    // SAFETY: Lua calls the hook on a live thread of the VM.
    if unsafe { run_hook(l) } {
        // SAFETY: `run_hook` pushed the error message and dropped everything it owned.
        unsafe { lua_error(l) };
    }
}

#[inline(never)]
unsafe fn run_hook(l: *mut lua_State) -> bool {
    // SAFETY: per `hook_trampoline`.
    unsafe {
        let lua = Lua::view(l);
        let prev = lua.0.slack.replace(SLACK);
        let r = match &*lua.0.hook.borrow() {
            Some(f) => f(&lua),
            None => Ok(()),
        };
        lua.0.slack.set(prev);
        match r {
            Ok(()) => false,
            Err(e) => {
                fail(l, e, false);
                true
            }
        }
    }
}

impl Lua {
    /// A Lua function that calls `f`. Arguments convert with [`FromLuaMulti`] (a missing one reads as `nil`, extra
    /// ones are dropped); an `Err` is raised in the calling script.
    pub fn create_function<A: FromLuaMulti, R: IntoLuaMulti>(
        &self,
        f: impl Fn(&Lua, A) -> Result<R> + 'static,
    ) -> Result<Function> {
        let l = self.state();
        let raw: RawFn = Box::new(move |lua, l| {
            // SAFETY: only `dispatch` calls this, with the live calling thread.
            unsafe {
                let n = lua_gettop(l);
                let a = A::from_stack(lua, l, 1, n)?;
                f(lua, a)?.push_multi(lua, l)
            }
        });
        // SAFETY: the state is live; the closure is moved into a registry ref.
        unsafe {
            ensure(l, 4)?;
            push_closure(self, l, raw)?;
            Ok(Function::pop(self, l))
        }
    }
}

/// A Rust type scripts hold as a userdata. The first conversion into Lua builds its metatable from
/// [`UserData::add_methods`].
pub trait UserData: Sized + 'static {
    fn add_methods(methods: &mut Methods<Self>);
}

/// Metamethods a userdata can define.
#[derive(Clone, Copy)]
pub enum MetaMethod {
    /// `a == b` (both userdata of this type).
    Eq,
    /// `tostring(a)`.
    ToString,
}

impl MetaMethod {
    fn key(self) -> &'static str {
        match self {
            Self::Eq => "__eq",
            Self::ToString => "__tostring",
        }
    }
}

/// The methods and metamethods of a [`UserData`] type.
pub struct Methods<T> {
    methods: Vec<(String, RawFn)>,
    meta: Vec<(MetaMethod, RawFn)>,
    _type: PhantomData<fn() -> T>,
}

impl<T: 'static> Methods<T> {
    fn wrap<A: FromLuaMulti, R: IntoLuaMulti>(
        f: impl Fn(&Lua, &T, A) -> Result<R> + 'static,
    ) -> RawFn {
        Box::new(move |lua, l| {
            // SAFETY: only `dispatch` calls this, with the live calling thread; `self` stays on the stack, so the
            // userdata outlives the call.
            unsafe {
                let n = lua_gettop(l);
                let Some(this) = userdata_ref::<T>(l, 1) else {
                    return Err(Error::runtime(
                        "bad argument #1 (method called on another kind of value)",
                    ));
                };
                let a = A::from_stack(lua, l, 2, n - 1)?;
                f(lua, this, a)?.push_multi(lua, l)
            }
        })
    }

    /// `obj:name(args)`: `f` gets the object and the arguments after it.
    pub fn add_method<A: FromLuaMulti, R: IntoLuaMulti>(
        &mut self,
        name: impl AsRef<str>,
        f: impl Fn(&Lua, &T, A) -> Result<R> + 'static,
    ) {
        self.methods.push((name.as_ref().to_owned(), Self::wrap(f)));
    }

    /// A metamethod; `f` gets the first operand and the rest.
    pub fn add_meta_method<A: FromLuaMulti, R: IntoLuaMulti>(
        &mut self,
        meta: MetaMethod,
        f: impl Fn(&Lua, &T, A) -> Result<R> + 'static,
    ) {
        self.meta.push((meta, Self::wrap(f)));
    }
}

/// Builds `T`'s metatable (`__index` table of methods, the metamethods, `__gc`, and `__metatable` so scripts cannot
/// read or replace it) and returns its registry slot.
///
/// # Safety
/// `l` must be a live thread of `lua`.
unsafe fn build_metatable<T: UserData>(lua: &Lua, l: *mut lua_State) -> Result<c_int> {
    let mut m = Methods::<T> {
        methods: Vec::new(),
        meta: Vec::new(),
        _type: PhantomData,
    };
    T::add_methods(&mut m);
    // SAFETY: per the contract; the stack holds the metatable (and briefly the method table) and is restored.
    unsafe {
        ensure(l, 8)?;
        push_metatable::<T>(l);
        lua_createtable(l, 0, m.methods.len() as c_int);
        for (name, f) in m.methods {
            push_str(l, &name);
            push_closure(lua, l, f)?;
            lua_rawset(l, -3);
        }
        push_str(l, "__index");
        lua_pushvalue(l, -2);
        lua_rawset(l, -4);
        lua_settop(l, -2);
        for (meta, f) in m.meta {
            push_str(l, meta.key());
            push_closure(lua, l, f)?;
            lua_rawset(l, -3);
        }
        push_str(l, "__metatable");
        lua_pushboolean(l, 1);
        lua_rawset(l, -3);
        let r = luaL_ref(l, LUA_REGISTRYINDEX);
        lua.0.metatables.borrow_mut().push((TypeId::of::<T>(), r));
        Ok(r)
    }
}

impl<T: UserData> IntoLua for T {
    unsafe fn push_lua(self, lua: &Lua, l: *mut lua_State) -> Result<()> {
        let mt = match metatable_of(lua, TypeId::of::<T>()) {
            Some(r) => r,
            // SAFETY: per the contract.
            None => unsafe { build_metatable::<T>(lua, l)? },
        };
        // SAFETY: per the contract; `mt` is `T`'s metatable.
        unsafe { push_userdata(l, self, mt) };
        Ok(())
    }
}
