//! The interpreter: calls, the dispatch loop, metamethod slow paths and runtime errors.
//!
//! Frames: a Lua call puts the function at `func`, its arguments above it; a fixed-parameter function's registers
//! start at `func + 1`, a vararg function copies its parameters above the actual arguments, leaving the extra ones
//! (its varargs) just below `base`. Results are copied down to `func`. A native call runs with `top` just above its
//! arguments and pushes its results there.
//!
//! The loop caches the running frame's code, constants, upvalue list and register base as raw pointers: code and
//! constants are boxed slices of immortal prototypes, the upvalue list a boxed slice of the (live) closure, and the
//! stack never moves. Anything that may call out or raise first saves `pc` (and sets `top` to the frame's top, so a
//! nested call starts above the registers).
#![allow(
    clippy::multiple_unsafe_ops_per_block,
    reason = "the dispatch loop reads registers, code and arena slots through raw pointers in one step each"
)]
use super::heap::{CLOSED, Proto};
use super::op::{self, Op};
use super::value::{T_FUNC, T_NATIVE, T_NIL, T_OBJ, T_STR, T_TABLE, Val};
use super::{Args, EXTRA, Error, Event, Frame, Lua, MAX_DEPTH, MAX_FRAMES, Result, STACK_SIZE};
use crate::prelude::*;
use anvil_platform::text;

/// The type tag of `v` with numbers as 0.
#[inline(always)]
fn kind(v: Val) -> u16 {
    if v.is_num() { 0 } else { v.tag() }
}

#[inline(always)]
fn arith_num(e: Event, x: f64, y: f64) -> f64 {
    match e {
        Event::Add => x + y,
        Event::Sub => x - y,
        Event::Mul => x * y,
        Event::Div => x / y,
        Event::Mod => x - (x / y).floor() * y,
        _ => x.powf(y),
    }
}

impl Lua {
    #[inline(always)]
    fn proto_of(&self, cl: u32) -> &Proto {
        // SAFETY: frames and function values hold live closures, whose prototypes are immortal.
        unsafe {
            let c = self.heap.closures.get_unchecked(cl as usize);
            self.heap.protos.get_unchecked(c.proto as usize)
        }
    }

    /// Calls `stack[fslot]` with the `nargs` values above it from Rust; all results end up at `fslot..top`.
    pub(crate) fn call_at(&mut self, fslot: usize, nargs: usize) -> Result<usize> {
        if self.depth >= MAX_DEPTH {
            self.top = fslot;
            return Err(Error::Lua("C stack overflow".into()));
        }
        match self.precall(fslot, nargs, -1) {
            Ok(true) => {
                self.frames.last_mut().unwrap().entry = true;
                self.depth += 1;
                let r = self.run();
                self.depth -= 1;
                if let Err(e) = r {
                    self.unwind();
                    return Err(e);
                }
            }
            Ok(false) => {}
            Err(e) => {
                self.top = fslot;
                return Err(e);
            }
        }
        Ok(self.top - fslot)
    }

    /// Pops the frames of the failed Rust entry, closing their upvalues.
    #[cold]
    fn unwind(&mut self) {
        let i = self.frames.iter().rposition(|f| f.entry).unwrap();
        let func = self.frames[i].func as usize;
        self.close_upvals(func);
        self.frames.truncate(i);
        self.top = func;
    }

    /// `f(args)`'s first result, called from Rust or a slow path (above `top`).
    pub(crate) fn call1(&mut self, f: Val, args: &[Val]) -> Result<Val> {
        let fslot = self.top;
        if fslot + args.len() + 1 + EXTRA > STACK_SIZE {
            return Err(self.err_here("stack overflow"));
        }
        self.stack[fslot] = f;
        self.stack[fslot + 1..fslot + 1 + args.len()].copy_from_slice(args);
        let n = self.call_at(fslot, args.len())?;
        let r = if n > 0 { self.stack[fslot] } else { Val::NIL };
        self.top = fslot;
        Ok(r)
    }

    /// Starts calling `stack[fslot]` with `nargs` arguments, wanting `nres` results (-1: all). `Ok(true)`: a Lua
    /// frame was pushed for the caller to run; `Ok(false)`: a native ran and its results are in place.
    pub(crate) fn precall(&mut self, fslot: usize, mut nargs: usize, nres: i32) -> Result<bool> {
        loop {
            let f = self.stack[fslot];
            match kind(f) {
                T_FUNC => {
                    self.enter_lua(fslot, nargs, nres, f.handle())?;
                    return Ok(true);
                }
                T_NATIVE => {
                    self.top = fslot + 1 + nargs;
                    let args = Args {
                        base: fslot as u32 + 1,
                        len: nargs as u32,
                    };
                    let n = match (f.as_native())(self, args) {
                        Ok(n) => n,
                        Err(e) => return Err(self.locate(e)),
                    };
                    let src = self.top - n;
                    if nres < 0 {
                        self.stack.copy_within(src..src + n, fslot);
                        self.top = fslot + n;
                    } else {
                        for i in 0..nres as usize {
                            self.stack[fslot + i] =
                                if i < n { self.stack[src + i] } else { Val::NIL };
                        }
                    }
                    return Ok(false);
                }
                _ => {
                    let mm = self.mm_of(f, Event::Call);
                    if !matches!(kind(mm), T_FUNC | T_NATIVE) {
                        return Err(self.call_error(fslot, f));
                    }
                    if fslot + nargs + 2 + EXTRA > STACK_SIZE {
                        return Err(self.err_here("stack overflow"));
                    }
                    self.stack.copy_within(fslot..fslot + 1 + nargs, fslot + 1);
                    self.stack[fslot] = mm;
                    nargs += 1;
                }
            }
        }
    }

