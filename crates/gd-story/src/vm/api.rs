//! The Rust side of the VM: handles ([`Table`], [`Function`], [`LuaString`], [`Obj`]), the [`Value`] enum, the
//! conversion traits, and typed native functions ([`Lua::create_function`], [`Methods::add_method`]).
//!
//! Handles are plain `Copy` values naming heap objects; they stay valid until the next collection unless kept
//! ([`Function::keep`], [`LuaString::keep`]) or reachable from the globals. A typed native is a capture-free closure
//! (checked at compile time): its monomorphised trampoline is the function pointer the VM calls, which converts the
//! arguments in place on the stack and pushes the results.
use super::value::{T_BOOL, T_FUNC, T_NATIVE, T_NIL, T_OBJ, T_STR, T_TABLE, Val};
use super::{Args, Error, Lua, Result};
use crate::prelude::*;
use core::ops::Deref;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Table(pub(crate) u32);

/// A Lua or native function value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Function(pub(crate) Val);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LuaString(pub(crate) u32);

/// A host object (scripts see a `userdata`): its id.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Obj {
    pub id: u32,
}

#[derive(Clone, Copy)]
pub enum Value {
    Nil,
    Boolean(bool),
    Number(f64),
    String(LuaString),
    Table(Table),
    Function(Function),
    Object(Obj),
}

impl Value {
    #[inline]
    pub fn from_val(v: Val) -> Self {
        if let Some(n) = v.get_num() {
            return Self::Number(n);
        }
        match v.tag() {
            T_NIL => Self::Nil,
            T_BOOL => Self::Boolean(v.truthy()),
            T_STR => Self::String(LuaString(v.handle())),
            T_TABLE => Self::Table(Table(v.handle())),
            T_FUNC | T_NATIVE => Self::Function(Function(v)),
            _ => Self::Object(Obj { id: v.handle() }),
        }
    }

    #[inline]
    pub fn to_val(self) -> Val {
        match self {
            Self::Nil => Val::NIL,
            Self::Boolean(b) => Val::bool(b),
            Self::Number(n) => Val::num(n),
            Self::String(s) => Val::str(s.0),
            Self::Table(t) => Val::table(t.0),
            Self::Function(f) => f.0,
            Self::Object(o) => Val::obj(o.id),
        }
    }

    pub fn as_table(&self) -> Option<Table> {
        match self {
            Self::Table(t) => Some(*t),
            _ => None,
        }
    }

    /// `tostring(v)` (with `__tostring`).
    pub fn to_string(&self, lua: &mut Lua) -> Result<String> {
        let s = lua.tostring(self.to_val())?;
        Ok(String::from_utf8_lossy(lua.heap.str(s.handle())).into_owned())
    }
}

/// The values of one call, copied off the stack (at most [`MultiValue::CAP`]; the rest are dropped).
#[derive(Clone, Copy)]
pub struct MultiValue {
    len: u8,
    v: [Value; Self::CAP],
}

impl MultiValue {
    pub const CAP: usize = 16;
}

impl Default for MultiValue {
    fn default() -> Self {
        Self {
            len: 0,
            v: [Value::Nil; Self::CAP],
        }
    }
}

impl Deref for MultiValue {
    type Target = [Value];
    fn deref(&self) -> &[Value] {
        &self.v[..self.len as usize]
    }
}

impl FromIterator<Value> for MultiValue {
    fn from_iter<I: IntoIterator<Item = Value>>(it: I) -> Self {
        let mut m = Self::default();
        for v in it.into_iter().take(Self::CAP) {
            m.v[m.len as usize] = v;
            m.len += 1;
        }
        m
    }
}

// ---------------------------------------------------------------- traits

pub trait FromLua: Sized {
    fn from_lua(v: Val, lua: &Lua) -> Result<Self>;
}

pub trait IntoLua {
    fn into_lua(self, lua: &mut Lua) -> Result<Val>;
}

pub trait FromLuaMulti: Sized {
    /// The values at stack `base .. base + n`.
    fn from_stack(lua: &Lua, base: usize, n: usize) -> Result<Self>;
}

pub trait IntoLuaMulti {
    /// Pushes the values; how many.
    fn push_all(self, lua: &mut Lua) -> Result<usize>;
}

#[inline]
fn at(lua: &Lua, base: usize, n: usize, i: usize) -> Val {
    if i < n { lua.stack[base + i] } else { Val::NIL }
}

#[cold]
fn arg_error(i: usize, e: Error) -> Error {
    match e {
        Error::Runtime(m) => Error::Runtime(format!("bad argument #", i, " (", m, ")")),
        e => e,
    }
}

