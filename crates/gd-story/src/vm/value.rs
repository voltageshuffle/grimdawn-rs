//! Values, registry-ref handles and the conversion traits between Rust and Lua; [`Lua::call_global`], the call of a
//! global function through kept keys that makes no handle.
use super::callback;
use super::ffi::*;
use super::{Error, Lua, Result, take_error};
use crate::prelude::*;
use core::ffi::c_int;
use core::ops::Deref;
use core::slice;

/// The string on the stack at `idx` as bytes; `None` when it is not a string (a number would be converted in place,
/// which allocates).
///
/// # Safety
/// `l` must be live and `idx` valid. The bytes live as long as the string stays reachable: the caller picks `'a`.
pub(crate) unsafe fn string_at<'a>(l: *mut lua_State, idx: c_int) -> Option<&'a [u8]> {
    // SAFETY: the type is checked first, so `lua_tolstring` only reads; the pointer/length pair is the string body.
    unsafe {
        if lua_type(l, idx) != LUA_TSTRING {
            return None;
        }
        let mut len = 0;
        let p = lua_tolstring(l, idx, &mut len);
        Some(slice::from_raw_parts(p.cast(), len))
    }
}

/// # Safety
/// `l` must be live.
pub(crate) unsafe fn ensure(l: *mut lua_State, n: c_int) -> Result<()> {
    // SAFETY: `l` is live; growing the stack allocates within the slack.
    if unsafe { lua_checkstack(l, n) } == 0 {
        Err(Error::runtime("stack overflow"))
    } else {
        Ok(())
    }
}

/// A value kept alive by a slot in the registry: the ref and the generation of the VM that made it. A plain
/// `Copy` value; the ref is freed when the scope that made it ends ([`Lua::release_to`]), or by [`Handle::free`]
/// for one [`Handle::keep`] made.
#[derive(Clone, Copy)]
pub(crate) struct Handle {
    r: c_int,
    vm_id: u32,
}

impl Handle {
    /// A temporary of the open scope holding the value on top of `l`.
    ///
    /// # Safety
    /// `l` must be a live thread of `lua` with a non-nil value on top.
    unsafe fn pop(lua: &Lua, l: *mut lua_State) -> Self {
        // SAFETY: per the contract; `luaL_ref` pops the value.
        let r = unsafe { luaL_ref(l, LUA_REGISTRYINDEX) };
        lua.track(r);
        Self {
            r,
            vm_id: lua.vm_id,
        }
    }

    /// Pushes the value.
    ///
    /// # Safety
    /// `l` must be a live thread of `lua` with a free slot.
    pub(crate) unsafe fn push(self, lua: &Lua, l: *mut lua_State) -> Result<()> {
        lua.check(self.vm_id)?;
        // SAFETY: per the contract; the generation matched, so `r` is a ref of this VM.
        unsafe { lua_rawgeti(l, LUA_REGISTRYINDEX, self.r) };
        Ok(())
    }

    /// A second ref to the value that no scope frees.
    fn keep(self, lua: &Lua) -> Result<Self> {
        let l = lua.state();
        // SAFETY: the state is live; the value is copied into a registry slot that is not tracked.
        unsafe {
            ensure(l, 2)?;
            self.push(lua, l)?;
            Ok(Self {
                r: luaL_ref(l, LUA_REGISTRYINDEX),
                vm_id: lua.vm_id,
            })
        }
    }

    /// Frees a [`Self::keep`] ref; a handle of another VM is left alone.
    fn free(self, lua: &Lua) {
        if lua.check(self.vm_id).is_ok() {
            // SAFETY: the state is live; the ref was made by `keep` and is freed once.
            unsafe { luaL_unref(lua.state(), LUA_REGISTRYINDEX, self.r) };
        }
    }
}

