//! Layered view of the install: base → gdx1 → gdx2 → gdx3. Later layers
//! override earlier ones, both for archive entries and database records.
//!
//! A mod (`Engine::InitializeMod`) is mounted over the install while a session runs: the Crucible
//! (`survivalmode`, [`SURVIVAL_LAYERS`]: its records and scripts replace stock ones) or a user mod
//! of a custom game (`mods/<name>/`). [`Vfs::initialize_mod`] / [`Database::initialize_mod`] mount
//! one, [`Vfs::remove_mod`] / [`Database::remove_mod`] go back to the install
//! (`Engine::RemoveModDirectory`).
//! PORT: the engine drops the mod's sources when it is removed; here a mod's index is built on its
//! first mount and kept (inactive) for the process, so a record borrowed from it stays valid.
//!
//! Mount order (`Engine::InitializeMod`, `LoadMainDatabase`, `FileSystem::AddSource`): sources sit in three
//! partitions tried 0, 1, 2; within one, in the order added; the first with the file wins. The install is
//! partition 2, added `gdx3`, `gdx2`, `gdx1`, `resources` (each expansion when enabled). A mod is partition 1
//! (cleared by `InitializeMod`), so any mod file wins. `AddSource` of a folder mounts each `*.arc` directly in it:
//! no loose files, no subfolders. `InitializeMod(name)` adds `mods/<name>/resources`, and for `survivalmode` first
//! `survivalmode3/2/1/resources` (each only with its expansion enabled and `HasSurvivalDLC`); the highest pack wins.
//! Databases load `database.arz`, `gdx1..3.arz`, then `mods/<name>/database/<name>.arz`, then for `survivalmode`
//! `LoadSurvival1/2/3Database` (`survivalmodeN/database/survivalmodeN.arz`, same gates); a later archive's record
//! replaces an earlier one's. [`mod_layers`] in load order with "later wins" is that order. The mod name is compared
//! with `survivalmode` case-sensitively; file names ignoring case (the install has `SurvivalMode.arz`).
//! PORT: the Crucible packs are mounted whatever expansions are installed (the port always has all three).
//!
//! Resource paths are `<archive name>/<entry name>`, lower-cased, with `/`
//! separators, e.g. `creatures/pc/hero_00.msh` → `Creatures.arc : pc/hero_00.msh`. The indexes are
//! `HashMap<&'static str, _>` over leaked key text (an archive's keys in one block, a database's record names
//! borrowed from its string table), so mounting allocates per archive, not per entry.
use crate::arc::Archive;
use crate::arz::{self, Arz, Record, Slot};
use crate::sym::{CHUNK_LEN, CHUNK_SHIFT, MAX_CHUNKS, Sym};
use alloc::borrow::{Cow, ToOwned};
use alloc::{boxed::Box, format, string::String, vec, vec::Vec};
use anvil_platform::collections::HashMap;
use anvil_platform::path;
use anvil_platform::sync::Mutex;
use anyhow::{Context, Result};
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use spin::Once;

pub const LAYERS: [&str; 4] = ["", "gdx1", "gdx2", "gdx3"];

pub const SURVIVAL_MOD: &str = "survivalmode";

/// The Crucible's layers in load order (the install keeps the first pack under `mods/`, the
/// others in the game root).
pub const SURVIVAL_LAYERS: [&str; 4] = [
    "mods/survivalmode",
    "survivalmode1",
    "survivalmode2",
    "survivalmode3",
];

/// The folders `InitializeMod(name)` mounts, relative to the game root, in load order (a later
/// one wins): [`SURVIVAL_LAYERS`] for the Crucible, else `mods/<name>`.
pub fn mod_layers(name: &str) -> Vec<String> {
    if name == SURVIVAL_MOD {
        SURVIVAL_LAYERS.iter().map(|l| (*l).to_owned()).collect()
    } else {
        vec![format!("mods/{name}")]
    }
}