    /// Pushes the frame of Lua closure `cl` at `fslot` (the Lua-function part of [`Lua::precall`]).
    #[inline(always)]
    pub(crate) fn enter_lua(
        &mut self,
        fslot: usize,
        nargs: usize,
        nres: i32,
        cl: u32,
    ) -> Result<()> {
        if self.budget == 0 {
            return Err(self.budget_error());
        }
        self.budget -= 1;
        // SAFETY: `cl` is a live closure (it is being called).
        let c = unsafe { self.heap.closures.get_unchecked(cl as usize) };
        let (np, vararg, nregs) = (c.nparams as usize, c.vararg, c.nregs as usize);
        let (code, k, upv) = (c.code, c.k, c.upvals.as_ptr());
        let mut base = fslot + 1;
        let nf = self.frames.len();
        if nf == self.frames.capacity() || base + nargs.max(np) * 2 + nregs + EXTRA > STACK_SIZE {
            if nf >= MAX_FRAMES || base + nargs.max(np) * 2 + nregs + EXTRA > STACK_SIZE {
                return Err(self.stack_overflow());
            }
            // Never past MAX_FRAMES, so `len == capacity` is the only frame-count check on the fast path.
            self.frames.reserve_exact(nf.max(16).min(MAX_FRAMES - nf));
        }
        // SAFETY: checked above: the parameters, a vararg copy and the registers fit the stack.
        unsafe {
            let sp = self.stack.as_mut_ptr();
            for x in nargs..np {
                *sp.add(base + x) = Val::NIL;
            }
            let mut nvar = 0;
            if vararg {
                let n = nargs.max(np);
                nvar = n - np;
                let nb = base + n;
                core::ptr::copy(sp.add(base), sp.add(nb), np);
                base = nb;
            }
            self.frames.push(Frame {
                cl,
                func: fslot as u32,
                base: base as u32,
                pc: 0,
                nres,
                nvar: nvar as u32,
                entry: false,
                code,
                k,
                upv,
                nregs: nregs as u32,
            });
        }
        Ok(())
    }

    /// Replaces running frame `fi` with a call of Lua closure `cl` at `fslot` (`TAILCALL`).
    #[inline(never)]
    fn tail_call(&mut self, fi: usize, fslot: usize, nargs: usize, cl: u32) -> Result<()> {
        // SAFETY: frame `fi` is the running one.
        let fr = unsafe { *self.frames.get_unchecked(fi) };
        let fbase = fr.base as usize;
        if let Some(&u) = self.open.last()
            && self.heap.upvals[u as usize].slot as usize >= fbase
        {
            self.close_upvals(fbase);
        }
        let func = fr.func as usize;
        // SAFETY: the callee and its arguments move down (`func < fslot`) inside the stack.
        unsafe {
            let sp = self.stack.as_mut_ptr();
            core::ptr::copy(sp.add(fslot), sp.add(func), 1 + nargs);
            self.frames.set_len(fi);
        }
        if let Err(e) = self.enter_lua(func, nargs, fr.nres, cl) {
            // Back on the frame stack, so the error unwinds to the right entry.
            self.frames.push(fr);
            return Err(e);
        }
        // SAFETY: `enter_lua` pushed frame `fi`.
        unsafe { self.frames.get_unchecked_mut(fi).entry = fr.entry };
        Ok(())
    }

    #[cold]
    fn stack_overflow(&self) -> Error {
        self.err_here("stack overflow")
    }

    #[cold]
    fn call_error(&self, fslot: usize, f: Val) -> Error {
        let reg = self.frames.last().and_then(|fr| {
            let p = self.proto_of(fr.cl);
            (fslot >= fr.base as usize && fslot < fr.base as usize + p.nregs as usize)
                .then(|| fslot - fr.base as usize)
        });
        self.type_error("call", f, reg)
    }

    #[inline]
    pub(crate) fn close_upvals(&mut self, level: usize) {
        while let Some(&u) = self.open.last() {
            let uv = &mut self.heap.upvals[u as usize];
            if (uv.slot as usize) < level {
                break;
            }
            uv.v = self.stack[uv.slot as usize];
            uv.slot = CLOSED;
            self.open.pop();
        }
    }

    fn find_upval(&mut self, slot: usize) -> Result<u32> {
        let mut i = self.open.len();
        while i > 0 {
            let u = self.open[i - 1];
            let s = self.heap.upvals[u as usize].slot as usize;
            if s == slot {
                return Ok(u);
            }
            if s < slot {
                break;
            }
            i -= 1;
        }
        let u = self.heap.new_upval(slot as u32)?;
        self.open.insert(i, u);
        Ok(u)
    }

    // ---- errors ----

    /// "chunk:line: " of the running Lua frame (empty without one).
    pub(crate) fn where_(&self) -> String {
        match self.frames.len() {
            0 => String::new(),
            n => self.where_at(n - 1),
        }
    }

    /// "chunk:line: " of frame `i`.
    pub(crate) fn where_at(&self, i: usize) -> String {
        let fr = &self.frames[i];
        let p = self.proto_of(fr.cl);
        let pc = (fr.pc as usize)
            .saturating_sub(1)
            .min(p.lines.len().saturating_sub(1));
        let line = p.lines.get(pc).copied().unwrap_or(0);
        let mut s = chunk_id(self.heap.str(p.source));
        s.push_str(&text!(":", line, ": "));
        s
    }

    #[cold]
    pub(crate) fn err_here(&self, msg: &str) -> Error {
        let mut s = self.where_();
        s.push_str(msg);
        Error::Lua(s)
    }

    /// A native's error gets the calling Lua position.
    #[cold]
    fn locate(&self, e: Error) -> Error {
        match e {
            Error::Runtime(m) => self.err_here(&m),
            e => e,
        }
    }

    #[cold]
    fn budget_error(&self) -> Error {
        Error::Lua("Lua instruction budget exceeded".into())
    }