macro_rules! handle {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy)]
        pub struct $name(Handle);

        impl $name {
            /// # Safety
            /// As [`Handle::pop`].
            pub(crate) unsafe fn pop(lua: &Lua, l: *mut lua_State) -> Self {
                // SAFETY: per the contract.
                Self(unsafe { Handle::pop(lua, l) })
            }

            /// A copy of the handle that outlives scopes, until [`Self::free`].
            pub fn keep(&self, lua: &Lua) -> Result<Self> {
                self.0.keep(lua).map(Self)
            }

            /// Frees a handle made by [`Self::keep`].
            pub fn free(self, lua: &Lua) {
                self.0.free(lua);
            }
        }
    };
}

handle!(Table);
handle!(Function);
handle!(LuaString);
handle!(AnyUserData);

/// `get` on a table that has a metatable runs under `lua_pcall`: a metamethod may raise.
unsafe extern "C" fn protected_get(l: *mut lua_State) -> c_int {
    // SAFETY: called by `lua_pcall` with the table at 1 and the key at 2.
    unsafe { lua_gettable(l, 1) };
    1
}

/// `set` always runs under `lua_pcall`: a bad key or a metamethod raises.
unsafe extern "C" fn protected_set(l: *mut lua_State) -> c_int {
    // SAFETY: called by `lua_pcall` with the table at 1, the key at 2 and the value at 3.
    unsafe { lua_settable(l, 1) };
    0
}

impl Table {
    /// Whether the table has a metatable (an access may then run Lua code).
    ///
    /// # Safety
    /// `l` must be a live thread of `lua` with a free slot.
    unsafe fn has_metatable(&self, lua: &Lua, l: *mut lua_State) -> Result<bool> {
        // SAFETY: per the contract; the stack is restored.
        unsafe {
            self.0.push(lua, l)?;
            let has = lua_getmetatable(l, -1) != 0;
            lua_settop(l, if has { -3 } else { -2 });
            Ok(has)
        }
    }

    /// `self[key]` converted to `V` (`__index` runs).
    pub fn get<V: FromLua>(&self, lua: &Lua, key: impl IntoLua) -> Result<V> {
        let l = lua.state();
        // SAFETY: the state is live; the stack is restored before returning.
        let v = unsafe {
            ensure(l, 5)?;
            let top = lua_gettop(l);
            let protected = self.has_metatable(lua, l)?;
            if protected {
                lua_pushcclosure(l, protected_get, 0);
            }
            let r = match self.0.push(lua, l).and_then(|()| key.push_lua(lua, l)) {
                Err(e) => Err(e),
                Ok(()) if protected => match lua.in_lua(|| lua_pcall(l, 2, 1, 0)) {
                    0 => Ok(Value::pop(lua, l)),
                    status => Err(take_error(l, status)),
                },
                Ok(()) => {
                    lua_gettable(l, top + 1);
                    Ok(Value::pop(lua, l))
                }
            };
            lua_settop(l, top);
            r?
        };
        V::from_lua(v, lua)
    }

    /// `self[key] = value` (`__newindex` runs).
    pub fn set(&self, lua: &Lua, key: impl IntoLua, value: impl IntoLua) -> Result<()> {
        let l = lua.state();
        // SAFETY: the state is live; the stack is restored before returning.
        unsafe {
            ensure(l, 5)?;
            let top = lua_gettop(l);
            // Without a metatable only a bad key (`nil`, NaN) raises, and no Lua code can run.
            let runs_lua = self.has_metatable(lua, l)?;
            lua_pushcclosure(l, protected_set, 0);
            let r = match self
                .0
                .push(lua, l)
                .and_then(|()| key.push_lua(lua, l))
                .and_then(|()| value.push_lua(lua, l))
            {
                Err(e) => Err(e),
                Ok(()) => {
                    let status = if runs_lua {
                        lua.in_lua(|| lua_pcall(l, 3, 0, 0))
                    } else {
                        lua_pcall(l, 3, 0, 0)
                    };
                    if status == 0 {
                        Ok(())
                    } else {
                        Err(take_error(l, status))
                    }
                }
            };
            lua_settop(l, top);
            r
        }
    }