/// `path` as the indexes key it: `/` separators, no leading `/`, ASCII lower case. Borrowed
/// when it already has that form.
pub fn normalized(path: &str) -> Cow<'_, str> {
    let is_key = |b: u8| b != b'\\' && !b.is_ascii_uppercase();
    if !path.starts_with('/') && path.bytes().all(is_key) {
        return Cow::Borrowed(path);
    }
    Cow::Owned(
        path.trim_start_matches(['/', '\\'])
            .chars()
            .map(|c| {
                if c == '\\' {
                    '/'
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect(),
    )
}

pub fn normalize(path: &str) -> String {
    normalized(path).into_owned()
}

fn files_with_ext(dir: &str, ext: &str) -> Vec<String> {
    let mut paths: Vec<_> = anvil_platform::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter(|e| !e.is_dir)
        .filter(|e| path::extension(&e.name).is_some_and(|x| x.eq_ignore_ascii_case(ext)))
        .map(|e| path::join(dir, &e.name))
        .collect();
    paths.sort();
    paths
}

/// `dir/<name>.arz`, the name matched ignoring case (Windows file names).
fn named_arz(dir: &str, name: &str) -> Option<String> {
    files_with_ext(dir, "arz")
        .into_iter()
        .find(|p| path::file_stem(p).eq_ignore_ascii_case(name))
}

/// `Engine::SurvivalFilesExist`: the Crucible's first pack (`mods/survivalmode/database/survivalmode.arz`,
/// any case) is installed. The engine's `HasSurvivalDLC` is exactly this (the Steam build also asks Steam
/// whether the DLC is owned; the reference GOG build does not).
pub fn survival_files_exist(root: &str) -> bool {
    named_arz(
        &path::join(&path::join(root, SURVIVAL_LAYERS[0]), "database"),
        SURVIVAL_MOD,
    )
    .is_some()
}

/// The mods mounted so far, each indexed once and kept, and which one is active (partition 1).
/// Append-only (a list of `Once` links), so a borrow of a mod's data lives as long as `self`.
struct Mods<T> {
    head: Once<Box<Mounted<T>>>,
    active: AtomicUsize,
    /// Bumped on every mount / unmount (even back to the same mod), so a reader can tell a
    /// swap happened mid-build and discard a cache entry keyed by the old mod ([`Vfs::mod_stamp`]).
    stamp: AtomicU64,
    mounting: Mutex<()>,
}

struct Mounted<T> {
    name: String,
    layer: T,
    next: Once<Box<Mounted<T>>>,
}

impl<T> Default for Mods<T> {
    fn default() -> Self {
        Self {
            head: Once::new(),
            active: AtomicUsize::new(0),
            stamp: AtomicU64::new(0),
            mounting: Mutex::new(()),
        }
    }
}

impl<T> Mods<T> {
    fn iter(&self) -> impl Iterator<Item = &Mounted<T>> {
        core::iter::successors(self.head.get().map(|m| &**m), |m| {
            m.next.get().map(|n| &**n)
        })
    }

    fn active(&self) -> Option<&Mounted<T>> {
        let n = self.active.load(Ordering::Acquire);
        n.checked_sub(1).and_then(|i| self.iter().nth(i))
    }

    /// Makes `name` the active mod, indexing it with `load` on its first mount. The previous mod is
    /// removed first, so a failed load leaves the install alone.
    fn initialize(&self, name: &str, load: impl FnOnce() -> Result<T>) -> Result<()> {
        let _lock = self.mounting.lock();
        self.remove();
        let i = match self.iter().position(|m| m.name == name) {
            Some(i) => i,
            None => {
                let node = Box::new(Mounted {
                    name: name.to_owned(),
                    layer: load()?,
                    next: Once::new(),
                });
                let n = self.iter().count();
                let tail = self.iter().last().map_or(&self.head, |m| &m.next);
                // Appends hold `mounting`, so the tail's link is empty.
                tail.call_once(|| node);
                n
            }
        };
        self.active.store(i + 1, Ordering::Release);
        self.stamp.fetch_add(1, Ordering::Release);
        Ok(())
    }

    fn remove(&self) {
        self.active.store(0, Ordering::Release);
        self.stamp.fetch_add(1, Ordering::Release);
    }
}

/// Mounted archives and their entries by resource path (a later archive wins). Keys are leaked, one block
/// per archive (a mod's index lives for the process, see the module doc).
#[derive(Default)]
struct Files {
    archives: Vec<Archive>,
    /// Entry count before each archive: `starts[a] + e` is the entry's slot in `slots`.
    starts: Vec<u32>,
    index: HashMap<&'static str, (u32, u32)>,
    /// One per entry, 0 until a consumer stores its value there ([`Vfs::entry_slot`]).
    slots: Vec<AtomicU64>,
}

impl Files {
    /// Every `*.arc` directly in `dir` (`FileSystem::AddSource`).
    fn mount_dir(&mut self, dir: &str) -> Result<()> {
        for p in files_with_ext(dir, "arc") {
            self.mount(&p)?;
        }
        Ok(())
    }

    fn mount(&mut self, file: &str) -> Result<()> {
        let arc = Archive::open(file)?;
        let prefix = path::file_stem(file).to_ascii_lowercase();
        let ai = self.archives.len() as u32;
        let mut keys = String::with_capacity(
            arc.entries
                .iter()
                .map(|e| prefix.len() + 1 + e.name.len())
                .sum(),
        );
        let spans: Vec<_> = arc
            .entries
            .iter()
            .map(|e| {
                let from = keys.len();
                keys.push_str(&prefix);
                keys.push('/');
                keys.extend(e.name.chars().map(|c| match c {
                    '\\' => '/',
                    c => c.to_ascii_lowercase(),
                }));
                from..keys.len()
            })
            .collect();
        let keys: &'static str = keys.leak();
        for (ei, span) in spans.into_iter().enumerate() {
            self.index.insert(&keys[span], (ai, ei as u32));
        }
        self.starts.push(self.slots.len() as u32);
        self.slots
            .extend(arc.entries.iter().map(|_| AtomicU64::new(0)));
        self.archives.push(arc);
        Ok(())
    }

    fn get(&self, key: &str) -> Option<(&Archive, &crate::arc::Entry, &AtomicU64)> {
        let &(a, e) = self.index.get(key)?;
        let arc = &self.archives[a as usize];
        let slot = &self.slots[(self.starts[a as usize] + e) as usize];
        Some((arc, &arc.entries[e as usize], slot))
    }
}

pub struct Vfs {
    pub root: String,
    base: Files,
    mods: Mods<Files>,
}

impl Vfs {
    pub fn open(root: &str) -> Result<Self> {
        let root = root.to_owned();
        let mut base = Files::default();
        for layer in LAYERS {
            base.mount_dir(&path::join(&path::join(&root, layer), "resources"))?;
        }
        Ok(Self {
            root,
            base,
            mods: Mods::default(),
        })
    }

    /// `Engine::InitializeMod(name)`'s resources: the archives of [`mod_layers`] win over the
    /// install's until [`Vfs::remove_mod`] or the next mod. A missing mod folder is an error;
    /// the Crucible's expansion packs stay optional.
    pub fn initialize_mod(&self, name: &str) -> Result<()> {
        anyhow::ensure!(
            !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':']),
            "bad mod name {name}"
        );
        let layers = mod_layers(name);
        let dir = path::join(&self.root, &layers[0]);
        anyhow::ensure!(
            anvil_platform::fs::is_dir(&dir),
            "mod folder not found: {dir}"
        );
        self.mods.initialize(name, || {
            let mut files = Files::default();
            for layer in &layers {
                files.mount_dir(&path::join(&path::join(&self.root, layer), "resources"))?;
            }
            Ok(files)
        })
    }

    /// `Engine::RemoveModDirectory`: back to the install's files.
    pub fn remove_mod(&self) {
        self.mods.remove();
    }

    pub fn active_mod(&self) -> Option<&str> {
        self.mods.active().map(|m| m.name.as_str())
    }

    /// A counter bumped on every mount / unmount. Capture it before reading mod-dependent data
    /// and re-check after: unchanged means no swap happened mid-read, so a cache entry keyed by
    /// [`Self::active_mod`] is safe to keep (a name-only re-check is fooled by a swap away and back).
    pub fn mod_stamp(&self) -> u64 {
        self.mods.stamp.load(Ordering::Acquire)
    }

    fn entry(&self, key: &str) -> Option<(&Archive, &crate::arc::Entry, &AtomicU64)> {
        self.mods
            .active()
            .and_then(|m| m.layer.get(key))
            .or_else(|| self.base.get(key))
    }

    pub fn exists(&self, path: &str) -> bool {
        self.entry(&normalized(path)).is_some()
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let (arc, e, _) = self
            .entry(&normalized(path))
            .with_context(|| format!("resource not found: {path}"))?;
        arc.read(e)
    }

    /// The archive entry of `path` and its per-entry slot: 0 until a consumer stores a value there (a
    /// derived fact of the file, e.g. [`crate::inventory::bitmap_footprint`]). The slot belongs to the
    /// mounted layer the entry came from, so a mod swap never mixes values up.
    pub(crate) fn entry_slot(
        &self,
        path: &str,
    ) -> Option<(&Archive, &crate::arc::Entry, &AtomicU64)> {
        self.entry(&normalized(path))
    }

    /// A seekable reader of a resource (the file [`Vfs::read`] would return), decoding only what is read.
    pub fn open_entry(&self, path: &str) -> Result<crate::arc::EntryReader> {
        let (arc, e, _) = self
            .entry(&normalized(path))
            .with_context(|| format!("resource not found: {path}"))?;
        arc.open_entry(e)
    }

    pub fn paths(&self) -> impl Iterator<Item = &'static str> {
        merged_keys(&self.base.index, self.mods.active().map(|m| &m.layer.index))
    }
}