impl<T: FromLua> FromLuaMulti for T {
    fn from_stack(lua: &Lua, base: usize, n: usize) -> Result<Self> {
        T::from_lua(at(lua, base, n, 0), lua).map_err(|e| arg_error(1, e))
    }
}

impl<T: IntoLua> IntoLuaMulti for T {
    fn push_all(self, lua: &mut Lua) -> Result<usize> {
        let v = self.into_lua(lua)?;
        lua.push(v)?;
        Ok(1)
    }
}

impl FromLuaMulti for () {
    fn from_stack(_: &Lua, _: usize, _: usize) -> Result<Self> {
        Ok(())
    }
}

impl IntoLuaMulti for () {
    fn push_all(self, _: &mut Lua) -> Result<usize> {
        Ok(0)
    }
}

impl FromLuaMulti for MultiValue {
    fn from_stack(lua: &Lua, base: usize, n: usize) -> Result<Self> {
        Ok((0..n)
            .map(|i| Value::from_val(lua.stack[base + i]))
            .collect())
    }
}

impl IntoLuaMulti for MultiValue {
    fn push_all(self, lua: &mut Lua) -> Result<usize> {
        (&*self).push_all(lua)
    }
}

impl IntoLuaMulti for &[Value] {
    fn push_all(self, lua: &mut Lua) -> Result<usize> {
        for v in self {
            lua.push(v.to_val())?;
        }
        Ok(self.len())
    }
}

/// The script host's call result: the first result, a string as lossy UTF-8, anything but a boolean, number or
/// string as `Nil`.
impl FromLuaMulti for crate::story::LuaRet {
    fn from_stack(lua: &Lua, base: usize, n: usize) -> Result<Self> {
        let v = at(lua, base, n, 0);
        Ok(match Value::from_val(v) {
            Value::Boolean(b) => Self::Bool(b),
            Value::Number(x) => Self::Number(x),
            Value::String(s) => Self::Str(s.to_string_lossy(lua)),
            _ => Self::Nil,
        })
    }
}

macro_rules! tuples {
    ($($t:ident $v:ident $i:tt),+) => {
        impl<$($t: FromLua),+> FromLuaMulti for ($($t,)+) {
            fn from_stack(lua: &Lua, base: usize, n: usize) -> Result<Self> {
                Ok(($($t::from_lua(at(lua, base, n, $i), lua).map_err(|e| arg_error($i + 1, e))?,)+))
            }
        }

        impl<$($t: IntoLua),+> IntoLuaMulti for ($($t,)+) {
            fn push_all(self, lua: &mut Lua) -> Result<usize> {
                let ($($v,)+) = self;
                let mut n = 0;
                $( let x = $v.into_lua(lua)?; lua.push(x)?; n += 1; )+
                Ok(n)
            }
        }
    };
}

tuples!(A a 0);
tuples!(A a 0, B b 1);
tuples!(A a 0, B b 1, C c 2);

#[cold]
fn type_error(what: &str, v: Val) -> Error {
    Error::Runtime(format!(what, " expected, got ", v.type_name()))
}

impl FromLua for Val {
    fn from_lua(v: Val, _: &Lua) -> Result<Self> {
        Ok(v)
    }
}

impl IntoLua for Val {
    fn into_lua(self, _: &mut Lua) -> Result<Val> {
        Ok(self)
    }
}

impl FromLua for Value {
    fn from_lua(v: Val, _: &Lua) -> Result<Self> {
        Ok(Value::from_val(v))
    }
}

impl IntoLua for Value {
    fn into_lua(self, _: &mut Lua) -> Result<Val> {
        Ok(self.to_val())
    }
}

impl IntoLua for &Value {
    fn into_lua(self, _: &mut Lua) -> Result<Val> {
        Ok(self.to_val())
    }
}

macro_rules! handles {
    ($($t:ident $tag:ident $what:literal $make:expr),+) => {$(
        impl FromLua for $t {
            fn from_lua(v: Val, _: &Lua) -> Result<Self> {
                if !v.is_num() && v.tag() == $tag {
                    Ok($make(v))
                } else {
                    Err(type_error($what, v))
                }
            }
        }
    )+};
}

handles!(
    Table T_TABLE "table" |v: Val| Table(v.handle()),
    LuaString T_STR "string" |v: Val| LuaString(v.handle()),
    Obj T_OBJ "userdata" |v: Val| Obj { id: v.handle() }
);

impl FromLua for Function {
    fn from_lua(v: Val, _: &Lua) -> Result<Self> {
        if !v.is_num() && matches!(v.tag(), T_FUNC | T_NATIVE) {
            Ok(Function(v))
        } else {
            Err(type_error("function", v))
        }
    }
}