    /// Replaces (or with `None` removes) the metatable.
    pub fn set_metatable(&self, lua: &Lua, mt: Option<Table>) -> Result<()> {
        let l = lua.state();
        // SAFETY: the state is live; `lua_setmetatable` pops the metatable, and the table is popped after.
        unsafe {
            ensure(l, 3)?;
            self.0.push(lua, l)?;
            match &mt {
                Some(m) => m.0.push(lua, l)?,
                None => lua_pushnil(l),
            }
            lua_setmetatable(l, -2);
            lua_settop(l, -2);
        }
        Ok(())
    }
}

impl Function {
    /// Calls the function under `lua_pcall` and converts its results.
    pub fn call<R: FromLuaMulti>(&self, lua: &Lua, args: impl IntoLuaMulti) -> Result<R> {
        let l = lua.state();
        // SAFETY: the state is live; the stack is restored before returning.
        unsafe {
            ensure(l, 2)?;
            let top = lua_gettop(l);
            let n = match self.0.push(lua, l).and_then(|()| args.push_multi(lua, l)) {
                Ok(n) => n,
                Err(e) => {
                    lua_settop(l, top);
                    return Err(e);
                }
            };
            let status = lua.in_lua(|| lua_pcall(l, n, LUA_MULTRET, 0));
            if status != 0 {
                let e = take_error(l, status);
                lua_settop(l, top);
                return Err(e);
            }
            let r = R::from_stack(lua, l, top + 1, lua_gettop(l) - top);
            lua_settop(l, top);
            r
        }
    }
}

impl Lua {
    /// Calls the function at `globals[path[0]][path[1]]...` with `args`, holding `enter()` from after the lookup until
    /// the call returns. Each step reads as [`Table::get`] does (through a table with a metatable under `lua_pcall`,
    /// so `__index` runs); `None` when a step is not a table, a lookup raises or the value found is not a function.
    /// The lookup stays on the stack: with kept `path` keys and arguments, no handle is made.
    pub fn call_global<R: FromLuaMulti, G>(
        &self,
        path: &[LuaString],
        args: impl IntoLuaMulti,
        enter: impl FnOnce() -> G,
    ) -> Option<Result<R>> {
        let l = self.state();
        // SAFETY: the state is live; the value looked up so far sits at `cur`, and the stack is restored before
        // returning.
        unsafe {
            ensure(l, 5).ok()?;
            let top = lua_gettop(l);
            let cur = top + 1;
            lua_pushvalue(l, LUA_GLOBALSINDEX);
            for k in path {
                if lua_type(l, cur) != LUA_TTABLE {
                    lua_settop(l, top);
                    return None;
                }
                let found = if lua_getmetatable(l, cur) != 0 {
                    lua_settop(l, -2);
                    lua_pushcclosure(l, protected_get, 0);
                    lua_pushvalue(l, cur);
                    k.0.push(self, l).is_ok() && self.in_lua(|| lua_pcall(l, 2, 1, 0)) == 0
                } else {
                    let pushed = k.0.push(self, l).is_ok();
                    if pushed {
                        lua_gettable(l, cur);
                    }
                    pushed
                };
                if !found {
                    lua_settop(l, top);
                    return None;
                }
                lua_replace(l, cur);
            }
            if lua_type(l, cur) != LUA_TFUNCTION {
                lua_settop(l, top);
                return None;
            }
            let _entered = enter();
            let n = match args.push_multi(self, l) {
                Ok(n) => n,
                Err(e) => {
                    lua_settop(l, top);
                    return Some(Err(e));
                }
            };
            let status = self.in_lua(|| lua_pcall(l, n, LUA_MULTRET, 0));
            if status != 0 {
                let e = take_error(l, status);
                lua_settop(l, top);
                return Some(Err(e));
            }
            let r = R::from_stack(self, l, cur, lua_gettop(l) - top);
            lua_settop(l, top);
            Some(r)
        }
    }
}