/// The base layer's keys, then the mod layer's keys the base does not have.
fn merged_keys<'a, V>(
    base: &'a HashMap<&'static str, V>,
    layer: Option<&'a HashMap<&'static str, V>>,
) -> impl Iterator<Item = &'static str> {
    let extra = layer
        .into_iter()
        .flat_map(|l| l.keys())
        .filter(|k| !base.contains_key(**k));
    base.keys().chain(extra).copied()
}

/// One slot per record of a database: the decoded record, or `None` when it
/// does not decode; filled on first use (see [`Database::get`]).
type RecordSlots = Box<[Once<Option<Box<Record>>>]>;

/// A layer's record of each interned name, resolved on the name's first lookup ([`Database::get_sym`]):
/// 0 unresolved, 1 not in the layer, else 2 + `database << RECORD_BITS | record`. Chunks of [`CHUNK_LEN`]
/// are allocated on first use; a racing resolve stores the same value.
struct SymSlots(Box<[Once<Box<[AtomicU32]>>]>);

const RECORD_BITS: u32 = 26;

impl Default for SymSlots {
    fn default() -> Self {
        Self((0..MAX_CHUNKS).map(|_| Once::new()).collect())
    }
}

/// Loaded `.arz` databases and their records by name (a later database replaces whole records).
struct Records {
    /// The layer id of its records' [`Slot`]s.
    layer: u32,
    /// Each database's first dense record slot.
    first: Vec<u32>,
    dbs: Vec<Arz>,
    index: HashMap<&'static str, (u32, u32)>,
    by_sym: SymSlots,
    /// Decoded records, kept: one slot per record of each database, filled on first use
    /// (`None`: the record does not decode). A filled slot is read without a lock.
    cache: Vec<RecordSlots>,
}

