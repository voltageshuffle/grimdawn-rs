//! Interned names that keep their spelling: [`Name`], a `u32` id standing for one exact string.
//!
//! The save codec reads a record name into a `Name` and writes its exact text back, so saves round-trip byte for
//! byte (a [`crate::sym::Sym`] would lower-case it). [`Name::sym`] is the normalised id for record lookups.
//! Items hold names as `Name`s: copy, compare and hash as `u32`, no heap per item.
//!
//! The table is a process-wide static, append-only, names leaked, like [`crate::sym::Sym`]'s: [`Name::as_str`] and
//! [`Name::sym`] read a chunked table with atomics only, and [`Name::new`] of a known text probes the same
//! lock-free index `Sym` uses; only a new text takes a lock. Id 0 is the empty name.

use crate::sym::{Index, Sym, hash};
use anvil_platform::fmt::{Fmt, Sink};
use anvil_platform::string::String;
use anvil_platform::sync::Mutex;
use anvil_platform::sync::atomic::{
    AtomicPtr,
    Ordering::{Acquire, Release},
};
use anvil_platform::vec;
use core::ops::Deref;

const CHUNK_SHIFT: u32 = 10;
const CHUNK_LEN: usize = 1 << CHUNK_SHIFT;
const MAX_CHUNKS: usize = 1024;

/// An interned string: copy, compare and hash as a `u32`. See the module doc.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Name(u32);

#[derive(Clone, Copy)]
struct Entry {
    text: &'static str,
    sym: Sym,
}

struct Table {
    /// Leaked chunks of [`CHUNK_LEN`] entries; a chunk is published once, before its first entry is readable.
    chunks: [AtomicPtr<Entry>; MAX_CHUNKS],
    index: Index,
    /// How many names are interned (ids run `1..=` this); the only writer of `chunks` slots and `index` holds
    /// this lock.
    insert: Mutex<u32>,
}

static EMPTY_SYM: anvil_platform::sync::Once<Sym> = anvil_platform::sync::Once::new();

static TABLE: Table = Table {
    chunks: [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CHUNKS],
    index: Index::new(),
    insert: Mutex::new(0),
};

impl Name {
    pub const EMPTY: Name = Name(0);

    /// The id of `text`, interning it if new.
    pub fn new(text: &str) -> Name {
        if text.is_empty() {
            return Name::EMPTY;
        }
        let hash = hash(text.as_bytes());
        match find(text, hash) {
            Some(name) => name,
            None => {
                // Outside the insert lock: `Sym` takes no other lock, and this one stays short.
                let sym = Sym::new(text);
                intern(text, hash, sym)
            }
        }
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The exact text. Lock-free.
    #[inline]
    pub fn as_str(self) -> &'static str {
        if self.0 == 0 { "" } else { self.entry().text }
    }

    /// The normalised record id of the text (`Sym::new(self.as_str())` without the lock).
    #[inline]
    pub fn sym(self) -> Sym {
        if self.0 == 0 {
            *EMPTY_SYM.call_once(|| Sym::new(""))
        } else {
            self.entry().sym
        }
    }

    #[inline]
    fn entry(self) -> &'static Entry {
        let chunk = TABLE.chunks[(self.0 >> CHUNK_SHIFT) as usize].load(Acquire);
        // SAFETY: a nonzero `Name` exists only after `intern` published its chunk and wrote the entry, so the index stays
        // in-chunk.
        let at = unsafe { chunk.add(self.0 as usize & (CHUNK_LEN - 1)) };
        // SAFETY: the entry is never written again.
        unsafe { &*at }
    }
}

/// The name of exactly `text` (hash `hash`) in the index, if interned.
#[inline]
fn find(text: &str, hash: u32) -> Option<Name> {
    TABLE
        .index
        .find(hash, |id| Name(id).entry().text == text)
        .map(Name)
}

#[cold]
fn intern(text: &str, hash: u32, sym: Sym) -> Name {
    let mut count = TABLE.insert.lock();
    // Another thread may have interned it since the probe.
    if let Some(name) = find(text, hash) {
        return name;
    }
    let text: &'static str = String::from(text).leak();
    *count += 1;
    let id = *count;
    let chunk = (id >> CHUNK_SHIFT) as usize;
    // The data (saves, install and mods) decides how many names there are.
    if chunk >= MAX_CHUNKS {
        anvil_platform::process::abort();
    }
    let mut base = TABLE.chunks[chunk].load(Acquire);
    if base.is_null() {
        base = vec![Entry { text: "", sym }; CHUNK_LEN].leak().as_mut_ptr();
        TABLE.chunks[chunk].store(base, Release);
    }
    // SAFETY: `base` is a live chunk, the index in range; only this locked writer touches the entry before the id
    // escapes.
    let at = unsafe { base.add(id as usize & (CHUNK_LEN - 1)) };
    // SAFETY: as above.
    unsafe { at.write(Entry { text, sym }) };
    TABLE.index.insert(hash, id, id as usize);
    Name(id)
}

impl PartialOrd for Name {
    fn partial_cmp(&self, other: &Name) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// By text, so a sorted list does not depend on interning order.
impl Ord for Name {
    fn cmp(&self, other: &Name) -> core::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl Deref for Name {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for Name {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Fmt for Name {
    #[inline]
    fn fmt<S: Sink + ?Sized>(&self, out: &mut S) {
        out.put(self.as_str())
    }
}

impl From<&str> for Name {
    fn from(s: &str) -> Name {
        Name::new(s)
    }
}

impl From<&String> for Name {
    fn from(s: &String) -> Name {
        Name::new(s)
    }
}

impl From<String> for Name {
    fn from(s: String) -> Name {
        Name::new(&s)
    }
}

impl From<Name> for String {
    fn from(n: Name) -> String {
        String::from(n.as_str())
    }
}

impl PartialEq<str> for Name {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Name {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for Name {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}
