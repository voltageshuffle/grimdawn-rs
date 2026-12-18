//! The libraries: the base functions, `table` and `math` (Lua 5.1's, minus what the game's scripts never reach:
//! no string library, coroutines, `loadstring`, `dofile`, `collectgarbage`, environments). `print` is the host's.
//!
//! `math.random` draws from [`gd_rules::Rng`] (the game's Park–Miller generator), seeded by `math.randomseed`
//! (the seed reduced into the generator's range, 0 → 1; the VM starts at 1), with Lua 5.1's argument forms: no
//! argument [0, 1), `m` [1, m], `m, n` [m, n]. The C VM's sequences came from the CRT's `rand()`, so the numbers
//! differ from the real game's. `table.sort` is Lua 5.1's quicksort (`ltablib.c`), so ties land where the C VM
//! puts them.
use super::value::{T_FUNC, T_NATIVE, T_STR, T_TABLE, Val};
use super::{Args, Error, Lua, NativeFn, Result};
use crate::prelude::*;

#[inline]
fn ret(lua: &mut Lua, v: Val) -> Result<usize> {
    lua.push(v)?;
    Ok(1)
}

#[cold]
fn arg_error(i: usize, fname: &str, what: &str, got: Val) -> Error {
    let got = if got.is_nil() && i >= 1 {
        "no value"
    } else {
        got.type_name()
    };
    Error::runtime(format!(
        "bad argument #",
        i + 1,
        " to '",
        fname,
        "' (",
        what,
        " expected, got ",
        got,
        ")"
    ))
}

fn check_table(lua: &Lua, a: Args, i: usize, f: &str) -> Result<u32> {
    let v = lua.arg(a, i);
    if v.is_tag(T_TABLE) && !v.is_num() {
        Ok(v.handle())
    } else {
        Err(arg_error(i, f, "table", v))
    }
}

fn check_num(lua: &Lua, a: Args, i: usize, f: &str) -> Result<f64> {
    let v = lua.arg(a, i);
    lua.tonumber(v).ok_or_else(|| arg_error(i, f, "number", v))
}

fn opt_num(lua: &Lua, a: Args, i: usize, f: &str, d: f64) -> Result<f64> {
    if lua.arg(a, i).is_nil() {
        Ok(d)
    } else {
        check_num(lua, a, i, f)
    }
}

fn check_any(lua: &Lua, a: Args, i: usize, f: &str) -> Result<Val> {
    if i >= a.len as usize {
        return Err(Error::runtime(format!(
            "bad argument #",
            i + 1,
            " to '",
            f,
            "' (value expected)"
        )));
    }
    Ok(lua.arg(a, i))
}

fn set(lua: &mut Lua, t: u32, name: &str, v: Val) -> Result<()> {
    let k = lua.heap.intern_fixed(name.as_bytes())?;
    lua.heap.table_set(t, Val::str(k), v)
}