impl LuaString {
    /// The string's bytes, alive while the handle's scope is (nothing releases a scope while `lua` is borrowed).
    pub fn to_bytes<'a>(&self, lua: &'a Lua) -> Result<&'a [u8]> {
        let l = lua.state();
        // SAFETY: the registry slot of `self` keeps the string reachable, and Lua strings do not move.
        unsafe {
            ensure(l, 1)?;
            self.0.push(lua, l)?;
            let b = string_at::<'a>(l, -1);
            lua_settop(l, -2);
            Ok(b.unwrap_or_default())
        }
    }

    /// The text, or an error when it is not valid UTF-8.
    pub fn to_str<'a>(&self, lua: &'a Lua) -> Result<&'a str> {
        core::str::from_utf8(self.to_bytes(lua)?)
            .map_err(|_utf8| Error::runtime("string is not valid UTF-8"))
    }

    pub fn to_string_lossy(&self, lua: &Lua) -> String {
        self.to_bytes(lua)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default()
    }

    /// The number Lua's own coercion makes of the string (`"10"`, `"0x1p4"`), if any.
    fn to_number(self, lua: &Lua) -> Option<f64> {
        let l = lua.state();
        // SAFETY: the state is live; the coercion reads a copy and the stack is restored.
        unsafe {
            ensure(l, 1).ok()?;
            self.0.push(lua, l).ok()?;
            let n = (lua_isnumber(l, -1) != 0).then(|| lua_tonumber(l, -1));
            lua_settop(l, -2);
            n
        }
    }
}

impl AnyUserData {
    pub fn borrow<'a, T: 'static>(&self, lua: &'a Lua) -> Result<&'a T> {
        let l = lua.state();
        // SAFETY: the registry slot of `self` keeps the userdata reachable for the borrow.
        unsafe {
            ensure(l, 1)?;
            self.0.push(lua, l)?;
            let r = callback::userdata_ref::<T>(l, -1);
            lua_settop(l, -2);
            r.ok_or_else(|| Error::runtime("userdata is of another type"))
        }
    }
}

/// A Lua value. Lua 5.1 has one number type; threads and light userdata read as `Nil`.
#[derive(Clone)]
pub enum Value {
    Nil,
    Boolean(bool),
    Number(f64),
    String(LuaString),
    Table(Table),
    Function(Function),
    UserData(AnyUserData),
}

fn fmt_number(n: f64) -> String {
    if n.is_nan() {
        "nan".into()
    } else if n.is_infinite() {
        if n > 0.0 { "inf" } else { "-inf" }.into()
    } else if n == n.trunc() && n.abs() < 1e15 {
        (n as i64).to_string()
    } else {
        n.to_string()
    }
}

impl Value {
    /// # Safety
    /// `l` must be a live thread of `lua` with a free slot.
    pub(crate) unsafe fn from_stack(lua: &Lua, l: *mut lua_State, idx: c_int) -> Self {
        // SAFETY: per the contract; reference types are copied to the top and moved into the registry.
        unsafe {
            match lua_type(l, idx) {
                LUA_TBOOLEAN => Self::Boolean(lua_toboolean(l, idx) != 0),
                LUA_TNUMBER => Self::Number(lua_tonumber(l, idx)),
                t @ (LUA_TSTRING | LUA_TTABLE | LUA_TFUNCTION | LUA_TUSERDATA) => {
                    lua_pushvalue(l, idx);
                    Self::pop_ref(lua, l, t)
                }
                _ => Self::Nil,
            }
        }
    }

    /// # Safety
    /// `l` must be a live thread of `lua` with a value on top.
    pub(crate) unsafe fn pop(lua: &Lua, l: *mut lua_State) -> Self {
        // SAFETY: per the contract.
        unsafe {
            match lua_type(l, -1) {
                t @ (LUA_TSTRING | LUA_TTABLE | LUA_TFUNCTION | LUA_TUSERDATA) => {
                    Self::pop_ref(lua, l, t)
                }
                _ => {
                    let v = Self::from_stack(lua, l, -1);
                    lua_settop(l, -2);
                    v
                }
            }
        }
    }

