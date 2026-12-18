//! Interned record / skill / stat names: [`Sym`], a `u32` id standing for one lower-case name.
//!
//! Names are normalised as [`crate::vfs::normalized`] keys them (`/` separators, no leading `/`, ASCII lower
//! case), so `Sym::new("Records\\Skills\\X.dbr") == Sym::new("records/skills/x.dbr")`. Ids are dense from 0 in
//! interning order: `sym.index()` indexes a `Vec` of per-name data. Interning order depends on thread timing,
//! so ids are process-local: never saved, never a sort key for output that must be reproducible.
//!
//! The table is a process-wide static, append-only, never reset: interned names are immutable facts of the
//! data (not session state), so no `NewSession` reset exists or is needed, and every `Sym` stays valid for
//! the process. Names are leaked; [`Sym::as_str`] reads a chunked table with atomics only, no lock. The name → id
//! index is an append-only open-addressed table probed without a lock: [`Sym::get`] and [`Sym::new`] of a known
//! name never block, normalise into a stack buffer and allocate nothing; only inserting a new name takes a lock.

use crate::vfs::normalized;
use anvil_platform::fmt::{Fmt, Sink};
use anvil_platform::hash::FixedState;
use anvil_platform::heap::alloc_zeroed;
use anvil_platform::string::String;
use anvil_platform::sync::Mutex;
use anvil_platform::sync::atomic::{
    AtomicPtr, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
    Store,
};
use anvil_platform::vec;
use core::alloc::Layout;
use core::hash::{BuildHasher, Hasher};
use core::mem::MaybeUninit;

pub(crate) const CHUNK_SHIFT: u32 = 10;
pub(crate) const CHUNK_LEN: usize = 1 << CHUNK_SHIFT;
pub(crate) const MAX_CHUNKS: usize = 4096;

/// An interned lower-case name; compare, hash and copy as a `u32`. See the module doc.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sym(u32);

/// A map keyed by interned name ([`Sym`]); prefer a `Vec` indexed by `Sym::index` when dense. Ids are small dense
/// integers, so the table is the integer-key [`IdMap`](anvil_platform::collections::IdMap): lookups cost less than
/// a hash map's and iteration more; iterate a `Vec` for scans.
pub type SymMap<V> = anvil_platform::collections::IdMap<Sym, V>;

/// A map keyed by interned name that is swept as often as it is probed: packed storage, iteration a slice walk
/// (see [`anvil_platform::collections::DenseMap`]).
pub type SymDenseMap<V> = anvil_platform::collections::DenseMap<Sym, V>;

/// A set of interned names ([`SymMap`]'s table without values).
pub type SymSet = anvil_platform::collections::IdSet<Sym>;

impl anvil_platform::collections::IdKey for Sym {
    type Raw = u32;

    #[inline(always)]
    fn to_raw(self) -> u32 {
        self.0
    }

    #[inline(always)]
    fn from_raw(raw: u32) -> Self {
        Sym(raw)
    }
}

anvil_platform::small_key!(Sym => u32);

/// Names longer than this normalise on the heap (a cold path: record and file names are far shorter).
const STACK_KEY: usize = 256;
/// First index capacity (`1 << INDEX_LOG2` slots); doubles whenever it is half full.
const INDEX_LOG2: usize = 12;
const HASHER: FixedState = FixedState;

/// A key hash → `u32` id index probed without a lock, shared by [`Sym`] and [`crate::name::Name`]; the key text
/// stays with the caller, who confirms a hash hit. A leaked 64-aligned array of `1 << log2` [`AtomicU64`] slots,
/// `log2` in the low 6 bits of the pointer (one load gives both); null before the first entry. A slot is 0 (empty)
/// or `hash << 32 | id + 1`, written once, so a probe never sees an entry change. Replaced by a double-size copy
/// when half full; the old arrays stay (a racing reader may still probe one: it finds any key inserted before it,
/// never a wrong one).
pub(crate) struct Index(AtomicPtr<AtomicU64>);