pub(super) fn open(lua: &mut Lua) -> Result<()> {
    let g = lua.globals;
    let base: [(&str, NativeFn); 19] = [
        ("assert", assert),
        ("error", error),
        ("getmetatable", getmetatable),
        ("setmetatable", setmetatable),
        ("ipairs", ipairs),
        ("pairs", pairs),
        ("next", next),
        ("pcall", pcall),
        ("xpcall", xpcall),
        ("rawequal", rawequal),
        ("rawget", rawget),
        ("rawset", rawset),
        ("select", select),
        ("tonumber", tonumber),
        ("tostring", tostring),
        ("type", type_),
        ("unpack", unpack),
        ("print", print),
        ("gcinfo", gcinfo),
    ];
    for (n, f) in base {
        set(lua, g, n, Val::native(f))?;
    }
    lua.next_fn = Val::native(next);
    lua.inext_fn = Val::native(inext);
    set(lua, g, "_G", Val::table(g))?;
    let v = lua.heap.intern_fixed(b"Lua 5.1")?;
    set(lua, g, "_VERSION", Val::str(v))?;

    let t = lua.heap.new_table(0, 8)?;
    let table: [(&str, NativeFn); 8] = [
        ("getn", getn),
        ("insert", insert),
        ("remove", remove),
        ("concat", concat),
        ("sort", sort),
        ("maxn", maxn),
        ("foreach", foreach),
        ("foreachi", foreachi),
    ];
    for (n, f) in table {
        set(lua, t, n, Val::native(f))?;
    }
    set(lua, g, "table", Val::table(t))?;

    let m = lua.heap.new_table(0, 32)?;
    let math: [(&str, NativeFn); 26] = [
        ("abs", |l, a| un(l, a, "abs", f64::abs)),
        ("ceil", |l, a| un(l, a, "ceil", |x| x.ceil())),
        ("floor", |l, a| un(l, a, "floor", |x| x.floor())),
        ("sqrt", |l, a| un(l, a, "sqrt", |x| x.sqrt())),
        ("sin", |l, a| un(l, a, "sin", |x| x.sin())),
        ("cos", |l, a| un(l, a, "cos", |x| x.cos())),
        ("tan", |l, a| un(l, a, "tan", |x| x.tan())),
        ("asin", |l, a| un(l, a, "asin", |x| x.asin())),
        ("acos", |l, a| un(l, a, "acos", |x| x.acos())),
        ("atan", |l, a| un(l, a, "atan", |x| x.atan())),
        ("exp", |l, a| un(l, a, "exp", |x| x.exp())),
        ("log", |l, a| un(l, a, "log", |x| x.ln())),
        ("log10", |l, a| un(l, a, "log10", |x| x.log(10.0))),
        ("deg", |l, a| {
            un(l, a, "deg", |x| x * (180.0 / core::f64::consts::PI))
        }),
        ("rad", |l, a| {
            un(l, a, "rad", |x| x * (core::f64::consts::PI / 180.0))
        }),
        ("sinh", |l, a| {
            un(l, a, "sinh", |x| (x.exp() - (-x).exp()) / 2.0)
        }),
        ("cosh", |l, a| {
            un(l, a, "cosh", |x| (x.exp() + (-x).exp()) / 2.0)
        }),
        ("tanh", |l, a| {
            un(l, a, "tanh", |x| {
                let (p, q) = (x.exp(), (-x).exp());
                (p - q) / (p + q)
            })
        }),
        ("atan2", |l, a| bin(l, a, "atan2", |y, x| y.atan2(x))),
        ("pow", |l, a| bin(l, a, "pow", |x, y| x.powf(y))),
        ("fmod", |l, a| {
            bin(l, a, "fmod", |x, y| {
                let r = x - (x / y).trunc() * y;
                if y.is_infinite() && x.is_finite() {
                    x
                } else {
                    r
                }
            })
        }),
        ("modf", modf),
        ("min", min),
        ("max", max),
        ("random", random),
        ("randomseed", randomseed),
    ];
    for (n, f) in math {
        set(lua, m, n, Val::native(f))?;
    }
    set(lua, m, "pi", Val::num(core::f64::consts::PI))?;
    set(lua, m, "huge", Val::num(f64::INFINITY))?;
    set(lua, g, "math", Val::table(m))?;
    Ok(())
}

// ---------------------------------------------------------------- base

fn assert(lua: &mut Lua, a: Args) -> Result<usize> {
    let v = check_any(lua, a, 0, "assert")?;
    if !v.truthy() {
        let m = lua.arg(a, 1);
        let msg = if m.is_nil() {
            "assertion failed!".into()
        } else {
            let mut s = String::new();
            lua.write_plain(m, &mut s);
            s
        };
        return Err(Error::Runtime(msg));
    }
    // The arguments are already in place: return them all.
    let n = a.len as usize;
    lua.top = a.base as usize + n;
    Ok(n)
}

fn error(lua: &mut Lua, a: Args) -> Result<usize> {
    let m = lua.arg(a, 0);
    let level = opt_num(lua, a, 1, "error", 1.0)? as i64;
    let mut s = String::new();
    if m.is_num() || m.is_tag(T_STR) {
        // Level 1 is the function that called `error`: the running Lua frame.
        if level > 0
            && let Some(i) = lua.frames.len().checked_sub(level as usize)
        {
            s = lua.where_at(i);
        }
        lua.write_plain(m, &mut s);
    } else {
        s = format!("(error object is a ", m.type_name(), " value)");
    }
    Err(Error::Lua(s))
}

fn getmetatable(lua: &mut Lua, a: Args) -> Result<usize> {
    let v = check_any(lua, a, 0, "getmetatable")?;
    let Some(mt) = lua.metatable_of(v) else {
        return ret(lua, Val::NIL);
    };
    let p = lua.metamethod(mt, super::Event::Metatable);
    ret(lua, if p.is_nil() { Val::table(mt) } else { p })
}