impl Records {
    fn new() -> Self {
        Self {
            layer: arz::alloc_layer(),
            first: Vec::new(),
            dbs: Vec::new(),
            index: HashMap::default(),
            by_sym: SymSlots::default(),
            cache: Vec::new(),
        }
    }

    /// Indexes `db`'s records over the earlier databases'.
    fn push(&mut self, db: Arz) {
        let di = self.dbs.len() as u32;
        for (ri, h) in db.records.iter().enumerate() {
            let name = db.record_name(h);
            let key = match normalized(name) {
                Cow::Borrowed(_) => name,
                Cow::Owned(k) => k.leak(),
            };
            self.index.insert(key, (di, ri as u32));
        }
        let first = self
            .first
            .last()
            .map_or(0, |&f| f + self.cache.last().map_or(0, |c| c.len() as u32));
        self.first.push(first);
        self.cache
            .push(db.records.iter().map(|_| Once::new()).collect());
        arz::set_layer_len(self.layer, first + db.records.len() as u32);
        self.dbs.push(db);
    }

    /// The record `key` if this layer has it: `Some(None)` when it does not decode.
    fn get(&self, key: &str) -> Option<Option<&Record>> {
        let &(d, r) = self.index.get(key)?;
        Some(self.record(d, r))
    }

    /// [`Self::get`] by interned name: one array read once resolved.
    fn get_sym(&self, sym: Sym) -> Option<Option<&Record>> {
        let i = sym.index();
        let chunk = self.by_sym.0[i >> CHUNK_SHIFT]
            .call_once(|| (0..CHUNK_LEN).map(|_| AtomicU32::new(0)).collect());
        let slot = &chunk[i & (CHUNK_LEN - 1)];
        let mut v = slot.load(Ordering::Relaxed);
        if v == 0 {
            v = self.index.get(sym.as_str()).map_or(1, |&(d, r)| {
                debug_assert!(r < 1 << RECORD_BITS && d < 32);
                2 + (d << RECORD_BITS | r)
            });
            slot.store(v, Ordering::Relaxed);
        }
        let v = v.checked_sub(2)?;
        Some(self.record(v >> RECORD_BITS, v & ((1 << RECORD_BITS) - 1)))
    }