    /// "attempt to `<what> <variable>` (a `<type>` value)", the variable named from register `reg` if known.
    #[cold]
    pub(crate) fn type_error(&self, what: &str, v: Val, reg: Option<usize>) -> Error {
        let ty = v.type_name();
        let msg = match reg.and_then(|r| self.describe(r)) {
            Some((kind, name)) => format!(
                "attempt to ",
                what, " ", kind, " '", name, "' (a ", ty, " value)"
            ),
            None => format!("attempt to ", what, " a ", ty, " value"),
        };
        self.err_here(&msg)
    }

    #[cold]
    fn order_error(&self, x: Val, y: Val) -> Error {
        let (a, b) = (x.type_name(), y.type_name());
        if a == b {
            self.err_here(&text!("attempt to compare two ", a, " values"))
        } else {
            self.err_here(&text!("attempt to compare ", a, " with ", b))
        }
    }

    /// The kind and name of the variable register `reg` of the running frame held at its current instruction.
    fn describe(&self, reg: usize) -> Option<(&'static str, String)> {
        let fr = self.frames.last()?;
        let p = self.proto_of(fr.cl);
        let pc = (fr.pc as usize).checked_sub(1)?;
        let name = |h: u32| String::from_utf8_lossy(self.heap.str(h)).into_owned();
        for lv in p.locvars.iter() {
            if lv.reg as usize == reg && lv.start as usize <= pc && pc < lv.end as usize {
                return Some(("local", name(lv.name)));
            }
        }
        let mut setter = None;
        let mut i = 0;
        while i < pc {
            let ins = p.code[i];
            let a = op::a(ins);
            let sets = match op::op(ins) {
                Op::SETLIST => {
                    i += 2;
                    continue;
                }
                Op::MOVE
                | Op::LOADK
                | Op::LOADI
                | Op::LOADBOOL
                | Op::GETUPVAL
                | Op::GETGLOBAL
                | Op::GETTABLE
                | Op::GETFIELD
                | Op::NEWTABLE
                | Op::ADD
                | Op::SUB
                | Op::MUL
                | Op::DIV
                | Op::MOD
                | Op::POW
                | Op::ADDK
                | Op::SUBK
                | Op::MULK
                | Op::DIVK
                | Op::MODK
                | Op::POWK
                | Op::KADD
                | Op::KSUB
                | Op::KMUL
                | Op::KDIV
                | Op::KMOD
                | Op::KPOW
                | Op::UNM
                | Op::NOT
                | Op::LEN
                | Op::CONCAT
                | Op::CLOSURE => a == reg,
                Op::SELF => a == reg || a + 1 == reg,
                Op::LOADNIL => (a..=a + op::b(ins)).contains(&reg),
                Op::CALL | Op::VARARG | Op::TAILCALL => reg >= a,
                Op::TFORCALL => reg >= a + 3,
                Op::FORPREP | Op::FORLOOP => (a..a + 4).contains(&reg),
                _ => false,
            };
            if sets {
                setter = Some(ins);
            }
            i += 1;
        }
        let ins = setter?;
        match op::op(ins) {
            Op::GETGLOBAL => Some(("global", name(p.k[op::bx(ins)].handle()))),
            Op::GETFIELD => Some(("field", name(p.k[op::c(ins)].handle()))),
            Op::GETUPVAL => Some(("upvalue", name(*p.upnames.get(op::b(ins))?))),
            Op::SELF if op::a(ins) == reg => Some(("method", name(p.k[op::c(ins)].handle()))),
            _ => None,
        }
    }

    // ---- slow paths ----

    /// `t[k]` for a table whose own slot missed, from its metatable `mt` on, through `__index` tables (classes);
    /// `None` where the chain reaches a function `__index` or is too long: [`Lua::index`] takes over.
    #[inline(never)]
    fn index_tables(&mut self, mut mt: u32, k: Val) -> Option<Val> {
        for _ in 0..100 {
            let mm = self.metamethod(mt, Event::Index);
            match kind(mm) {
                T_NIL => return Some(Val::NIL),
                T_TABLE => {
                    let t = self.heap.table(mm.handle());
                    let v = t.get(k);
                    if !v.is_nil() || t.meta == 0 {
                        return Some(v);
                    }
                    mt = t.meta - 1;
                }
                _ => return None,
            }
        }
        None
    }

    /// `o[k]` with `__index`.
    pub(crate) fn index(&mut self, mut o: Val, k: Val) -> Result<Val> {
        for _ in 0..100 {
            match kind(o) {
                T_TABLE => {
                    let t = self.heap.table(o.handle());
                    let v = t.get(k);
                    if !v.is_nil() || t.meta == 0 {
                        return Ok(v);
                    }
                    let mm = self.metamethod(t.meta - 1, Event::Index);
                    match kind(mm) {
                        T_NIL => return Ok(Val::NIL),
                        T_FUNC | T_NATIVE => return self.call1(mm, &[o, k]),
                        _ => o = mm,
                    }
                }
                T_OBJ if self.obj_methods != u32::MAX => {
                    return Ok(self.heap.table(self.obj_methods).get(k));
                }
                _ => return Err(self.type_error("index", o, None)),
            }
        }
        Err(self.err_here("loop in gettable"))
    }

    /// `rawset(t, k, v)`'s checks and store.
    #[inline]
    pub(crate) fn rawset(&mut self, h: u32, k: Val, v: Val) -> Result<()> {
        if k.is_nil() {
            return Err(self.err_here("table index is nil"));
        }
        if k.is_num() && k.as_num().is_nan() {
            return Err(self.err_here("table index is NaN"));
        }
        self.heap.table_set(h, k, v)
    }

