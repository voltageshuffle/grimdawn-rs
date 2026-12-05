//! Interned record / skill / stat names: [`Sym`], a `u32` id standing for one lower-case name.
//!
//! Names are normalised as [`crate::vfs::normalized`] keys them (`/` separators, no leading `/`, ASCII lower
//! case), so `Sym::new("Records\\Skills\\X.dbr") == Sym::new("records/skills/x.dbr")`. Ids are dense from 0 in
//! interning order: `sym.index()` indexes a `Vec` of per-name data. Interning order depends on thread timing,
//! so ids are process-local: never saved, never a sort key for output that must be reproducible.
//!
//! The table is a process-wide static, append-only, never reset: interned names are immutable facts of the
//! data (not session state), so no `NewSession` reset exists or is needed, and every `Sym` stays valid for
//! the process. Names are leaked; [`Sym::as_str`] reads a chunked table with atomics only, no lock. Interning
//! and [`Sym::get`] take one short lock around the name → id map.

use crate::vfs::normalized;
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::vec;
use anvil_platform::collections::HashMap;
use anvil_platform::sync::Mutex;
use core::fmt;
use core::sync::atomic::{
    AtomicPtr, AtomicU32,
    Ordering::{Acquire, Release},
};
use foldhash::fast::FixedState;

const CHUNK_SHIFT: u32 = 10;
const CHUNK_LEN: usize = 1 << CHUNK_SHIFT;
const MAX_CHUNKS: usize = 4096;

/// An interned lower-case name; compare, hash and copy as a `u32`. See the module doc.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Sym(u32);

/// A map keyed by interned name ([`Sym`]); prefer a `Vec` indexed by `Sym::index` when dense.
pub type SymMap<V> = anvil_platform::collections::HashMap<Sym, V>;

/// A set of interned names.
pub type SymSet = anvil_platform::collections::HashSet<Sym>;

struct Table {
    /// Leaked chunks of [`CHUNK_LEN`] names; a chunk is published once, before its first name is readable.
    chunks: [AtomicPtr<&'static str>; MAX_CHUNKS],
    len: AtomicU32,
    /// Name → id; the only writer of `chunks` slots and `len` holds this lock.
    map: Mutex<HashMap<&'static str, u32>>,
}

static TABLE: Table = Table {
    chunks: [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CHUNKS],
    len: AtomicU32::new(0),
    map: Mutex::new(HashMap::with_hasher(FixedState::with_seed(0))),
};

impl Sym {
    /// The id of `name` (normalised as the module doc says), interning it if new.
    pub fn new(name: &str) -> Sym {
        let key = normalized(name);
        let mut map = TABLE.map.lock();
        match map.get(&*key) {
            Some(&id) => Sym(id),
            None => intern(&mut map, key),
        }
    }

    /// The id of `name` if it was interned, without inserting.
    pub fn get(name: &str) -> Option<Sym> {
        let key = normalized(name);
        TABLE.map.lock().get(&*key).map(|&id| Sym(id))
    }

    /// The normalised text. Lock-free.
    #[inline]
    pub fn as_str(self) -> &'static str {
        let chunk = TABLE.chunks[(self.0 >> CHUNK_SHIFT) as usize].load(Acquire);
        // SAFETY: a `Sym` exists only after `intern` published its chunk (non-null, `CHUNK_LEN` slots) and wrote
        // the slot before handing the id out; the in-range index keeps the pointer inside the chunk.
        let slot = unsafe { chunk.add(self.0 as usize & (CHUNK_LEN - 1)) };
        // SAFETY: as above; the slot is never written again and `&'static str` is `Copy`.
        unsafe { *slot }
    }

    /// The dense index, `0..Sym::count()`: the slot of this name in a `Vec` of per-name data.
    #[inline]
    pub fn index(self) -> usize {
        self.0 as usize
    }

    /// How many names are interned: the length a `Vec` indexed by [`Sym::index`] needs.
    pub fn count() -> usize {
        TABLE.len.load(Acquire) as usize
    }
}

impl fmt::Display for Sym {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cold]
fn intern(map: &mut HashMap<&'static str, u32>, key: Cow<'_, str>) -> Sym {
    let text: &'static str = Box::leak(match key {
        Cow::Owned(s) => s.into_boxed_str(),
        Cow::Borrowed(s) => Box::from(s),
    });
    let id = map.len() as u32;
    let chunk = (id >> CHUNK_SHIFT) as usize;
    assert!(chunk < MAX_CHUNKS, "name table full");
    let mut base = TABLE.chunks[chunk].load(Acquire);
    if base.is_null() {
        base = vec![""; CHUNK_LEN].leak().as_mut_ptr();
        TABLE.chunks[chunk].store(base, Release);
    }
    // SAFETY: `base` is a live `CHUNK_LEN` chunk and the index is below it; only this locked writer touches
    // the slot, and no reader sees it before the id escapes.
    let slot = unsafe { base.add(id as usize & (CHUNK_LEN - 1)) };
    // SAFETY: as above.
    unsafe { slot.write(text) };
    map.insert(text, id);
    TABLE.len.store(id + 1, Release);
    Sym(id)
}