    unsafe fn pop_ref(lua: &Lua, l: *mut lua_State, t: c_int) -> Self {
        // SAFETY: per the contract of the callers: a value of type `t` is on top.
        unsafe {
            match t {
                LUA_TSTRING => Self::String(LuaString::pop(lua, l)),
                LUA_TTABLE => Self::Table(Table::pop(lua, l)),
                LUA_TFUNCTION => Self::Function(Function::pop(lua, l)),
                _ => Self::UserData(AnyUserData::pop(lua, l)),
            }
        }
    }

    /// # Safety
    /// `l` must be a live thread of `lua` with a free slot.
    pub(crate) unsafe fn push(&self, lua: &Lua, l: *mut lua_State) -> Result<()> {
        // SAFETY: per the contract.
        unsafe {
            match self {
                Self::Nil => lua_pushnil(l),
                Self::Boolean(b) => lua_pushboolean(l, *b as c_int),
                Self::Number(n) => lua_pushnumber(l, *n),
                Self::String(h) => return h.0.push(lua, l),
                Self::Table(h) => return h.0.push(lua, l),
                Self::Function(h) => return h.0.push(lua, l),
                Self::UserData(h) => return h.0.push(lua, l),
            }
        }
        Ok(())
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Nil => "nil",
            Self::Boolean(_) => "boolean",
            Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::Table(_) => "table",
            Self::Function(_) => "function",
            Self::UserData(_) => "userdata",
        }
    }

    pub fn as_table(&self) -> Option<&Table> {
        match self {
            Self::Table(t) => Some(t),
            _ => None,
        }
    }

    /// Lua's `tostring` of the value (`__tostring` runs).
    pub fn to_string(&self, lua: &Lua) -> Result<String> {
        let handle = match self {
            Self::Nil => return Ok("nil".into()),
            Self::Boolean(b) => return Ok(b.to_string()),
            Self::Number(n) => return Ok(fmt_number(*n)),
            Self::String(s) => return Ok(s.to_string_lossy(lua)),
            Self::Table(Table(h))
            | Self::Function(Function(h))
            | Self::UserData(AnyUserData(h)) => h,
        };
        lua.check(handle.vm_id)?;
        let l = lua.state();
        // SAFETY: the state is live; `tostring` runs under `lua_pcall` and the stack is restored.
        unsafe {
            ensure(l, 3)?;
            let top = lua_gettop(l);
            lua_rawgeti(l, LUA_REGISTRYINDEX, lua.tostring.get());
            self.push(lua, l)?;
            let r = match lua.in_lua(|| lua_pcall(l, 1, 1, 0)) {
                0 => Ok(string_at(l, -1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default()),
                status => Err(take_error(l, status)),
            };
            lua_settop(l, top);
            r
        }
    }
}

/// The values of one call, in order.
#[derive(Clone, Default)]
pub struct MultiValue(Vec<Value>);

impl MultiValue {
    pub fn from_vec(v: Vec<Value>) -> Self {
        Self(v)
    }

    pub fn front(&self) -> Option<&Value> {
        self.0.first()
    }
}

impl Deref for MultiValue {
    type Target = [Value];
    fn deref(&self) -> &[Value] {
        &self.0
    }
}

impl IntoIterator for MultiValue {
    type Item = Value;
    type IntoIter = alloc::vec::IntoIter<Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// A call's remaining arguments (or results), each converted to `T`.
pub struct Variadic<T>(pub Vec<T>);

impl<T> Deref for Variadic<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}

fn arg_error(i: usize, e: Error) -> Error {
    match e {
        Error::Runtime(m) => Error::Runtime(format!("bad argument #{i} ({m})")),
        e => e,
    }
}

pub trait FromLua: Sized {
    fn from_lua(value: Value, lua: &Lua) -> Result<Self>;
}

pub trait IntoLua: Sized {
    /// # Safety
    /// `l` must be a live thread of `lua`, with room for a few slots (see `ensure`).
    unsafe fn push_lua(self, lua: &Lua, l: *mut lua_State) -> Result<()>;