    /// `o[k] = v` with `__newindex`.
    pub(crate) fn setindex(&mut self, mut o: Val, k: Val, v: Val) -> Result<()> {
        for _ in 0..100 {
            if kind(o) != T_TABLE {
                return Err(self.type_error("index", o, None));
            }
            let h = o.handle();
            let t = self.heap.table(h);
            if t.meta == 0 || !t.get(k).is_nil() {
                return self.rawset(h, k, v);
            }
            let mm = self.metamethod(t.meta - 1, Event::NewIndex);
            match kind(mm) {
                T_NIL => return self.rawset(h, k, v),
                T_FUNC | T_NATIVE => {
                    let fslot = self.top;
                    // A native may run with `top` near the end (a call with many arguments).
                    if fslot + 4 + EXTRA > STACK_SIZE {
                        return Err(self.err_here("stack overflow"));
                    }
                    self.stack[fslot..fslot + 4].copy_from_slice(&[mm, o, k, v]);
                    self.call_at(fslot, 3)?;
                    self.top = fslot;
                    return Ok(());
                }
                _ => o = mm,
            }
        }
        Err(self.err_here("loop in settable"))
    }

    /// Arithmetic beyond two numbers: string coercion, then the metamethod. `None`: neither applies.
    pub(crate) fn arith(&mut self, e: Event, x: Val, y: Val) -> Result<Option<Val>> {
        if let (Some(a), Some(b)) = (self.tonumber(x), self.tonumber(y)) {
            return Ok(Some(Val::num(arith_num(e, a, b))));
        }
        let mut mm = self.mm_of(x, e);
        if mm.is_nil() {
            mm = self.mm_of(y, e);
        }
        if mm.is_nil() {
            return Ok(None);
        }
        self.call1(mm, &[x, y]).map(Some)
    }

    /// A number, or a string that reads as one.
    pub(crate) fn tonumber(&self, v: Val) -> Option<f64> {
        if let Some(n) = v.get_num() {
            return Some(n);
        }
        if v.is_tag(T_STR) {
            return super::num::parse_num(self.heap.str(v.handle()));
        }
        None
    }

    /// The metamethod both operands share for a comparison (Lua 5.1's `get_compTM`).
    fn comp_mm(&mut self, x: Val, y: Val, e: Event) -> Val {
        let (Some(m1), Some(m2)) = (self.metatable_of(x), self.metatable_of(y)) else {
            return Val::NIL;
        };
        let mm1 = self.metamethod(m1, e);
        if mm1.is_nil() || m1 == m2 {
            return mm1;
        }
        let mm2 = self.metamethod(m2, e);
        if mm1.raw_eq(mm2) { mm1 } else { Val::NIL }
    }

    /// `x == y` for operands that are not bit-equal and not both numbers.
    pub(crate) fn eq_slow(&mut self, x: Val, y: Val) -> Result<bool> {
        if kind(x) != T_TABLE || kind(y) != T_TABLE {
            return Ok(false);
        }
        let mm = self.comp_mm(x, y, Event::Eq);
        if mm.is_nil() {
            return Ok(false);
        }
        Ok(self.call1(mm, &[x, y])?.truthy())
    }

    pub(crate) fn less(&mut self, x: Val, y: Val) -> Result<bool> {
        if let (Some(a), Some(b)) = (x.get_num(), y.get_num()) {
            return Ok(a < b);
        }
        if x.is_tag(T_STR) && y.is_tag(T_STR) {
            return Ok(self.heap.str(x.handle()) < self.heap.str(y.handle()));
        }
        if kind(x) == kind(y) {
            let mm = self.comp_mm(x, y, Event::Lt);
            if !mm.is_nil() {
                return Ok(self.call1(mm, &[x, y])?.truthy());
            }
        }
        Err(self.order_error(x, y))
    }

    pub(crate) fn less_eq(&mut self, x: Val, y: Val) -> Result<bool> {
        if let (Some(a), Some(b)) = (x.get_num(), y.get_num()) {
            return Ok(a <= b);
        }
        if x.is_tag(T_STR) && y.is_tag(T_STR) {
            return Ok(self.heap.str(x.handle()) <= self.heap.str(y.handle()));
        }
        if kind(x) == kind(y) {
            let mm = self.comp_mm(x, y, Event::Le);
            if !mm.is_nil() {
                return Ok(self.call1(mm, &[x, y])?.truthy());
            }
            let mm = self.comp_mm(y, x, Event::Lt);
            if !mm.is_nil() {
                return Ok(!self.call1(mm, &[y, x])?.truthy());
            }
        }
        Err(self.order_error(x, y))
    }

    /// `R[from] .. ... .. R[to]` of the values `vals` (right associative; `__concat` per pair).
    fn concat(&mut self, vals: &[Val], regs: usize) -> Result<Val> {
        let plain = |v: Val| v.is_num() || v.is_tag(T_STR);
        if vals.iter().all(|&v| plain(v)) {
            let mut s = anvil_platform::fmt::StrBuf::new();
            let mut bytes = core::mem::take(&mut self.concat_buf);
            bytes.clear();
            for &v in vals {
                if v.is_num() {
                    s.clear();
                    super::num::fmt_num(v.as_num(), &mut s);
                    bytes.extend_from_slice(s.as_bytes());
                } else {
                    bytes.extend_from_slice(self.heap.str(v.handle()));
                }
            }
            let r = self.heap.intern(&bytes);
            self.concat_buf = bytes;
            return Ok(Val::str(r?));
        }
        let mut acc = *vals.last().unwrap();
        for (j, &left) in vals.iter().enumerate().rev().skip(1) {
            if plain(left) && plain(acc) {
                acc = self.concat(&[left, acc], regs)?;
                continue;
            }
            let mut mm = self.mm_of(left, Event::Concat);
            if mm.is_nil() {
                mm = self.mm_of(acc, Event::Concat);
            }
            if mm.is_nil() {
                let bad = if plain(left) { acc } else { left };
                let reg = if plain(left) { None } else { Some(regs + j) };
                return Err(self.type_error("concatenate", bad, reg));
            }
            acc = self.call1(mm, &[left, acc])?;
        }
        Ok(acc)
    }

