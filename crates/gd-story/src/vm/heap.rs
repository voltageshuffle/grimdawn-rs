//! The VM's heap: one flat arena per object kind (tables, closures, upvalues, strings), addressed by `u32` handles
//! with free lists, plus the immortal function prototypes; and the mark-and-sweep collector.
//!
//! Strings are interned once ([`Heap::intern`]): equal strings share one handle, so string equality and table
//! lookup by string compare handles. The intern index is an `anvil_platform::collections::HashMap` keyed by the
//! string's bytes, which live in the arena's boxes (the key borrows them; a string's entry goes before its box).
//!
//! Collection ([`Heap::collect`]) marks from the roots the VM passes (see `vm`'s module doc), sweeps, and recounts
//! [`Mem::used`] from the live objects. Constants of compiled code (and the VM's fixed names) are fixed strings,
//! never collected; prototypes live as long as the VM.
#![allow(
    clippy::multiple_unsafe_ops_per_block,
    reason = "marking reads a table's slots through raw pointers in one step each"
)]
use super::Error;
use super::table::{Mem, Table};
use super::value::{T_FUNC, T_STR, T_TABLE, Val};
use crate::prelude::*;
use anvil_platform::collections::HashMap;

pub const FREE: u8 = 0;
pub const WHITE: u8 = 1;
pub const BLACK: u8 = 2;
pub const FIXED: u8 = 3;

pub struct StrObj {
    pub bytes: Vec<u8>,
    pub gc: u8,
}

pub struct Closure {
    pub proto: u32,
    pub upvals: Vec<u32>,
    pub gc: u8,
    /// The prototype's call data, copied at creation so a call reads one record (prototypes never change).
    pub nparams: u8,
    pub nregs: u8,
    pub vararg: bool,
    pub code: *const u32,
    pub k: *const Val,
}

/// An upvalue: open while `slot` is a stack index (the variable still lives in its frame), closed (holding `v`)
/// once `slot == CLOSED`.
pub struct Upval {
    pub v: Val,
    pub slot: u32,
    pub gc: u8,
}

pub const CLOSED: u32 = u32::MAX;

/// A local variable's name and the code range where it is active, for error messages.
#[derive(Clone, Copy)]
pub struct LocVar {
    pub name: u32,
    pub reg: u8,
    pub start: u32,
    pub end: u32,
}

pub struct Proto {
    pub code: Vec<u32>,
    pub k: Vec<Val>,
    /// Child prototypes (handles into [`Heap::protos`]), by `CLOSURE`'s `bx`.
    pub protos: Vec<u32>,
    /// Per upvalue: (captured from the enclosing frame's registers, register or enclosing upvalue index).
    pub upvals: Vec<(bool, u8)>,
    pub upnames: Vec<u32>,
    pub nparams: u8,
    pub vararg: bool,
    pub nregs: u8,
    /// The source line of each instruction.
    pub lines: Vec<u32>,
    /// The chunk name (a fixed string).
    pub source: u32,
    pub locvars: Vec<LocVar>,
}

pub struct Heap {
    pub tables: Vec<Table>,
    tfree: Vec<u32>,
    pub closures: Vec<Closure>,
    cfree: Vec<u32>,
    pub upvals: Vec<Upval>,
    ufree: Vec<u32>,
    pub strs: Vec<StrObj>,
    sfree: Vec<u32>,
    /// Interned bytes → handle; the keys borrow the boxes in `strs`.
    smap: HashMap<&'static [u8], u32>,
    pub protos: Vec<Proto>,
    pub mem: Mem,
    gray: Vec<Val>,
}

const CLOSURE_BYTES: usize = core::mem::size_of::<Closure>();
const UPVAL_BYTES: usize = core::mem::size_of::<Upval>();
const STR_BYTES: usize = core::mem::size_of::<StrObj>() + 16;

impl Heap {
    pub fn new(limit: usize) -> Self {
        Self {
            tables: Vec::new(),
            tfree: Vec::new(),
            closures: Vec::new(),
            cfree: Vec::new(),
            upvals: Vec::new(),
            ufree: Vec::new(),
            strs: Vec::new(),
            sfree: Vec::new(),
            smap: HashMap::default(),
            protos: Vec::new(),
            mem: Mem { used: 0, limit },
            gray: Vec::new(),
        }
    }

