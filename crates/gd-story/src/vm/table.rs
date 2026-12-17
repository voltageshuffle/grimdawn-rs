//! Lua tables: an array part for the keys `1..=arr.len()` and an open-addressing hash part keyed by value bits.
//!
//! Why our own hash part instead of an `anvil_platform::collections` map: Lua's `next(t, k)` resumes a traversal from
//! any key with no iterator state, and assigning `nil` to an existing field during a traversal must not move other
//! entries. Here a slot index is the traversal position, and a field set to `nil` keeps its slot (a dead key) until
//! the next growth rebuilds the part; keys and values are 8-byte [`Val`]s compared by bits after normalisation.
//!
//! Invariants: the hash part never holds the integer key `arr.len() + 1` (setting that key appends to the array part,
//! then pulls following keys over from the hash part), so `arr.len()` or, with trailing `nil`s, a binary search
//! below it gives a border for `#` (Lua 5.1's `luaH_getn` search over the array part). Number keys are normalised
//! (`-0` → `0`); NaN and `nil` are refused by the setter's caller.
use super::Error;
use super::value::{NIL, Val};
use crate::prelude::*;

#[derive(Clone, Copy)]
pub struct Node {
    pub key: Val,
    pub val: Val,
}

const EMPTY: Node = Node {
    key: Val::NIL,
    val: Val::NIL,
};

/// The byte count the memory limit charges and its cap.
pub struct Mem {
    pub used: usize,
    pub limit: usize,
}

impl Mem {
    #[inline]
    pub fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        if self.used + bytes > self.limit {
            return Err(Error::Memory);
        }
        self.used += bytes;
        Ok(())
    }
}

#[derive(Default)]
pub struct Table {
    pub arr: Vec<Val>,
    pub node: Vec<Node>,
    /// Occupied slots of `node`, dead keys included.
    used: u32,
    /// The metatable's handle + 1; 0 = none.
    pub meta: u32,
    /// Bit `e` set: metamethod event `e` is known absent from this table (as a metatable). Cleared by any key insert.
    pub nomm: u32,
    pub gc: u8,
}