fn setmetatable(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "setmetatable")?;
    let m = lua.arg(a, 1);
    let mt = if m.is_nil() {
        0
    } else if m.is_tag(T_TABLE) && !m.is_num() {
        m.handle() + 1
    } else {
        return Err(arg_error(1, "setmetatable", "nil or table", m));
    };
    if let Some(old) = lua.metatable_of(Val::table(t))
        && !lua.metamethod(old, super::Event::Metatable).is_nil()
    {
        return Err(Error::runtime("cannot change a protected metatable"));
    }
    lua.heap.table_mut(t).meta = mt;
    ret(lua, Val::table(t))
}

fn next(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "next")?;
    let k = lua.arg(a, 1);
    match lua.heap.table(t).next(k) {
        Ok(Some((k, v))) => {
            lua.push(k)?;
            lua.push(v)?;
            Ok(2)
        }
        Ok(None) => ret(lua, Val::NIL),
        Err(()) => Err(Error::runtime("invalid key to 'next'")),
    }
}

fn pairs(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "pairs")?;
    let f = lua.next_fn;
    lua.push(f)?;
    lua.push(Val::table(t))?;
    lua.push(Val::NIL)?;
    Ok(3)
}

fn inext(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "ipairs")?;
    let i = check_num(lua, a, 1, "ipairs")? + 1.0;
    let v = lua.heap.table(t).get_num(i);
    if v.is_nil() {
        return Ok(0);
    }
    lua.push(Val::num(i))?;
    lua.push(v)?;
    Ok(2)
}

fn ipairs(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "ipairs")?;
    let f = lua.inext_fn;
    lua.push(f)?;
    lua.push(Val::table(t))?;
    lua.push(Val::num(0.0))?;
    Ok(3)
}

fn pcall(lua: &mut Lua, a: Args) -> Result<usize> {
    check_any(lua, a, 0, "pcall")?;
    let n = a.len as usize;
    let at = lua.top;
    if at + n + 2 >= lua.stack.len() {
        return Err(Error::runtime("stack overflow"));
    }
    lua.stack[at] = Val::TRUE;
    lua.stack
        .copy_within(a.base as usize..a.base as usize + n, at + 1);
    lua.top = at + 1 + n;
    match lua.call_at(at + 1, n - 1) {
        Ok(r) => {
            lua.top = at + 1 + r;
            Ok(r + 1)
        }
        Err(e) => {
            lua.top = at;
            lua.push(Val::FALSE)?;
            let s = lua.heap.intern(e.to_string().as_bytes())?;
            lua.push(Val::str(s))?;
            Ok(2)
        }
    }
}

fn xpcall(lua: &mut Lua, a: Args) -> Result<usize> {
    let f = check_any(lua, a, 0, "xpcall")?;
    let h = lua.arg(a, 1);
    let at = lua.top;
    // `top` follows the arguments, which a call with many of them puts near the end of the stack.
    if at + 2 >= lua.stack.len() {
        return Err(Error::runtime("stack overflow"));
    }
    lua.stack[at] = Val::TRUE;
    lua.stack[at + 1] = f;
    lua.top = at + 2;
    match lua.call_at(at + 1, 0) {
        Ok(r) => {
            lua.top = at + 1 + r;
            Ok(r + 1)
        }
        Err(e) => {
            lua.top = at;
            let s = lua.heap.intern(e.to_string().as_bytes())?;
            let r = lua.call1(h, &[Val::str(s)])?;
            lua.push(Val::FALSE)?;
            lua.push(r)?;
            Ok(2)
        }
    }
}

fn rawequal(lua: &mut Lua, a: Args) -> Result<usize> {
    let x = check_any(lua, a, 0, "rawequal")?;
    let y = check_any(lua, a, 1, "rawequal")?;
    ret(lua, Val::bool(x.raw_eq(y)))
}

fn rawget(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "rawget")?;
    let k = check_any(lua, a, 1, "rawget")?;
    let v = lua.heap.table(t).get(k);
    ret(lua, v)
}

fn rawset(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "rawset")?;
    let k = check_any(lua, a, 1, "rawset")?;
    let v = check_any(lua, a, 2, "rawset")?;
    lua.rawset(t, k, v)?;
    ret(lua, Val::table(t))
}