    #[inline(always)]
    pub fn str(&self, h: u32) -> &[u8] {
        debug_assert!(self.strs[h as usize].gc != FREE);
        // SAFETY: `h` is a live string handle.
        unsafe { &self.strs.get_unchecked(h as usize).bytes }
    }

    #[inline(always)]
    pub fn table(&self, h: u32) -> &Table {
        debug_assert!(self.tables[h as usize].gc != FREE);
        // SAFETY: `h` is a live table handle.
        unsafe { self.tables.get_unchecked(h as usize) }
    }

    #[inline(always)]
    pub fn table_mut(&mut self, h: u32) -> &mut Table {
        debug_assert!(self.tables[h as usize].gc != FREE);
        // SAFETY: `h` is a live table handle.
        unsafe { self.tables.get_unchecked_mut(h as usize) }
    }

    /// `t[k] = v` with the memory charged; `k` is neither nil nor NaN.
    #[inline(always)]
    pub fn table_set(&mut self, h: u32, k: Val, v: Val) -> Result<(), Error> {
        // SAFETY: `h` is a live table handle; `mem` is a disjoint field.
        let t = unsafe { self.tables.get_unchecked_mut(h as usize) };
        t.set(k, v, &mut self.mem)
    }

    /// The handle of the string `s`, made on first use.
    pub fn intern(&mut self, s: &[u8]) -> Result<u32, Error> {
        if let Some(&h) = self.smap.get(s) {
            return Ok(h);
        }
        self.mem.charge(STR_BYTES + s.len())?;
        let obj = StrObj {
            bytes: s.into(),
            gc: WHITE,
        };
        let h = match self.sfree.pop() {
            Some(h) => {
                self.strs[h as usize] = obj;
                h
            }
            None => {
                self.strs.push(obj);
                self.strs.len() as u32 - 1
            }
        };
        // SAFETY: the box lives in the arena until `collect` frees it, which removes this entry first.
        let key: &'static [u8] =
            unsafe { core::slice::from_raw_parts(self.strs[h as usize].bytes.as_ptr(), s.len()) };
        self.smap.insert(key, h);
        Ok(h)
    }

    /// [`Self::intern`] and never collect it.
    pub fn intern_fixed(&mut self, s: &[u8]) -> Result<u32, Error> {
        let h = self.intern(s)?;
        self.strs[h as usize].gc = FIXED;
        Ok(h)
    }

    pub fn new_table(&mut self, narr: usize, nhash: usize) -> Result<u32, Error> {
        self.mem.charge(core::mem::size_of::<Table>())?;
        let mut t = Table::with_capacity(narr, nhash, &mut self.mem)?;
        t.gc = WHITE;
        Ok(match self.tfree.pop() {
            Some(h) => {
                self.tables[h as usize] = t;
                h
            }
            None => {
                self.tables.push(t);
                self.tables.len() as u32 - 1
            }
        })
    }

    pub fn new_closure(&mut self, proto: u32, upvals: Vec<u32>) -> Result<u32, Error> {
        self.mem.charge(CLOSURE_BYTES + upvals.len() * 4)?;
        let p = &self.protos[proto as usize];
        let c = Closure {
            proto,
            upvals,
            gc: WHITE,
            nparams: p.nparams,
            nregs: p.nregs,
            vararg: p.vararg,
            code: p.code.as_ptr(),
            k: p.k.as_ptr(),
        };
        Ok(match self.cfree.pop() {
            Some(h) => {
                self.closures[h as usize] = c;
                h
            }
            None => {
                self.closures.push(c);
                self.closures.len() as u32 - 1
            }
        })
    }

    pub fn new_upval(&mut self, slot: u32) -> Result<u32, Error> {
        self.mem.charge(UPVAL_BYTES)?;
        let u = Upval {
            v: Val::NIL,
            slot,
            gc: WHITE,
        };
        Ok(match self.ufree.pop() {
            Some(h) => {
                self.upvals[h as usize] = u;
                h
            }
            None => {
                self.upvals.push(u);
                self.upvals.len() as u32 - 1
            }
        })
    }