    fn record(&self, d: u32, r: u32) -> Option<&Record> {
        let db = &self.dbs[d as usize];
        self.cache[d as usize][r as usize]
            .call_once(|| {
                let mut rec = db.decode(&db.records[r as usize]).ok()?;
                rec.set_slot(Slot {
                    layer: self.layer,
                    index: self.first[d as usize] + r,
                });
                Some(Box::new(rec))
            })
            .as_deref()
    }
}

/// All `.arz` databases merged; later layers replace whole records.
pub struct Database {
    base: Records,
    mods: Mods<Records>,
}

impl Database {
    /// The install's records in `Engine::LoadMainDatabase` order: `database/database.arz`, then
    /// `gdx1/database/gdx1.arz` .. `gdx3` (names matched ignoring case), a layer without its file
    /// adding nothing; other `.arz` files there are not loaded, as in the engine.
    /// PORT: the `/basemods` switch (mounts `mods/` over the install, loads `mods/database.arz`
    /// last) is not ported.
    pub fn open(root: &str) -> Result<Self> {
        let mut base = Records::new();
        for layer in LAYERS {
            let name = if layer.is_empty() { "database" } else { layer };
            if let Some(p) = named_arz(&path::join(&path::join(root, layer), "database"), name) {
                base.push(Arz::open(&p)?);
            }
        }
        Ok(Self {
            base,
            mods: Mods::default(),
        })
    }

    /// `Engine::InitializeMod(name)`'s records: `<layer>/database/<layer name>.arz` of each
    /// [`mod_layers`] (under `root`) replace the install's until [`Database::remove_mod`] or the
    /// next mod. `LoadDatabase` opens only that file: a layer without it adds nothing (the engine
    /// logs "Unable to open database archive" and mounts the mod anyway). A missing mod folder is
    /// an error. Returns the other `.arz` files of the mod's database folders (a misnamed mod
    /// database) for the caller to warn about; only on the first mount.
    pub fn initialize_mod(&self, root: &str, name: &str) -> Result<Vec<String>> {
        anyhow::ensure!(
            !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':']),
            "bad mod name {name}"
        );
        let layers = mod_layers(name);
        let dir = path::join(root, &layers[0]);
        anyhow::ensure!(
            anvil_platform::fs::is_dir(&dir),
            "mod folder not found: {dir}"
        );
        let mut skipped = Vec::new();
        self.mods.initialize(name, || {
            let mut records = Records::new();
            for layer in &layers {
                let file = layer.rsplit('/').next().unwrap_or(layer);
                let dir = path::join(&path::join(root, layer), "database");
                let found = named_arz(&dir, file);
                if let Some(p) = &found {
                    records.push(Arz::open(p)?);
                }
                skipped.extend(
                    files_with_ext(&dir, "arz")
                        .into_iter()
                        .filter(|p| Some(p) != found.as_ref()),
                );
            }
            Ok(records)
        })?;
        Ok(skipped)
    }

    /// `Engine::RemoveModDirectory` + `ReloadDatabase`: back to the install's records.
    pub fn remove_mod(&self) {
        self.mods.remove();
    }

    pub fn active_mod(&self) -> Option<&str> {
        self.mods.active().map(|m| m.name.as_str())
    }

    pub fn get(&self, name: &str) -> Option<&Record> {
        let key = normalized(name);
        self.mods
            .active()
            .and_then(|m| m.layer.get(&key))
            .or_else(|| self.base.get(&key))
            .flatten()
    }

    /// [`Self::get`] for an interned name: no hashing once the name has been looked up.
    pub fn get_sym(&self, sym: Sym) -> Option<&Record> {
        self.mods
            .active()
            .and_then(|m| m.layer.get_sym(sym))
            .or_else(|| self.base.get_sym(sym))
            .flatten()
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        merged_keys(&self.base.index, self.mods.active().map(|m| &m.layer.index))
    }

    pub fn len(&self) -> usize {
        self.names().count()
    }

    pub fn is_empty(&self) -> bool {
        self.base.index.is_empty() && self.mods.active().is_none_or(|m| m.layer.index.is_empty())
    }
}