    fn into_lua(self, lua: &Lua) -> Result<Value> {
        let l = lua.state();
        // SAFETY: the state is live; the pushed value is popped into a `Value` at once.
        unsafe {
            ensure(l, 4)?;
            self.push_lua(lua, l)?;
            Ok(Value::pop(lua, l))
        }
    }
}

pub trait FromLuaMulti: Sized {
    /// Reads the `n` values at stack indexes `base..base + n`.
    ///
    /// # Safety
    /// `l` must be a live thread of `lua`, with a few free slots, holding those `n` values.
    unsafe fn from_stack(lua: &Lua, l: *mut lua_State, base: c_int, n: c_int) -> Result<Self>;
}

pub trait IntoLuaMulti {
    /// # Safety
    /// As [`IntoLua::push_lua`].
    unsafe fn push_multi(self, lua: &Lua, l: *mut lua_State) -> Result<c_int>;
}

impl<T: FromLua> FromLuaMulti for T {
    unsafe fn from_stack(lua: &Lua, l: *mut lua_State, base: c_int, n: c_int) -> Result<Self> {
        let v = if n > 0 {
            // SAFETY: per the contract.
            unsafe { Value::from_stack(lua, l, base) }
        } else {
            Value::Nil
        };
        T::from_lua(v, lua).map_err(|e| arg_error(1, e))
    }
}

impl<T: IntoLua> IntoLuaMulti for T {
    unsafe fn push_multi(self, lua: &Lua, l: *mut lua_State) -> Result<c_int> {
        // SAFETY: per the contract.
        unsafe { self.push_lua(lua, l) }?;
        Ok(1)
    }
}

impl FromLuaMulti for () {
    unsafe fn from_stack(_: &Lua, _: *mut lua_State, _: c_int, _: c_int) -> Result<Self> {
        Ok(())
    }
}

impl IntoLuaMulti for () {
    unsafe fn push_multi(self, _: &Lua, _: *mut lua_State) -> Result<c_int> {
        Ok(0)
    }
}

impl FromLuaMulti for MultiValue {
    unsafe fn from_stack(lua: &Lua, l: *mut lua_State, base: c_int, n: c_int) -> Result<Self> {
        // SAFETY: per the contract.
        Ok(Self(
            (0..n)
                .map(|i| unsafe { Value::from_stack(lua, l, base + i) })
                .collect(),
        ))
    }
}

impl IntoLuaMulti for MultiValue {
    unsafe fn push_multi(self, lua: &Lua, l: *mut lua_State) -> Result<c_int> {
        let n = self.0.len() as c_int;
        // SAFETY: per the contract.
        unsafe {
            ensure(l, n.saturating_add(1))?;
            for v in &self.0 {
                v.push(lua, l)?;
            }
        }
        Ok(n)
    }
}

impl IntoLuaMulti for &[Value] {
    unsafe fn push_multi(self, lua: &Lua, l: *mut lua_State) -> Result<c_int> {
        let n = self.len() as c_int;
        // SAFETY: per the contract.
        unsafe {
            ensure(l, n.saturating_add(1))?;
            for v in self {
                v.push(lua, l)?;
            }
        }
        Ok(n)
    }
}

/// The script host's call result: the first result read in place (no handle), a string as lossy UTF-8, anything
/// but a boolean, number or string as `Nil`.
impl FromLuaMulti for crate::story::LuaRet {
    unsafe fn from_stack(_: &Lua, l: *mut lua_State, base: c_int, n: c_int) -> Result<Self> {
        if n == 0 {
            return Ok(Self::Nil);
        }
        // SAFETY: per the contract; the string is copied out while it is on the stack.
        Ok(unsafe {
            match lua_type(l, base) {
                LUA_TBOOLEAN => Self::Bool(lua_toboolean(l, base) != 0),
                LUA_TNUMBER => Self::Number(lua_tonumber(l, base)),
                LUA_TSTRING => Self::Str(
                    String::from_utf8_lossy(string_at(l, base).unwrap_or_default()).into_owned(),
                ),
                _ => Self::Nil,
            }
        })
    }
}

impl<T: FromLua> FromLuaMulti for Variadic<T> {
    unsafe fn from_stack(lua: &Lua, l: *mut lua_State, base: c_int, n: c_int) -> Result<Self> {
        (0..n)
            .map(|i| {
                // SAFETY: per the contract.
                let v = unsafe { Value::from_stack(lua, l, base + i) };
                T::from_lua(v, lua).map_err(|e| arg_error(i as usize + 1, e))
            })
            .collect::<Result<Vec<_>>>()
            .map(Self)
    }
}

impl<T: IntoLua> IntoLuaMulti for Variadic<T> {
    unsafe fn push_multi(self, lua: &Lua, l: *mut lua_State) -> Result<c_int> {
        let n = self.0.len() as c_int;
        // SAFETY: per the contract.
        unsafe {
            ensure(l, n.saturating_add(1))?;
            for v in self.0 {
                v.push_lua(lua, l)?;
            }
        }
        Ok(n)
    }
}

macro_rules! tuples {
    ($($t:ident $v:ident $i:tt),+) => {
        impl<$($t: FromLua),+> FromLuaMulti for ($($t,)+) {
            unsafe fn from_stack(lua: &Lua, l: *mut lua_State, base: c_int, n: c_int) -> Result<Self> {
                Ok(($({
                    let v = if $i < n {
                        // SAFETY: per the contract.
                        unsafe { Value::from_stack(lua, l, base + $i) }
                    } else {
                        Value::Nil
                    };
                    $t::from_lua(v, lua).map_err(|e| arg_error($i + 1, e))?
                },)+))
            }
        }

        impl<$($t: IntoLua),+> IntoLuaMulti for ($($t,)+) {
            unsafe fn push_multi(self, lua: &Lua, l: *mut lua_State) -> Result<c_int> {
                let ($($v,)+) = self;
                let mut n = 0;
                // SAFETY: per the contract.
                unsafe {
                    ensure(l, 8)?;
                    $( $v.push_lua(lua, l)?; n += 1; )+
                }
                Ok(n)
            }
        }
    };
}

tuples!(A a 0);
tuples!(A a 0, B b 1);
tuples!(A a 0, B b 1, C c 2);
tuples!(A a 0, B b 1, C c 2, D d 3);

impl FromLua for Value {
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        Ok(value)
    }
}