impl IntoLua for Table {
    fn into_lua(self, _: &mut Lua) -> Result<Val> {
        Ok(Val::table(self.0))
    }
}

impl IntoLua for Function {
    fn into_lua(self, _: &mut Lua) -> Result<Val> {
        Ok(self.0)
    }
}

impl IntoLua for LuaString {
    fn into_lua(self, _: &mut Lua) -> Result<Val> {
        Ok(Val::str(self.0))
    }
}

impl IntoLua for Obj {
    fn into_lua(self, _: &mut Lua) -> Result<Val> {
        Ok(Val::obj(self.id))
    }
}

impl FromLua for bool {
    /// Lua truthiness: everything but `nil` and `false`.
    fn from_lua(v: Val, _: &Lua) -> Result<Self> {
        Ok(v.truthy())
    }
}

impl IntoLua for bool {
    fn into_lua(self, _: &mut Lua) -> Result<Val> {
        Ok(Val::bool(self))
    }
}

impl FromLua for f64 {
    /// A number, or a string Lua's coercion reads as one.
    fn from_lua(v: Val, lua: &Lua) -> Result<Self> {
        lua.tonumber(v).ok_or_else(|| type_error("number", v))
    }
}

impl IntoLua for f64 {
    fn into_lua(self, _: &mut Lua) -> Result<Val> {
        Ok(Val::num(self))
    }
}

macro_rules! numbers {
    ($($t:ty),+) => {$(
        impl FromLua for $t {
            fn from_lua(v: Val, lua: &Lua) -> Result<Self> {
                Ok(f64::from_lua(v, lua)? as $t)
            }
        }

        impl IntoLua for $t {
            fn into_lua(self, _: &mut Lua) -> Result<Val> {
                Ok(Val::num(self as f64))
            }
        }
    )+};
}

numbers!(f32, i32, i64, u32, u64, usize);

impl FromLua for String {
    /// A string, or a number (as Lua's coercion prints it).
    fn from_lua(v: Val, lua: &Lua) -> Result<Self> {
        if v.is_tag(T_STR) {
            Ok(String::from_utf8_lossy(lua.heap.str(v.handle())).into_owned())
        } else if v.is_num() {
            let mut s = String::new();
            super::num::fmt_num(v.as_num(), &mut s);
            Ok(s)
        } else {
            Err(type_error("string", v))
        }
    }
}

impl IntoLua for &str {
    fn into_lua(self, lua: &mut Lua) -> Result<Val> {
        Ok(Val::str(lua.heap.intern(self.as_bytes())?))
    }
}

impl IntoLua for String {
    fn into_lua(self, lua: &mut Lua) -> Result<Val> {
        self.as_str().into_lua(lua)
    }
}

impl<T: FromLua> FromLua for Option<T> {
    fn from_lua(v: Val, lua: &Lua) -> Result<Self> {
        if v.is_nil() {
            Ok(None)
        } else {
            T::from_lua(v, lua).map(Some)
        }
    }
}

impl<T: IntoLua> IntoLua for Option<T> {
    fn into_lua(self, lua: &mut Lua) -> Result<Val> {
        match self {
            Some(v) => v.into_lua(lua),
            None => Ok(Val::NIL),
        }
    }
}

// ---------------------------------------------------------------- handles

impl Table {
    /// `t[key]` (with `__index`).
    pub fn get<V: FromLua>(self, lua: &mut Lua, key: impl IntoLua) -> Result<V> {
        let k = key.into_lua(lua)?;
        let v = lua.index(Val::table(self.0), k)?;
        V::from_lua(v, lua)
    }

    /// `t[key] = value` (with `__newindex`).
    pub fn set(self, lua: &mut Lua, key: impl IntoLua, value: impl IntoLua) -> Result<()> {
        let k = key.into_lua(lua)?;
        let v = value.into_lua(lua)?;
        lua.setindex(Val::table(self.0), k, v)
    }

    pub fn set_metatable(self, lua: &mut Lua, mt: Option<Table>) {
        lua.heap.table_mut(self.0).meta = mt.map_or(0, |m| m.0 + 1);
    }
}

impl Function {
    /// Calls the function; errors are Lua errors with their text.
    pub fn call<R: FromLuaMulti>(self, lua: &mut Lua, args: impl IntoLuaMulti) -> Result<R> {
        let fslot = lua.top;
        lua.push(self.0)?;
        let n = match args.push_all(lua) {
            Ok(n) => n,
            Err(e) => {
                lua.top = fslot;
                return Err(e);
            }
        };
        let nres = lua.call_at(fslot, n)?;
        let r = R::from_stack(lua, fslot, nres);
        lua.top = fslot;
        r
    }