fn select(lua: &mut Lua, a: Args) -> Result<usize> {
    let n = a.len as i64;
    let s = lua.arg(a, 0);
    if s.is_tag(T_STR) && lua.heap.str(s.handle()) == b"#" {
        return ret(lua, Val::num((n - 1) as f64));
    }
    let mut i = check_num(lua, a, 0, "select")? as i64;
    if i < 0 {
        i += n;
    } else if i > n {
        i = n;
    }
    if i < 1 {
        return Err(Error::runtime(
            "bad argument #1 to 'select' (index out of range)",
        ));
    }
    // The selected arguments are already in place at the end of the argument list.
    lua.top = a.base as usize + n as usize;
    Ok((n - i) as usize)
}

fn tonumber(lua: &mut Lua, a: Args) -> Result<usize> {
    let base = opt_num(lua, a, 1, "tonumber", 10.0)? as u32;
    let v = check_any(lua, a, 0, "tonumber")?;
    if base == 10 {
        let n = lua.tonumber(v);
        return ret(lua, n.map_or(Val::NIL, Val::num));
    }
    if !(2..=36).contains(&base) {
        return Err(Error::runtime(
            "bad argument #2 to 'tonumber' (base out of range)",
        ));
    }
    let mut buf = anvil_platform::fmt::StrBuf::new();
    let bytes: &[u8] = if v.is_tag(T_STR) {
        lua.heap.str(v.handle())
    } else if v.is_num() {
        super::num::fmt_num(v.as_num(), &mut buf);
        buf.as_bytes()
    } else {
        return Err(arg_error(0, "tonumber", "string", v));
    };
    let t = bytes.trim_ascii();
    let r = anvil_platform::parse::radix_u64(t, base);
    ret(lua, r.map_or(Val::NIL, |n| Val::num(n as f64)))
}

fn tostring(lua: &mut Lua, a: Args) -> Result<usize> {
    let v = check_any(lua, a, 0, "tostring")?;
    let s = lua.tostring(v)?;
    ret(lua, s)
}

fn type_(lua: &mut Lua, a: Args) -> Result<usize> {
    let v = check_any(lua, a, 0, "type")?;
    let s = lua.type_names[v.type_index()];
    ret(lua, Val::str(s))
}

fn unpack(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "unpack")?;
    let i = opt_num(lua, a, 1, "unpack", 1.0)? as i64;
    let e = if lua.arg(a, 2).is_nil() {
        lua.heap.table(t).len() as i64
    } else {
        check_num(lua, a, 2, "unpack")? as i64
    };
    if i > e {
        return Ok(0);
    }
    let n = (e - i + 1) as usize;
    if lua.top + n + super::EXTRA >= lua.stack.len() {
        return Err(Error::runtime("too many results to unpack"));
    }
    for k in i..=e {
        let v = lua.heap.table(t).get_num(k as f64);
        lua.push(v)?;
    }
    Ok(n)
}

/// The default `print` writes nothing (the game has no console); the host replaces it.
fn print(_: &mut Lua, _: Args) -> Result<usize> {
    Ok(0)
}

fn gcinfo(lua: &mut Lua, _: Args) -> Result<usize> {
    let kb = (lua.heap.mem.used / 1024) as f64;
    ret(lua, Val::num(kb))
}

// ---------------------------------------------------------------- table

fn getn(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "getn")?;
    let n = lua.heap.table(t).len();
    ret(lua, Val::num(n as f64))
}

fn insert(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "insert")?;
    let mut e = lua.heap.table(t).len() as i64 + 1;
    let (pos, v) = match a.len {
        2 => (e, lua.arg(a, 1)),
        3 => {
            let pos = check_num(lua, a, 1, "insert")? as i64;
            if pos > e {
                e = pos;
            }
            for i in (pos + 1..=e).rev() {
                let x = lua.heap.table(t).get_num((i - 1) as f64);
                lua.rawset(t, Val::num(i as f64), x)?;
            }
            (pos, lua.arg(a, 2))
        }
        _ => return Err(Error::runtime("wrong number of arguments to 'insert'")),
    };
    lua.rawset(t, Val::num(pos as f64), v)?;
    Ok(0)
}

fn remove(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "remove")?;
    let e = lua.heap.table(t).len() as i64;
    let pos = opt_num(lua, a, 1, "remove", e as f64)? as i64;
    if e == 0 {
        return Ok(0);
    }
    let v = lua.heap.table(t).get_num(pos as f64);
    for i in pos..e {
        let x = lua.heap.table(t).get_num((i + 1) as f64);
        lua.rawset(t, Val::num(i as f64), x)?;
    }
    lua.rawset(t, Val::num(e as f64), Val::NIL)?;
    ret(lua, v)
}