impl IntoLua for Value {
    unsafe fn push_lua(self, lua: &Lua, l: *mut lua_State) -> Result<()> {
        // SAFETY: per the contract.
        unsafe { self.push(lua, l) }
    }
}

impl IntoLua for &Value {
    unsafe fn push_lua(self, lua: &Lua, l: *mut lua_State) -> Result<()> {
        // SAFETY: per the contract.
        unsafe { self.push(lua, l) }
    }
}

macro_rules! handle_conversions {
    ($($t:ident $variant:ident $what:literal),+) => {$(
        impl FromLua for $t {
            fn from_lua(value: Value, _: &Lua) -> Result<Self> {
                match value {
                    Value::$variant(h) => Ok(h),
                    v => Err(Error::Runtime(format!(concat!($what, " expected, got {}"), v.type_name()))),
                }
            }
        }

        impl IntoLua for $t {
            unsafe fn push_lua(self, lua: &Lua, l: *mut lua_State) -> Result<()> {
                // SAFETY: per the contract.
                unsafe { self.0.push(lua, l) }
            }
        }

        impl IntoLua for &$t {
            unsafe fn push_lua(self, lua: &Lua, l: *mut lua_State) -> Result<()> {
                // SAFETY: per the contract.
                unsafe { self.0.push(lua, l) }
            }
        }
    )+};
}