    /// Keeps the function alive across collections until [`Function::free`].
    pub fn keep(self, lua: &mut Lua) -> Self {
        lua.keep(self.0);
        self
    }

    pub fn free(self, lua: &mut Lua) {
        lua.unkeep(self.0);
    }
}

impl LuaString {
    pub fn to_str(self, lua: &Lua) -> Result<&str> {
        core::str::from_utf8(lua.heap.str(self.0))
            .map_err(|_utf8| Error::runtime("invalid UTF-8 string"))
    }

    pub fn to_string_lossy(self, lua: &Lua) -> String {
        String::from_utf8_lossy(lua.heap.str(self.0)).into_owned()
    }

    /// Makes the string permanent: never collected (for keys and arguments the host keeps for the VM's life).
    pub fn keep(self, lua: &mut Lua) -> Self {
        lua.heap.strs[self.0 as usize].gc = super::heap::FIXED;
        self
    }
}

impl Lua {
    /// Looks up `a.b.c` from the globals through `path`'s keys (with `__index`); `None` unless it ends at a
    /// function.
    pub fn lookup(&mut self, path: &[LuaString]) -> Result<Option<Function>> {
        let mut cur = Val::table(self.globals);
        for k in path {
            if !cur.is_tag(T_TABLE) || cur.is_num() {
                return Ok(None);
            }
            cur = self.index(cur, Val::str(k.0))?;
        }
        Ok((!cur.is_num() && matches!(cur.tag(), T_FUNC | T_NATIVE)).then_some(Function(cur)))
    }

    /// `f` (a capture-free closure) as a native function.
    pub fn create_function<A, R, F>(&mut self, f: F) -> Function
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Lua, A) -> Result<R> + Copy + 'static,
    {
        const { assert!(size_of::<F>() == 0) };
        let _ = f;
        Function(Val::native(trampoline::<A, R, F>))
    }

    /// Fills the host object method table `t` through `f`.
    pub fn methods(&mut self, t: Table) -> Methods<'_> {
        Methods { lua: self, t }
    }
}

/// A host callback's error is re-raised at the calling Lua position, also when it came from Lua code it called.
#[inline]
fn relocate(e: Error) -> Error {
    match e {
        Error::Lua(m) => Error::Runtime(m),
        e => e,
    }
}

/// Conjures the zero-sized closure `F` (checked by its constructor).
#[inline(always)]
fn conjure<F: Copy>() -> F {
    debug_assert!((size_of::<F>()) == 0);
    // SAFETY: `F` is zero-sized, so a dangling aligned pointer reads a valid value.
    unsafe { core::ptr::NonNull::<F>::dangling().read() }
}

fn trampoline<A, R, F>(lua: &mut Lua, args: Args) -> Result<usize>
where
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&mut Lua, A) -> Result<R> + Copy,
{
    let a = A::from_stack(lua, args.base as usize, args.len as usize)?;
    let r = conjure::<F>()(lua, a).map_err(relocate)?;
    r.push_all(lua)
}

fn method_trampoline<A, R, F>(lua: &mut Lua, args: Args) -> Result<usize>
where
    A: FromLuaMulti,
    R: IntoLuaMulti,
    F: Fn(&mut Lua, &Obj, A) -> Result<R> + Copy,
{
    let s = lua.arg(args, 0);
    if s.is_num() || s.tag() != T_OBJ {
        return Err(Error::Runtime(format!(
            "bad argument #1 (userdata expected, got ",
            s.type_name(),
            ")"
        )));
    }
    let o = Obj { id: s.handle() };
    let n = (args.len as usize).saturating_sub(1);
    let a = A::from_stack(lua, args.base as usize + 1, n)?;
    let r = conjure::<F>()(lua, &o, a).map_err(relocate)?;
    r.push_all(lua)
}

/// Fills a host object method table ([`Lua::methods`]).
pub struct Methods<'a> {
    lua: &'a mut Lua,
    t: Table,
}

impl Methods<'_> {
    /// `obj:name(...)` calls `f(lua, obj, args)`; `f` captures nothing.
    pub fn add_method<A, R, F>(&mut self, name: &str, f: F) -> Result<()>
    where
        A: FromLuaMulti,
        R: IntoLuaMulti,
        F: Fn(&mut Lua, &Obj, A) -> Result<R> + Copy + 'static,
    {
        const { assert!(size_of::<F>() == 0) };
        let _ = f;
        let k = self.lua.heap.intern_fixed(name.as_bytes())?;
        self.lua.heap.table_set(
            self.t.0,
            Val::str(k),
            Val::native(method_trampoline::<A, R, F>),
        )
    }
}