    #[inline]
    fn mark(&mut self, v: Val) {
        match v.tag() {
            T_STR => {
                let s = &mut self.strs[v.handle() as usize];
                if s.gc == WHITE {
                    s.gc = BLACK;
                }
            }
            T_TABLE | T_FUNC if !v.is_num() => self.gray.push(v),
            _ => {}
        }
    }

    /// Marks everything reachable from `roots`, frees the rest, recounts the charged bytes.
    pub fn collect(&mut self, roots: impl Iterator<Item = Val>, open: &[u32]) {
        for r in roots {
            self.mark(r);
        }
        // Open upvalues hold no value of their own (it is on the stack, a root), but the open list names them.
        for &u in open {
            self.upvals[u as usize].gc = BLACK;
        }
        while let Some(v) = self.gray.pop() {
            let h = v.handle() as usize;
            if v.tag() == T_TABLE {
                let t = &mut self.tables[h];
                if t.gc != WHITE {
                    continue;
                }
                t.gc = BLACK;
                let t = &self.tables[h];
                let meta = t.meta;
                // Children are pushed by value: the table is not borrowed while they are marked.
                let (arr, node) = (t.arr.as_ptr(), t.node.as_ptr());
                let (na, nn) = (t.arr.len(), t.node.len());
                if meta != 0 {
                    self.gray.push(Val::table(meta - 1));
                }
                for i in 0..na {
                    // SAFETY: the table's vectors are not touched while marking (marking only pushes to `gray` and
                    // flips `gc` bytes).
                    let x = unsafe { *arr.add(i) };
                    self.mark(x);
                }
                for i in 0..nn {
                    // SAFETY: as above.
                    let n = unsafe { *node.add(i) };
                    if !n.key.is_nil() {
                        // Dead keys stay marked: a freed string's handle must not reappear as a live key.
                        self.mark(n.key);
                        self.mark(n.val);
                    }
                }
            } else {
                let c = &mut self.closures[h];
                if c.gc != WHITE {
                    continue;
                }
                c.gc = BLACK;
                for i in 0..self.closures[h].upvals.len() {
                    let u = self.closures[h].upvals[i] as usize;
                    let uv = &mut self.upvals[u];
                    if uv.gc == WHITE {
                        uv.gc = BLACK;
                        let x = uv.v;
                        self.mark(x);
                    }
                }
            }
        }
        // Sweep, recounting the bytes of what survives.
        let mut used = 0;
        for (h, t) in self.tables.iter_mut().enumerate() {
            match t.gc {
                BLACK => {
                    t.gc = WHITE;
                    used += t.bytes();
                }
                WHITE => {
                    *t = Table::default();
                    self.tfree.push(h as u32);
                }
                _ => {}
            }
        }
        for (h, c) in self.closures.iter_mut().enumerate() {
            match c.gc {
                BLACK => {
                    c.gc = WHITE;
                    used += CLOSURE_BYTES + c.upvals.len() * 4;
                }
                WHITE => {
                    c.gc = FREE;
                    c.upvals = Vec::new();
                    self.cfree.push(h as u32);
                }
                _ => {}
            }
        }
        for (h, u) in self.upvals.iter_mut().enumerate() {
            match u.gc {
                // An open upvalue is only referenced from closures and the open list; with no Lua code active
                // there is none.
                BLACK => {
                    u.gc = WHITE;
                    used += UPVAL_BYTES;
                }
                WHITE => {
                    u.gc = FREE;
                    self.ufree.push(h as u32);
                }
                _ => {}
            }
        }
        for (h, s) in self.strs.iter_mut().enumerate() {
            match s.gc {
                BLACK => {
                    s.gc = WHITE;
                    used += STR_BYTES + s.bytes.len();
                }
                FIXED => used += STR_BYTES + s.bytes.len(),
                WHITE => {
                    self.smap.remove(&*s.bytes);
                    s.gc = FREE;
                    s.bytes = Vec::new();
                    self.sfree.push(h as u32);
                }
                _ => {}
            }
        }
        for p in &self.protos {
            used += p.code.len() * 8 + p.k.len() * 8;
        }
        self.mem.used = used;
    }
}