fn concat(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "concat")?;
    let mut out = core::mem::take(&mut lua.concat_buf);
    out.clear();
    let sep = lua.arg(a, 1);
    let sep_num;
    let sep: &[u8] = if sep.is_nil() {
        &[]
    } else if sep.is_tag(T_STR) {
        lua.heap.str(sep.handle())
    } else if sep.is_num() {
        sep_num = {
            let mut s = anvil_platform::fmt::StrBuf::new();
            super::num::fmt_num(sep.as_num(), &mut s);
            s
        };
        sep_num.as_bytes()
    } else {
        return Err(arg_error(1, "concat", "string", sep));
    };
    let i = opt_num(lua, a, 2, "concat", 1.0)? as i64;
    let e = if lua.arg(a, 3).is_nil() {
        lua.heap.table(t).len() as i64
    } else {
        check_num(lua, a, 3, "concat")? as i64
    };
    let mut num = anvil_platform::fmt::StrBuf::new();
    for k in i..=e {
        let v = lua.heap.table(t).get_num(k as f64);
        if v.is_tag(T_STR) {
            out.extend_from_slice(lua.heap.str(v.handle()));
        } else if v.is_num() {
            num.clear();
            super::num::fmt_num(v.as_num(), &mut num);
            out.extend_from_slice(num.as_bytes());
        } else {
            return Err(Error::runtime(format!(
                "invalid value (at index ",
                k, ") in table for 'concat'"
            )));
        }
        if k != e {
            out.extend_from_slice(sep);
        }
    }
    let s = lua.heap.intern(&out);
    lua.concat_buf = out;
    ret(lua, Val::str(s?))
}

fn maxn(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "maxn")?;
    let mut max = 0.0f64;
    let mut k = Val::NIL;
    while let Ok(Some((key, _))) = lua.heap.table(t).next(k) {
        if let Some(n) = key.get_num()
            && n > max
        {
            max = n;
        }
        k = key;
    }
    ret(lua, Val::num(max))
}

fn foreach(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "foreach")?;
    let f = lua.arg(a, 1);
    let mut k = Val::NIL;
    while let Ok(Some((key, v))) = lua.heap.table(t).next(k) {
        let r = lua.call1(f, &[key, v])?;
        if !r.is_nil() {
            return ret(lua, r);
        }
        k = key;
    }
    Ok(0)
}

fn foreachi(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "foreachi")?;
    let f = lua.arg(a, 1);
    let n = lua.heap.table(t).len();
    for i in 1..=n {
        let v = lua.heap.table(t).get_num(i as f64);
        let r = lua.call1(f, &[Val::num(i as f64), v])?;
        if !r.is_nil() {
            return ret(lua, r);
        }
    }
    Ok(0)
}

fn sort(lua: &mut Lua, a: Args) -> Result<usize> {
    let t = check_table(lua, a, 0, "sort")?;
    let n = lua.heap.table(t).len() as i64;
    let comp = lua.arg(a, 1);
    if !comp.is_nil() && (comp.is_num() || !matches!(comp.tag(), T_FUNC | T_NATIVE)) {
        return Err(arg_error(1, "sort", "function", comp));
    }
    auxsort(lua, t, comp, 1, n)?;
    Ok(0)
}

fn sort_lt(lua: &mut Lua, comp: Val, x: Val, y: Val) -> Result<bool> {
    if comp.is_nil() {
        lua.less(x, y)
    } else {
        Ok(lua.call1(comp, &[x, y])?.truthy())
    }
}