#[inline(always)]
fn slot(bits: u64, mask: usize) -> usize {
    ((bits ^ (bits >> 31)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as usize & mask
}

/// `k` as an array index (1-based) when it is an integral number.
#[inline(always)]
pub fn int_key(n: f64) -> Option<usize> {
    let i = n as i64;
    (i as f64 == n && i > 0).then_some(i as usize)
}

impl Table {
    pub fn with_capacity(narr: usize, nhash: usize, mem: &mut Mem) -> Result<Self, Error> {
        let cap = if nhash == 0 {
            0
        } else {
            (nhash * 4 / 3 + 1).next_power_of_two()
        };
        mem.charge(narr * 8 + cap * 16)?;
        Ok(Self {
            arr: Vec::with_capacity(narr),
            node: vec![EMPTY; cap],
            ..Default::default()
        })
    }

    /// The bytes this table owns (charged to [`Mem`]).
    pub fn bytes(&self) -> usize {
        core::mem::size_of::<Self>() + self.arr.capacity() * 8 + self.node.len() * 16
    }

    #[inline(always)]
    fn find(&self, key: Val) -> Option<usize> {
        if self.node.is_empty() {
            return None;
        }
        let mask = self.node.len() - 1;
        let mut i = slot(key.0, mask);
        loop {
            // SAFETY: `i` is masked into the power-of-two node array.
            let n = unsafe { self.node.get_unchecked(i) };
            if n.key == key {
                return Some(i);
            }
            if n.key.0 == NIL {
                return None;
            }
            i = (i + 1) & mask;
        }
    }

    /// `t[k]` for a non-number key (strings, booleans, tables, ...).
    #[inline(always)]
    pub fn get_bits(&self, key: Val) -> Val {
        match self.find(key) {
            // SAFETY: `find` returns an index in range.
            Some(i) => unsafe { self.node.get_unchecked(i).val },
            None => Val::NIL,
        }
    }

    #[inline(always)]
    pub fn get_num(&self, n: f64) -> Val {
        if let Some(i) = int_key(n)
            && i <= self.arr.len()
        {
            // SAFETY: bounds checked above.
            return unsafe { *self.arr.get_unchecked(i - 1) };
        }
        if n.is_nan() {
            return Val::NIL;
        }
        self.get_bits(Val::num(n + 0.0))
    }

    #[inline(always)]
    pub fn get(&self, key: Val) -> Val {
        if key.is_num() {
            self.get_num(key.as_num())
        } else {
            self.get_bits(key)
        }
    }

    /// `t[k] = v`; `k` is neither `nil` nor NaN (the caller raises those).
    #[inline]
    pub fn set(&mut self, key: Val, v: Val, mem: &mut Mem) -> Result<(), Error> {
        if key.is_num() {
            let n = key.as_num();
            debug_assert!(!n.is_nan());
            if let Some(i) = int_key(n) {
                let len = self.arr.len();
                if i <= len {
                    // SAFETY: bounds checked above.
                    unsafe { *self.arr.get_unchecked_mut(i - 1) = v };
                    return Ok(());
                }
                if i == len + 1 {
                    if v.is_nil() {
                        return Ok(());
                    }
                    return self.push(v, mem);
                }
            }
            return self.set_bits(Val::num(n + 0.0), v, mem);
        }
        debug_assert!(!key.is_nil());
        self.set_bits(key, v, mem)
    }

    /// Appends at `arr.len() + 1`, then moves the following integer keys over from the hash part.
    fn push(&mut self, v: Val, mem: &mut Mem) -> Result<(), Error> {
        self.push_one(v, mem)?;
        while self.used != 0 {
            let k = Val::num((self.arr.len() + 1) as f64);
            let Some(i) = self.find(k) else { break };
            let moved = self.node[i].val;
            if moved.is_nil() {
                break;
            }
            self.node[i].val = Val::NIL;
            self.push_one(moved, mem)?;
        }
        Ok(())
    }

    #[inline]
    fn push_one(&mut self, v: Val, mem: &mut Mem) -> Result<(), Error> {
        if self.arr.len() == self.arr.capacity() {
            let more = self.arr.capacity().max(4);
            mem.charge(more * 8)?;
            self.arr.reserve_exact(more);
        }
        self.arr.push(v);
        Ok(())
    }

    #[inline]
    pub fn set_bits(&mut self, key: Val, v: Val, mem: &mut Mem) -> Result<(), Error> {
        if let Some(i) = self.find(key) {
            if self.node[i].val.is_nil() {
                self.nomm = 0;
            }
            self.node[i].val = v;
            return Ok(());
        }
        if v.is_nil() {
            return Ok(());
        }
        self.nomm = 0;
        if (self.used as usize + 1) * 4 > self.node.len() * 3 {
            self.rehash(mem)?;
        }
        let mask = self.node.len() - 1;
        let mut i = slot(key.0, mask);
        while self.node[i].key.0 != NIL {
            i = (i + 1) & mask;
        }
        self.node[i] = Node { key, val: v };
        self.used += 1;
        Ok(())
    }

    /// Rebuilds the hash part with room to grow, dropping dead keys.
    #[cold]
    fn rehash(&mut self, mem: &mut Mem) -> Result<(), Error> {
        let live = self.node.iter().filter(|n| !n.val.is_nil()).count();
        let cap = ((live + 1) * 2).max(4).next_power_of_two();
        mem.charge(cap * 16)?;
        mem.used -= self.node.len() * 16;
        let old = core::mem::replace(&mut self.node, vec![EMPTY; cap]);
        let mask = cap - 1;
        self.used = 0;
        for n in old {
            if n.val.is_nil() {
                continue;
            }
            let mut i = slot(n.key.0, mask);
            while self.node[i].key.0 != NIL {
                i = (i + 1) & mask;
            }
            self.node[i] = n;
            self.used += 1;
        }
        Ok(())
    }

    /// `#t`: a border.
    pub fn len(&self) -> usize {
        let n = self.arr.len();
        if n > 0 && self.arr[n - 1].is_nil() {
            let (mut i, mut j) = (0, n);
            while j - i > 1 {
                let m = (i + j) / 2;
                if self.arr[m - 1].is_nil() {
                    j = m;
                } else {
                    i = m;
                }
            }
            return i;
        }
        n
    }

    /// `next(t, k)`: the entry after `k` (`nil`: the first); `Err` when `k` is not a key of the table.
    pub fn next(&self, key: Val) -> Result<Option<(Val, Val)>, ()> {
        let alen = self.arr.len();
        let mut i = if key.is_nil() {
            0
        } else if let Some(i) = key.get_num().and_then(int_key).filter(|&i| i <= alen) {
            i
        } else {
            let k = key.get_num().map_or(key, |n| Val::num(n + 0.0));
            alen + 1 + self.find(k).ok_or(())?
        };
        while i < alen {
            let v = self.arr[i];
            i += 1;
            if !v.is_nil() {
                return Ok(Some((Val::num(i as f64), v)));
            }
        }
        for n in &self.node[i - alen..] {
            if !n.val.is_nil() {
                return Ok(Some((n.key, n.val)));
            }
        }
        Ok(None)
    }
}