handle_conversions!(Table Table "table", Function Function "function", LuaString String "string", AnyUserData UserData "userdata");

impl FromLua for bool {
    /// Lua truthiness: everything but `nil` and `false`.
    fn from_lua(value: Value, _: &Lua) -> Result<Self> {
        Ok(!matches!(value, Value::Nil | Value::Boolean(false)))
    }
}

impl IntoLua for bool {
    unsafe fn push_lua(self, _: &Lua, l: *mut lua_State) -> Result<()> {
        // SAFETY: per the contract.
        unsafe { lua_pushboolean(l, self as c_int) };
        Ok(())
    }
}

impl FromLua for f64 {
    /// A number, or a string Lua's coercion reads as one.
    fn from_lua(value: Value, lua: &Lua) -> Result<Self> {
        match &value {
            Value::Number(n) => Ok(*n),
            Value::String(s) => s
                .to_number(lua)
                .ok_or_else(|| Error::runtime("number expected, got string")),
            v => Err(Error::Runtime(format!(
                "number expected, got {}",
                v.type_name()
            ))),
        }
    }
}

impl IntoLua for f64 {
    unsafe fn push_lua(self, _: &Lua, l: *mut lua_State) -> Result<()> {
        // SAFETY: per the contract.
        unsafe { lua_pushnumber(l, self) };
        Ok(())
    }
}

macro_rules! numbers {
    ($($t:ty),+) => {$(
        impl FromLua for $t {
            fn from_lua(value: Value, lua: &Lua) -> Result<Self> {
                Ok(f64::from_lua(value, lua)? as $t)
            }
        }

        impl IntoLua for $t {
            unsafe fn push_lua(self, _: &Lua, l: *mut lua_State) -> Result<()> {
                // SAFETY: per the contract.
                unsafe { lua_pushnumber(l, self as f64) };
                Ok(())
            }
        }
    )+};
}

numbers!(f32, i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);

impl FromLua for String {
    /// A string, or a number (as Lua's coercion prints it).
    fn from_lua(value: Value, lua: &Lua) -> Result<Self> {
        match &value {
            Value::String(s) => Ok(s.to_string_lossy(lua)),
            Value::Number(n) => Ok(fmt_number(*n)),
            v => Err(Error::Runtime(format!(
                "string expected, got {}",
                v.type_name()
            ))),
        }
    }
}

impl IntoLua for &str {
    unsafe fn push_lua(self, _: &Lua, l: *mut lua_State) -> Result<()> {
        // SAFETY: per the contract.
        unsafe { lua_pushlstring(l, self.as_ptr().cast(), self.len()) };
        Ok(())
    }
}

impl IntoLua for String {
    unsafe fn push_lua(self, lua: &Lua, l: *mut lua_State) -> Result<()> {
        // SAFETY: per the contract.
        unsafe { self.as_str().push_lua(lua, l) }
    }
}

impl IntoLua for &String {
    unsafe fn push_lua(self, lua: &Lua, l: *mut lua_State) -> Result<()> {
        // SAFETY: per the contract.
        unsafe { self.as_str().push_lua(lua, l) }
    }
}

impl<T: FromLua> FromLua for Option<T> {
    fn from_lua(value: Value, lua: &Lua) -> Result<Self> {
        match value {
            Value::Nil => Ok(None),
            v => T::from_lua(v, lua).map(Some),
        }
    }
}

impl<T: IntoLua> IntoLua for Option<T> {
    unsafe fn push_lua(self, lua: &Lua, l: *mut lua_State) -> Result<()> {
        match self {
            // SAFETY: per the contract.
            Some(v) => unsafe { v.push_lua(lua, l) },
            None => {
                // SAFETY: per the contract.
                unsafe { lua_pushnil(l) };
                Ok(())
            }
        }
    }
}