    /// `#v`.
    fn len_of(&mut self, v: Val, reg: usize) -> Result<Val> {
        match kind(v) {
            T_TABLE => Ok(Val::num(self.heap.table(v.handle()).len() as f64)),
            T_STR => Ok(Val::num(self.heap.str(v.handle()).len() as f64)),
            _ => {
                let mm = self.mm_of(v, Event::Len);
                if mm.is_nil() {
                    return Err(self.type_error("get length of", v, Some(reg)));
                }
                self.call1(mm, &[v, v])
            }
        }
    }

    /// `tostring(v)`.
    pub(crate) fn tostring(&mut self, v: Val) -> Result<Val> {
        if v.is_tag(T_STR) {
            return Ok(v);
        }
        let mm = self.mm_of(v, Event::ToString);
        if !mm.is_nil() {
            return self.call1(mm, &[v]);
        }
        if let Some(n) = v.get_num() {
            let mut s = anvil_platform::fmt::StrBuf::new();
            super::num::fmt_num(n, &mut s);
            return Ok(Val::str(self.heap.intern(s.as_bytes())?));
        }
        let mut s = String::new();
        self.write_plain(v, &mut s);
        Ok(Val::str(self.heap.intern(s.as_bytes())?))
    }

    #[cold]
    fn for_error(&mut self, what: &str) -> Error {
        self.err_here(&text!("'for' ", what, " must be a number"))
    }

    // ---- the loop ----