impl Index {
    pub(crate) const fn new() -> Self {
        Self(AtomicPtr::new(core::ptr::null_mut()))
    }

    /// The id under `hash` that `is_key` confirms.
    #[inline]
    pub(crate) fn find(&self, hash: u32, is_key: impl Fn(u32) -> bool) -> Option<u32> {
        let t = self.0.load(Acquire);
        if t.is_null() {
            return None;
        }
        let slots = slots(t);
        let mask = slots.len() - 1;
        let mut i = hash as usize & mask;
        loop {
            // SAFETY: `i <= mask < slots.len()`.
            let s = unsafe { slots.get_unchecked(i) }.load(Acquire);
            if s == 0 {
                return None;
            }
            if (s >> 32) as u32 == hash && is_key(s as u32 - 1) {
                return Some(s as u32 - 1);
            }
            i = (i + 1) & mask;
        }
    }

    /// Adds `id`, the `live`-th entry, under `hash`. Callers serialise inserts and never add a key twice; whatever
    /// `is_key` reads about `id` must be published before this call.
    pub(crate) fn insert(&self, hash: u32, id: u32, live: usize) {
        let mut t = self.0.load(Relaxed);
        if t.is_null() || live * 2 > slots(t).len() {
            t = self.grow(t);
        }
        place(slots(t), hash, id, Release);
    }

    /// Publishes a zeroed array of twice `old`'s capacity (the first one for null) holding `old`'s entries.
    fn grow(&self, old: *mut AtomicU64) -> *mut AtomicU64 {
        let log2 = if old.is_null() {
            INDEX_LOG2
        } else {
            (old.addr() & 63) + 1
        };
        let layout = Layout::from_size_align(8 << log2, 64).unwrap();
        // SAFETY: the layout is non-empty.
        let base = unsafe { alloc_zeroed(layout) }.cast::<AtomicU64>();
        let t = base.map_addr(|a| a | log2);
        if !old.is_null() {
            let new = slots(t);
            for s in slots(old) {
                let s = s.load(Relaxed);
                if s != 0 {
                    place(new, (s >> 32) as u32, s as u32 - 1, Relaxed);
                }
            }
        }
        self.0.store(t, Release);
        t
    }
}

/// The array a non-null [`Index`] pointer `t` addresses.
#[inline(always)]
fn slots(t: *mut AtomicU64) -> &'static [AtomicU64] {
    // SAFETY: `grow` made `t` from a leaked zeroed (so valid) array of `1 << log2` slots at its untagged address.
    unsafe { core::slice::from_raw_parts(t.map_addr(|a| a & !63), 1 << (t.addr() & 63)) }
}

/// Writes `hash << 32 | id + 1` into the first empty slot of the probe sequence of `hash`; one stays empty.
fn place<O: Store>(slots: &[AtomicU64], hash: u32, id: u32, order: O) {
    let mask = slots.len() - 1;
    let mut i = hash as usize & mask;
    while slots[i].load(Relaxed) != 0 {
        i = (i + 1) & mask;
    }
    slots[i].store((hash as u64) << 32 | (id as u64 + 1), order);
}