/// Lua 5.1's `auxsort` (median of three, then partition; recurse into the smaller half).
fn auxsort(lua: &mut Lua, t: u32, comp: Val, mut l: i64, mut u: i64) -> Result<()> {
    let get = |lua: &Lua, i: i64| lua.heap.table(t).get_num(i as f64);
    let put = |lua: &mut Lua, i: i64, v: Val| lua.rawset(t, Val::num(i as f64), v);
    while l < u {
        let (al, au) = (get(lua, l), get(lua, u));
        if sort_lt(lua, comp, au, al)? {
            put(lua, l, au)?;
            put(lua, u, al)?;
        }
        if u - l == 1 {
            break;
        }
        let mut i = (l + u) / 2;
        let (ai, al) = (get(lua, i), get(lua, l));
        if sort_lt(lua, comp, ai, al)? {
            put(lua, i, al)?;
            put(lua, l, ai)?;
        } else {
            let au = get(lua, u);
            if sort_lt(lua, comp, au, ai)? {
                put(lua, i, au)?;
                put(lua, u, ai)?;
            }
        }
        if u - l == 2 {
            break;
        }
        let p = get(lua, i);
        let au1 = get(lua, u - 1);
        put(lua, i, au1)?;
        put(lua, u - 1, p)?;
        i = l;
        let mut j = u - 1;
        loop {
            loop {
                i += 1;
                let ai = get(lua, i);
                if !sort_lt(lua, comp, ai, p)? {
                    break;
                }
                if i > u {
                    return Err(Error::runtime("invalid order function for sorting"));
                }
            }
            loop {
                j -= 1;
                let aj = get(lua, j);
                if !sort_lt(lua, comp, p, aj)? {
                    break;
                }
                if j < l {
                    return Err(Error::runtime("invalid order function for sorting"));
                }
            }
            if j < i {
                break;
            }
            let (ai, aj) = (get(lua, i), get(lua, j));
            put(lua, i, aj)?;
            put(lua, j, ai)?;
        }
        let (au1, ai) = (get(lua, u - 1), get(lua, i));
        put(lua, u - 1, ai)?;
        put(lua, i, au1)?;
        let j;
        if i - l < u - i {
            j = l;
            i -= 1;
            l = i + 2;
        } else {
            j = i + 1;
            i = u;
            u = j - 2;
        }
        auxsort(lua, t, comp, j, i)?;
    }
    Ok(())
}

// ---------------------------------------------------------------- math

fn un(lua: &mut Lua, a: Args, name: &str, f: fn(f64) -> f64) -> Result<usize> {
    let x = check_num(lua, a, 0, name)?;
    ret(lua, Val::num(f(x)))
}

fn bin(lua: &mut Lua, a: Args, name: &str, f: fn(f64, f64) -> f64) -> Result<usize> {
    let x = check_num(lua, a, 0, name)?;
    let y = check_num(lua, a, 1, name)?;
    ret(lua, Val::num(f(x, y)))
}

fn modf(lua: &mut Lua, a: Args) -> Result<usize> {
    let x = check_num(lua, a, 0, "modf")?;
    let i = x.trunc();
    lua.push(Val::num(i))?;
    lua.push(Val::num(if x.is_infinite() { 0.0 } else { x - i }))?;
    Ok(2)
}

fn min(lua: &mut Lua, a: Args) -> Result<usize> {
    let mut m = check_num(lua, a, 0, "min")?;
    for i in 1..a.len as usize {
        let x = check_num(lua, a, i, "min")?;
        if x < m {
            m = x;
        }
    }
    ret(lua, Val::num(m))
}

fn max(lua: &mut Lua, a: Args) -> Result<usize> {
    let mut m = check_num(lua, a, 0, "max")?;
    for i in 1..a.len as usize {
        let x = check_num(lua, a, i, "max")?;
        if x > m {
            m = x;
        }
    }
    ret(lua, Val::num(m))
}

fn random(lua: &mut Lua, a: Args) -> Result<usize> {
    let r = lua.rng.next() as f64 / 2_147_483_647.0;
    let (lo, hi) = match a.len {
        0 => return ret(lua, Val::num(r)),
        1 => (1.0, check_num(lua, a, 0, "random")?),
        2 => (
            check_num(lua, a, 0, "random")?,
            check_num(lua, a, 1, "random")?,
        ),
        _ => return Err(Error::runtime("wrong number of arguments")),
    };
    let (lo, hi) = (lo.floor(), hi.floor());
    if lo > hi {
        let i = if a.len == 1 { 1 } else { 2 };
        return Err(Error::runtime(format!(
            "bad argument #",
            i, " to 'random' (interval is empty)"
        )));
    }
    ret(lua, Val::num((r * (hi - lo + 1.0)).floor() + lo))
}

fn randomseed(lua: &mut Lua, a: Args) -> Result<usize> {
    let s = check_num(lua, a, 0, "randomseed")? as i64;
    let s = s.rem_euclid(0x7FFF_FFFF) as u32;
    lua.rng = gd_rules::Rng(s.max(1));
    Ok(0)
}