    /// Runs the top frame (an entry frame or one it called) until the entry frame returns.
    #[allow(
        clippy::too_many_lines,
        reason = "one dispatch loop: splitting it costs the cached frame state"
    )]
    pub(crate) fn run(&mut self) -> Result<()> {
        'frame: loop {
            let fi = self.frames.len() - 1;
            // Only what every instruction needs is loaded here; the rest is read from frame `fi` where used.
            let (code, kp, upv, nregs, fbase, mut pc) = {
                // SAFETY: there is a running frame.
                let fr = unsafe { self.frames.get_unchecked(fi) };
                (
                    fr.code,
                    fr.k,
                    fr.upv,
                    fr.nregs as usize,
                    fr.base as usize,
                    fr.pc as usize,
                )
            };
            let ftop = fbase + nregs;
            // SAFETY: `precall` checked the frame's registers fit the stack.
            let base = unsafe { self.stack.as_mut_ptr().add(fbase) };
            macro_rules! fr {
                () => {
                    // SAFETY: frame `fi` is the running one.
                    unsafe { *self.frames.get_unchecked(fi) }
                };
            }

            macro_rules! r {
                ($x:expr) => {
                    // SAFETY: compiled registers are below the frame's `nregs`.
                    *unsafe { &mut *base.add($x) }
                };
            }
            macro_rules! k {
                ($x:expr) => {
                    // SAFETY: compiled constant indices are in range.
                    unsafe { *kp.add($x) }
                };
            }
            macro_rules! save {
                () => {
                    // SAFETY: frame `fi` is the running one.
                    unsafe { self.frames.get_unchecked_mut(fi).pc = pc as u32 };
                    self.top = ftop;
                };
            }
            macro_rules! tick {
                () => {
                    if self.budget == 0 {
                        save!();
                        return Err(self.budget_error());
                    }
                    self.budget -= 1;
                    if self.heap.mem.used >= self.gc_at && self.depth == 1 {
                        save!();
                        self.collect();
                    }
                };
            }
            // The jump word after a compare or test.
            macro_rules! cond_jump {
                ($cond:expr) => {
                    if $cond {
                        // SAFETY: a compare is always followed by its jump word.
                        let j = unsafe { *code.add(pc) };
                        pc = (pc as isize + 1 + op::sj(j)) as usize;
                    } else {
                        pc += 1;
                    }
                };
            }
            macro_rules! arith {
                ($e:expr, $x:expr, $y:expr, $a:expr, $rx:expr, $ry:expr) => {{
                    let (x, y): (Val, Val) = ($x, $y);
                    if x.is_num() && y.is_num() {
                        r!($a) = Val::num(arith_num($e, x.as_num(), y.as_num()));
                    } else {
                        save!();
                        match self.arith($e, x, y)? {
                            Some(v) => r!($a) = v,
                            None => {
                                let (bad, reg) = if self.tonumber(x).is_some() {
                                    (y, $ry)
                                } else {
                                    (x, $rx)
                                };
                                return Err(self.type_error("perform arithmetic on", bad, reg));
                            }
                        }
                    }
                }};
            }

            macro_rules! rr {
                ($e:expr, $i:ident, $a:ident) => {{
                    let (b, c) = (op::b($i), op::c($i));
                    arith!($e, r!(b), r!(c), $a, Some(b), Some(c))
                }};
            }
            macro_rules! rk {
                ($e:expr, $i:ident, $a:ident) => {{
                    let b = op::b($i);
                    arith!($e, r!(b), k!(op::c($i)), $a, Some(b), None)
                }};
            }
            macro_rules! kr {
                ($e:expr, $i:ident, $a:ident) => {{
                    let c = op::c($i);
                    arith!($e, k!(op::b($i)), r!(c), $a, None, Some(c))
                }};
            }

            loop {
                // SAFETY: every function ends in a RETURN; jumps stay inside the code.
                let i = unsafe { *code.add(pc) };
                pc += 1;
                let a = op::a(i);
                match op::op(i) {
                    Op::MOVE => r!(a) = r!(op::b(i)),
                    Op::LOADK => r!(a) = k!(op::bx(i)),
                    Op::LOADI => r!(a) = Val::num(op::sbx(i) as f64),
                    Op::LOADNIL => {
                        for x in a..=a + op::b(i) {
                            r!(x) = Val::NIL;
                        }
                    }
                    Op::LOADBOOL => {
                        r!(a) = Val::bool(op::b(i) != 0);
                        if op::c(i) != 0 {
                            pc += 1;
                        }
                    }
                    Op::GETUPVAL => {
                        // SAFETY: compiled upvalue indices are in range; upvalues of a live closure are live.
                        let uv =
                            unsafe { self.heap.upvals.get_unchecked(*upv.add(op::b(i)) as usize) };
                        r!(a) = if uv.slot == CLOSED {
                            uv.v
                        } else {
                            // SAFETY: an open upvalue's slot is a live stack slot.
                            unsafe { *self.stack.get_unchecked(uv.slot as usize) }
                        };
                    }
                    Op::SETUPVAL => {
                        let v = r!(a);
                        // SAFETY: as GETUPVAL.
                        let uv = unsafe {
                            self.heap
                                .upvals
                                .get_unchecked_mut(*upv.add(op::b(i)) as usize)
                        };
                        if uv.slot == CLOSED {
                            uv.v = v;
                        } else {
                            self.stack[uv.slot as usize] = v;
                        }
                    }
                    Op::GETGLOBAL => {
                        let key = k!(op::bx(i));
                        let g = self.heap.table(self.globals);
                        let v = g.get_bits(key);
                        r!(a) = if v.is_nil() && g.meta != 0 {
                            save!();
                            self.index(Val::table(self.globals), key)?
                        } else {
                            v
                        };
                    }
                    Op::SETGLOBAL => {
                        let key = k!(op::bx(i));
                        let v = r!(a);
                        save!();
                        if self.heap.table(self.globals).meta == 0 {
                            self.heap.table_set(self.globals, key, v)?;
                        } else {
                            self.setindex(Val::table(self.globals), key, v)?;
                        }
                    }
                    Op::GETTABLE | Op::GETFIELD => {
                        let b = op::b(i);
                        let o = r!(b);
                        let key = if op::op(i) == Op::GETFIELD {
                            k!(op::c(i))
                        } else {
                            r!(op::c(i))
                        };
                        let kd = kind(o);
                        if kd == T_TABLE {
                            let t = self.heap.table(o.handle());
                            let v = t.get(key);
                            if !v.is_nil() || t.meta == 0 {
                                r!(a) = v;
                                continue;
                            }
                            let mt = t.meta - 1;
                            if let Some(v) = self.index_tables(mt, key) {
                                r!(a) = v;
                                continue;
                            }
                        } else if kd != T_OBJ {
                            save!();
                            return Err(self.type_error("index", o, Some(b)));
                        }
                        save!();
                        r!(a) = self.index(o, key)?;
                    }
                    Op::SETTABLE | Op::SETFIELD => {
                        let o = r!(a);
                        let key = if op::op(i) == Op::SETFIELD {
                            k!(op::b(i))
                        } else {
                            r!(op::b(i))
                        };
                        let v = r!(op::c(i));
                        save!();
                        if kind(o) == T_TABLE {
                            let h = o.handle();
                            if self.heap.table(h).meta == 0 {
                                self.rawset(h, key, v)?;
                                continue;
                            }
                            self.setindex(o, key, v)?;
                        } else {
                            return Err(self.type_error("index", o, Some(a)));
                        }
                    }
                    Op::NEWTABLE => {
                        save!();
                        r!(a) = Val::table(self.heap.new_table(op::b(i), op::c(i))?);
                    }
                    Op::SELF => {
                        let b = op::b(i);
                        let o = r!(b);
                        let key = k!(op::c(i));
                        r!(a + 1) = o;
                        let kd = kind(o);
                        if kd == T_TABLE {
                            let t = self.heap.table(o.handle());
                            let v = t.get_bits(key);
                            if !v.is_nil() || t.meta == 0 {
                                r!(a) = v;
                                continue;
                            }
                            let mt = t.meta - 1;
                            if let Some(v) = self.index_tables(mt, key) {
                                r!(a) = v;
                                continue;
                            }
                        } else if kd == T_OBJ && self.obj_methods != u32::MAX {
                            r!(a) = self.heap.table(self.obj_methods).get_bits(key);
                            continue;
                        } else {
                            save!();
                            return Err(self.type_error("index", o, Some(b)));
                        }
                        save!();
                        r!(a) = self.index(o, key)?;
                    }
                    // One arm per operator: the operation is a constant, not a second dispatch.
                    Op::ADD => rr!(Event::Add, i, a),
                    Op::SUB => rr!(Event::Sub, i, a),
                    Op::MUL => rr!(Event::Mul, i, a),
                    Op::DIV => rr!(Event::Div, i, a),
                    Op::MOD => rr!(Event::Mod, i, a),
                    Op::POW => rr!(Event::Pow, i, a),
                    Op::ADDK => rk!(Event::Add, i, a),
                    Op::SUBK => rk!(Event::Sub, i, a),
                    Op::MULK => rk!(Event::Mul, i, a),
                    Op::DIVK => rk!(Event::Div, i, a),
                    Op::MODK => rk!(Event::Mod, i, a),
                    Op::POWK => rk!(Event::Pow, i, a),
                    Op::KADD => kr!(Event::Add, i, a),
                    Op::KSUB => kr!(Event::Sub, i, a),
                    Op::KMUL => kr!(Event::Mul, i, a),
                    Op::KDIV => kr!(Event::Div, i, a),
                    Op::KMOD => kr!(Event::Mod, i, a),
                    Op::KPOW => kr!(Event::Pow, i, a),
                    Op::UNM => {
                        let b = op::b(i);
                        let x = r!(b);
                        if x.is_num() {
                            r!(a) = Val::num(-x.as_num());
                        } else {
                            save!();
                            if let Some(n) = self.tonumber(x) {
                                r!(a) = Val::num(-n);
                            } else {
                                let mm = self.mm_of(x, Event::Unm);
                                if mm.is_nil() {
                                    return Err(self.type_error(
                                        "perform arithmetic on",
                                        x,
                                        Some(b),
                                    ));
                                }
                                r!(a) = self.call1(mm, &[x, x])?;
                            }
                        }
                    }
                    Op::NOT => r!(a) = Val::bool(!r!(op::b(i)).truthy()),
                    Op::LEN => {
                        let b = op::b(i);
                        let x = r!(b);
                        if kind(x) == T_TABLE {
                            r!(a) = Val::num(self.heap.table(x.handle()).len() as f64);
                        } else {
                            save!();
                            r!(a) = self.len_of(x, b)?;
                        }
                    }
                    Op::CONCAT => {
                        let (b, c) = (op::b(i), op::c(i));
                        save!();
                        // SAFETY: registers b..=c are in the frame, below `top`; a `__concat` call runs above them.
                        let vals = unsafe { core::slice::from_raw_parts(base.add(b), c - b + 1) };
                        r!(a) = self.concat(vals, b)?;
                    }
                    Op::JMP => pc = (pc as isize + op::sj(i)) as usize,
                    Op::JMPBACK => {
                        tick!();
                        pc = (pc as isize + op::sj(i)) as usize;
                    }
                    Op::EQ | Op::EQK => {
                        let x = r!(op::b(i));
                        let y = if op::op(i) == Op::EQ {
                            r!(op::c(i))
                        } else {
                            k!(op::c(i))
                        };
                        let eq = if x.is_num() && y.is_num() {
                            x.as_num() == y.as_num()
                        } else if x.0 == y.0 {
                            true
                        } else if kind(x) == T_TABLE && kind(y) == T_TABLE {
                            save!();
                            self.eq_slow(x, y)?
                        } else {
                            false
                        };
                        cond_jump!(eq == (a != 0));
                    }
                    Op::LT | Op::LE | Op::LTK | Op::LEK | Op::GTK | Op::GEK => {
                        let o = op::op(i);
                        let x = r!(op::b(i));
                        let y = if matches!(o, Op::LT | Op::LE) {
                            r!(op::c(i))
                        } else {
                            k!(op::c(i))
                        };
                        let res = if x.is_num() && y.is_num() {
                            let (x, y) = (x.as_num(), y.as_num());
                            match o {
                                Op::LT | Op::LTK => x < y,
                                Op::LE | Op::LEK => x <= y,
                                Op::GTK => x > y,
                                _ => x >= y,
                            }
                        } else {
                            save!();
                            match o {
                                Op::LT | Op::LTK => self.less(x, y),
                                Op::LE | Op::LEK => self.less_eq(x, y),
                                Op::GTK => self.less(y, x),
                                _ => self.less_eq(y, x),
                            }?
                        };
                        cond_jump!(res == (a != 0));
                    }
                    Op::TEST => cond_jump!(r!(a).truthy() == (op::b(i) != 0)),
                    Op::CALL => {
                        let b = op::b(i);
                        let fslot = fbase + a;
                        let nargs = if b != 0 { b - 1 } else { self.top - fslot - 1 };
                        save!();
                        let f = r!(a);
                        if kind(f) == T_FUNC {
                            self.enter_lua(fslot, nargs, op::c(i) as i32 - 1, f.handle())?;
                            continue 'frame;
                        }
                        if self.precall(fslot, nargs, op::c(i) as i32 - 1)? {
                            continue 'frame;
                        }
                    }
                    Op::TAILCALL => {
                        let b = op::b(i);
                        let fslot = fbase + a;
                        let nargs = if b != 0 { b - 1 } else { self.top - fslot - 1 };
                        save!();
                        let f = r!(a);
                        if kind(f) == T_FUNC {
                            self.tail_call(fi, fslot, nargs, f.handle())?;
                            continue 'frame;
                        }
                        // Not a Lua function: a plain call; the RETURN that follows returns its results.
                        if self.precall(fslot, nargs, -1)? {
                            continue 'frame;
                        }
                    }
                    Op::RETURN => {
                        let b = op::b(i);
                        let src = fbase + a;
                        let n = if b != 0 { b - 1 } else { self.top - src };
                        if let Some(&u) = self.open.last()
                            && self.heap.upvals[u as usize].slot as usize >= fbase
                        {
                            self.close_upvals(fbase);
                        }
                        let fr = fr!();
                        let dst = fr.func as usize;
                        debug_assert!(dst < src && src + n <= self.stack.len());
                        // SAFETY: results move down (`dst < src`) inside the stack; the caller's wanted results
                        // are its registers, which `precall` fitted in the stack.
                        unsafe {
                            let sp = self.stack.as_mut_ptr();
                            for x in 0..n {
                                *sp.add(dst + x) = *sp.add(src + x);
                            }
                            if fr.nres < 0 {
                                self.top = dst + n;
                            } else {
                                for x in n..fr.nres as usize {
                                    *sp.add(dst + x) = Val::NIL;
                                }
                            }
                        }
                        // SAFETY: the running frame is on the frame stack.
                        unsafe { self.frames.set_len(fi) };
                        if fr.entry {
                            return Ok(());
                        }
                        continue 'frame;
                    }
                    Op::FORPREP => {
                        let (mut init, mut limit, mut step) = (r!(a), r!(a + 1), r!(a + 2));
                        if !(init.is_num() && limit.is_num() && step.is_num()) {
                            save!();
                            init = Val::num(match self.tonumber(init) {
                                Some(n) => n,
                                None => return Err(self.for_error("initial value")),
                            });
                            limit = Val::num(match self.tonumber(limit) {
                                Some(n) => n,
                                None => return Err(self.for_error("limit")),
                            });
                            step = Val::num(match self.tonumber(step) {
                                Some(n) => n,
                                None => return Err(self.for_error("step")),
                            });
                            r!(a + 1) = limit;
                            r!(a + 2) = step;
                        }
                        r!(a) = Val::num(init.as_num() - step.as_num());
                        pc = (pc as isize + op::sbx(i)) as usize;
                    }
                    Op::FORLOOP => {
                        let step = r!(a + 2).as_num();
                        let idx = r!(a).as_num() + step;
                        let limit = r!(a + 1).as_num();
                        if if step > 0.0 {
                            idx <= limit
                        } else {
                            limit <= idx
                        } {
                            tick!();
                            r!(a) = Val::num(idx);
                            r!(a + 3) = Val::num(idx);
                            pc = (pc as isize + op::sbx(i)) as usize;
                        }
                    }
                    Op::TFORCALL => {
                        let nvars = op::c(i);
                        let f = r!(a);
                        let s = r!(a + 1);
                        if f == self.next_fn && kind(s) == T_TABLE {
                            let ctl = r!(a + 2);
                            match self.heap.table(s.handle()).next(ctl) {
                                Ok(Some((k, v))) => {
                                    r!(a + 3) = k;
                                    if nvars >= 2 {
                                        r!(a + 4) = v;
                                    }
                                }
                                Ok(None) => r!(a + 3) = Val::NIL,
                                Err(()) => {
                                    save!();
                                    return Err(self.err_here("invalid key to 'next'"));
                                }
                            }
                            for x in 2..nvars {
                                r!(a + 3 + x) = Val::NIL;
                            }
                        } else if f == self.inext_fn && kind(s) == T_TABLE {
                            let n = r!(a + 2).get_num().unwrap_or(0.0) + 1.0;
                            let v = self.heap.table(s.handle()).get_num(n);
                            if v.is_nil() {
                                r!(a + 3) = Val::NIL;
                            } else {
                                r!(a + 3) = Val::num(n);
                                if nvars >= 2 {
                                    r!(a + 4) = v;
                                }
                                for x in 2..nvars {
                                    r!(a + 3 + x) = Val::NIL;
                                }
                            }
                        } else {
                            r!(a + 3) = f;
                            r!(a + 4) = s;
                            r!(a + 5) = r!(a + 2);
                            save!();
                            if self.precall(fbase + a + 3, 2, nvars as i32)? {
                                continue 'frame;
                            }
                        }
                    }
                    Op::TFORLOOP => {
                        let v = r!(a + 3);
                        if !v.is_nil() {
                            tick!();
                            r!(a + 2) = v;
                            pc = (pc as isize + op::sbx(i)) as usize;
                        }
                    }
                    Op::SETLIST => {
                        let b = op::b(i);
                        let n = if b != 0 {
                            b
                        } else {
                            self.top - (fbase + a + 1)
                        };
                        // SAFETY: SETLIST is followed by its start-index word.
                        let start = unsafe { *code.add(pc) } as usize;
                        pc += 1;
                        let t = r!(a).handle();
                        save!();
                        for x in 0..n {
                            let v = r!(a + 1 + x);
                            self.heap.table_set(t, Val::num((start + x) as f64), v)?;
                        }
                    }
                    Op::CLOSURE => {
                        save!();
                        let (pidx, descs) = {
                            let p = self.proto_of(fr!().cl);
                            let pidx = p.protos[op::bx(i)];
                            let d: *const [(bool, u8)] = &*self.heap.protos[pidx as usize].upvals;
                            (pidx, d)
                        };
                        // SAFETY: prototypes are immortal and their upvalue lists never change.
                        let descs = unsafe { &*descs };
                        let mut ups = Vec::with_capacity(descs.len());
                        for &(instack, idx) in descs {
                            ups.push(if instack {
                                self.find_upval(fbase + idx as usize)?
                            } else {
                                // SAFETY: as GETUPVAL.
                                unsafe { *upv.add(idx as usize) }
                            });
                        }
                        let c = self.heap.new_closure(pidx, ups)?;
                        r!(a) = Val::func(c);
                    }
                    Op::CLOSE => self.close_upvals(fbase + a),
                    Op::VARARG => {
                        let b = op::b(i);
                        let nvar = fr!().nvar as usize;
                        let src = fbase - nvar;
                        if b == 0 {
                            if fbase + a + nvar + EXTRA > STACK_SIZE {
                                save!();
                                return Err(self.err_here("stack overflow"));
                            }
                            self.stack.copy_within(src..src + nvar, fbase + a);
                            self.top = fbase + a + nvar;
                        } else {
                            for x in 0..b - 1 {
                                r!(a + x) = if x < nvar {
                                    self.stack[src + x]
                                } else {
                                    Val::NIL
                                };
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The chunk name as error messages show it (Lua 5.1's `luaO_chunkid` with its 60-byte limit).
pub(crate) fn chunk_id(source: &[u8]) -> String {
    const IDSIZE: usize = 60;
    let s = String::from_utf8_lossy(source);
    if let Some(rest) = s.strip_prefix('=') {
        return rest.chars().take(IDSIZE - 1).collect();
    }
    if let Some(rest) = s.strip_prefix('@') {
        let max = IDSIZE - 8;
        if rest.len() > max {
            let cut = rest.len() - max;
            let start = (cut..rest.len())
                .find(|&i| rest.is_char_boundary(i))
                .unwrap_or(cut);
            return format!("...", &rest[start..]);
        }
        return rest.into();
    }
    let max = IDSIZE - 17;
    let first = s.split(['\n', '\r']).next().unwrap_or("");
    let mut len = first.len().min(max);
    while !first.is_char_boundary(len) {
        len -= 1;
    }
    if len < s.len() {
        format!("[string \"", &first[..len], "...\"]")
    } else {
        format!("[string \"", s, "\"]")
    }
}