struct Table {
    /// Leaked chunks of [`CHUNK_LEN`] names; a chunk is published once, before its first name is readable.
    chunks: [AtomicPtr<&'static str>; MAX_CHUNKS],
    len: AtomicU32,
    index: Index,
    /// Held by the only writer of `chunks` slots, `len` and `index`.
    insert: Mutex<()>,
}

static TABLE: Table = Table {
    chunks: [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CHUNKS],
    len: AtomicU32::new(0),
    index: Index::new(),
    insert: Mutex::new(()),
};

/// `name` as [`normalized`] keys it, byte for byte (`\` and `/` are ASCII, so UTF-8 survives). Names that
/// already are keys (the usual case) are used as they are; others are mapped into a stack buffer.
#[inline]
pub(crate) fn with_normalized<R>(name: &str, f: impl FnOnce(&str) -> R) -> R {
    let mut buf = [MaybeUninit::<u8>::uninit(); STACK_KEY];
    let heap;
    let key = if is_key(name.as_bytes()) {
        name
    } else if let Some(key) = normalize_into(name, &mut buf) {
        // SAFETY: `normalize_into` changes only ASCII bytes of the `&str`, to ASCII.
        unsafe { anvil_platform::utf8::unchecked(key) }
    } else {
        heap = normalized(name);
        &heap
    };
    f(key)
}

/// [`with_normalized`] with the key's hash.
#[inline]
fn with_key<R>(name: &str, f: impl FnOnce(&[u8], u32) -> R) -> R {
    with_normalized(name, |key| f(key.as_bytes(), hash(key.as_bytes())))
}

/// Whether `src` is its own key: no leading `/`, no `\`, no ASCII capital. Branch-free over fixed-size blocks
/// (the tail is a last block overlapping the one before), which compile to vector ops.
#[inline]
fn is_key(src: &[u8]) -> bool {
    #[inline(always)]
    fn dirty<const N: usize>(block: &[u8; N]) -> bool {
        let mut bad = 0u8;
        for &b in block {
            bad |= (b == b'\\') as u8 | (b.wrapping_sub(b'A') < 26) as u8;
        }
        bad != 0
    }
    let mut bad = src.first() == Some(&b'/');
    if let Some(last) = src.last_chunk::<32>() {
        for block in src.as_chunks::<32>().0 {
            bad |= dirty(block);
        }
        bad |= dirty(last);
    } else if let (Some(first), Some(last)) = (src.first_chunk::<16>(), src.last_chunk::<16>()) {
        bad |= dirty(first) | dirty(last);
    } else if let (Some(first), Some(last)) = (src.first_chunk::<8>(), src.last_chunk::<8>()) {
        bad |= dirty(first) | dirty(last);
    } else {
        bad |= src.iter().any(|&b| b == b'\\' || b.is_ascii_uppercase());
    }
    !bad
}

/// `name` as [`normalized`] keys it, written into `buf`; `None` if it does not fit.
#[inline(never)]
fn normalize_into<'a>(name: &str, buf: &'a mut [MaybeUninit<u8>; STACK_KEY]) -> Option<&'a [u8]> {
    let src = name.as_bytes();
    let lead = src.iter().take_while(|&&b| b == b'/' || b == b'\\').count();
    let src = &src[lead..];
    let dst = buf.get_mut(..src.len())?;
    for (d, &b) in dst.iter_mut().zip(src) {
        d.write(if b == b'\\' {
            b'/'
        } else {
            b | (b.is_ascii_uppercase() as u8) << 5
        });
    }
    // SAFETY: every byte of `dst` was just written.
    Some(unsafe { dst.assume_init_ref() })
}

/// The hash [`Index`] files `key` under.
#[inline]
pub(crate) fn hash(key: &[u8]) -> u32 {
    let mut h = HASHER.build_hasher();
    h.write(key);
    h.finish() as u32
}

/// The id of normalised `key` (hash `hash`) in the index, if interned.
#[inline]
fn find(key: &[u8], hash: u32) -> Option<Sym> {
    TABLE
        .index
        .find(hash, |id| Sym(id).as_str().as_bytes() == key)
        .map(Sym)
}

impl Sym {
    /// The id of `name` (normalised as the module doc says), interning it if new.
    pub fn new(name: &str) -> Sym {
        with_key(name, |key, hash| {
            find(key, hash).unwrap_or_else(|| insert(key, hash))
        })
    }

    /// The id of `name` if it was interned, without inserting.
    pub fn get(name: &str) -> Option<Sym> {
        with_key(name, find)
    }

    /// The normalised text. Lock-free.
    #[inline]
    pub fn as_str(self) -> &'static str {
        let chunk = TABLE.chunks[(self.0 >> CHUNK_SHIFT) as usize].load(Acquire);
        // SAFETY: a `Sym` exists only after `insert` published its chunk and wrote the slot; the index stays in-chunk.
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

impl Fmt for Sym {
    #[inline]
    fn fmt<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put(self.as_str())
    }
}

/// Values keyed by [`Sym`], dense: `ix` maps [`Sym::index`] to a slot in `vals` (0 = none), so a cache over a few
/// names costs 4 bytes per interned name plus one value per used name, and walking the values is a slice walk.
pub struct SymTable<V> {
    ix: anvil_platform::vec::Vec<u32>,
    vals: anvil_platform::vec::Vec<V>,
}

impl<V> Default for SymTable<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> SymTable<V> {
    pub const fn new() -> Self {
        Self {
            ix: anvil_platform::vec::Vec::new(),
            vals: anvil_platform::vec::Vec::new(),
        }
    }

    #[inline]
    pub fn get(&self, key: Sym) -> Option<&V> {
        let i = *self.ix.get(key.index())?;
        self.vals.get((i as usize).wrapping_sub(1))
    }

    #[inline]
    pub fn get_mut(&mut self, key: Sym) -> Option<&mut V> {
        let i = *self.ix.get(key.index())?;
        self.vals.get_mut((i as usize).wrapping_sub(1))
    }

    /// Sets the value of `key`, replacing its previous one.
    pub fn insert(&mut self, key: Sym, val: V) {
        match self.get_mut(key) {
            Some(slot) => *slot = val,
            None => {
                self.get_or_insert_with(key, || val);
            }
        }
    }

    /// The value of `key`, made by `make` first if it has none.
    pub fn get_or_insert_with(&mut self, key: Sym, make: impl FnOnce() -> V) -> &mut V {
        let mut i = self.ix.get(key.index()).copied().unwrap_or(0);
        if i == 0 {
            if key.index() >= self.ix.len() {
                self.ix.resize(Sym::count().max(key.index() + 1), 0);
            }
            self.vals.push(make());
            i = self.vals.len() as u32;
            self.ix[key.index()] = i;
        }
        &mut self.vals[i as usize - 1]
    }

    /// The values in insertion order.
    pub fn values(&self) -> &[V] {
        &self.vals
    }

    pub fn values_mut(&mut self) -> &mut [V] {
        &mut self.vals
    }

    pub fn clear(&mut self) {
        self.ix.clear();
        self.vals.clear();
    }
}

/// Interns normalised `key` (hash `hash`), which the lock-free probe did not find.
#[cold]
fn insert(key: &[u8], hash: u32) -> Sym {
    let _lock = TABLE.insert.lock();
    // Another thread may have interned it since the probe.
    if let Some(sym) = find(key, hash) {
        return sym;
    }
    // SAFETY: `key` is UTF-8: `with_key` maps whole characters of a `&str` byte for byte on ASCII.
    let text: &'static str = String::from(unsafe { anvil_platform::utf8::unchecked(key) }).leak();
    let id = TABLE.len.load(Relaxed);
    let chunk = (id >> CHUNK_SHIFT) as usize;
    // The data (install and mods) decides how many names there are.
    if chunk >= MAX_CHUNKS {
        anvil_platform::process::abort();
    }
    let mut base = TABLE.chunks[chunk].load(Relaxed);
    if base.is_null() {
        base = vec![""; CHUNK_LEN].leak().as_mut_ptr();
        TABLE.chunks[chunk].store(base, Release);
    }
    // SAFETY: `base` is a live chunk, the index in range; only this locked writer touches the slot before the id escapes.
    let slot = unsafe { base.add(id as usize & (CHUNK_LEN - 1)) };
    // SAFETY: as above.
    unsafe { slot.write(text) };
    // `len` before the index entry: whoever finds the id sees it counted.
    TABLE.len.store(id + 1, Release);
    TABLE.index.insert(hash, id, id as usize + 1);
    Sym(id)
}
