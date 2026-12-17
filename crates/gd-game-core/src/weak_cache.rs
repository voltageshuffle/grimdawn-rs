//! Path-keyed caches of assets that do not keep them alive: an entry is found again while something outside the
//! cache holds a [`Handle`], and the asset is freed when the last holder drops it.
//!
//! PORT: the engine unloads a resource 5 s after its last release (Engine.dll `BaseResourceManager.unloadDelayMs`);
//! the port drops a value the moment its last user does. What has to stay warm holds the [`Handle`] itself, or sits in a
//! cache's [`Recent`] set.
use crate::prelude::*;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{Asset, Assets, Handle, WeakHandle};
use gd_formats::sym::Sym;

/// One path's entry: never loaded, failed, or the weak handle of the value loaded.
enum Slot<T> {
    Unseen,
    Failed,
    Loaded(WeakHandle<T>),
}

/// Values by interned path ([`Sym::index`] is the slot), held weakly, plus the last [`WeakCache::with_recent`]
/// values handed out held strongly. A file that failed to load stays failed until [`WeakCache::clear`]. The values
/// live in the type's [`Assets`]; the cache only names them.
pub struct WeakCache<T: Asset> {
    slots: Vec<Slot<T>>,
    recent: Recent<Handle<T>>,
}

pub const RECENT: usize = 64;

impl<T: Asset> Default for WeakCache<T> {
    fn default() -> Self {
        Self::with_recent(RECENT)
    }
}

impl<T: Asset> WeakCache<T> {
    pub fn with_recent(recent: usize) -> Self {
        Self {
            slots: Vec::new(),
            recent: Recent::new(recent),
        }
    }

    pub fn live(&self) -> usize {
        self.slots
            .iter()
            .filter(|s| matches!(s, Slot::Loaded(w) if w.is_alive()))
            .count()
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.recent.clear();
    }

    /// `Some(value)` for a live entry, `Some(None)` for a file that failed to load, `None` when the path was never
    /// loaded or its value has gone.
    pub fn get(&self, key: Sym) -> Option<Option<Handle<T>>> {
        match self.slots.get(key.index())? {
            Slot::Unseen => None,
            Slot::Failed => Some(None),
            Slot::Loaded(w) => w.upgrade().map(Some),
        }
    }

    /// Records `value` (`None`: the load failed) for `key`.
    pub fn insert(&mut self, key: Sym, value: Option<&Handle<T>>) {
        let i = key.index();
        if i >= self.slots.len() {
            self.slots.resize_with(i + 1, || Slot::Unseen);
        }
        self.slots[i] = match value {
            Some(h) => Slot::Loaded(h.downgrade()),
            None => Slot::Failed,
        };
    }

    pub fn insert_kept(&mut self, key: Sym, value: &Handle<T>) {
        self.insert(key, Some(value));
        self.recent.keep(value);
    }

    /// The value of `key`, made by `load` (added to `assets` and recorded) when it is not alive; kept warm either way.
    pub fn get_or_load(
        &mut self,
        assets: &mut Assets<T>,
        key: Sym,
        load: impl FnOnce() -> Option<T>,
    ) -> Option<Handle<T>> {
        match self.get_kept(key) {
            Some(hit) => hit,
            None => self.put(assets, key, load()),
        }
    }

    pub fn get_kept(&mut self, key: Sym) -> Option<Option<Handle<T>>> {
        let hit = self.get(key)?;
        if let Some(v) = &hit {
            self.recent.keep(v);
        }
        Some(hit)
    }

    /// Adds `value` to `assets` and records it for `key` (`None`: the load failed), kept warm.
    pub fn put(&mut self, assets: &mut Assets<T>, key: Sym, value: Option<T>) -> Option<Handle<T>> {
        let value = value.map(|v| assets.add(v));
        self.insert(key, value.as_ref());
        if let Some(v) = &value {
            self.recent.keep(v);
        }
        value
    }
}

pub const FRESH_FRAMES: u32 = 120;

/// Values a background load just finished, held strongly for [`FRESH_FRAMES`] until the polling waiter takes its own
/// hold: a burst of completions would otherwise push one out of the [`Recent`] set first and restart its load.
pub struct Fresh<T> {
    held: anvil_platform::collections::Deque<(u32, T)>,
    frame: u32,
}

impl<T> Default for Fresh<T> {
    fn default() -> Self {
        Self {
            held: Default::default(),
            frame: 0,
        }
    }
}

impl<T> Fresh<T> {
    pub fn tick(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        while self
            .held
            .front()
            .is_some_and(|(f, _)| self.frame.wrapping_sub(*f) > FRESH_FRAMES)
        {
            self.held.pop_front();
        }
    }

    pub fn hold(&mut self, value: T) {
        self.held.push_back((self.frame, value));
    }

    pub fn clear(&mut self) {
        self.held.clear();
    }
}

/// A shared value [`Recent`] tells apart by identity and charges against its budget.
pub trait Shared: Clone {
    const BUDGET: usize = RECENT;
    fn id(&self) -> usize;
    fn cost(&self) -> usize {
        1
    }
}

impl<T: Asset> Shared for Handle<T> {
    fn id(&self) -> usize {
        anvil_platform::collections::hash_one(Handle::id(self)) as usize
    }
}

/// The values a weak cache handed out last, held strongly up to a budget (summed [`Shared::cost`]); least recently
/// used goes first.
pub struct Recent<T> {
    entries: Vec<(T, u64)>,
    // Keys are hashes of asset ids, not dense ids: a hash table, not `IdMap`.
    slots: HashMap<usize, usize>,
    clock: u64,
    used: usize,
    budget: usize,
}

impl<T: Shared> Default for Recent<T> {
    fn default() -> Self {
        Self::new(T::BUDGET)
    }
}

impl<T> Recent<T> {
    pub fn new(budget: usize) -> Self {
        Self {
            entries: Vec::new(),
            slots: HashMap::default(),
            clock: 0,
            used: 0,
            budget,
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.slots.clear();
        self.used = 0;
    }
}

impl<T: Shared> Recent<T> {
    /// Marks `value` the latest, adding it if new and dropping the least recently used values over the budget (never
    /// the latest one).
    pub fn keep(&mut self, value: &T) {
        self.clock += 1;
        let id = value.id();
        if let Some(&i) = self.slots.get(&id) {
            self.entries[i].1 = self.clock;
            return;
        }
        self.used += value.cost();
        self.slots.insert(id, self.entries.len());
        self.entries.push((value.clone(), self.clock));
        while self.used > self.budget && self.entries.len() > 1 {
            let oldest = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.1)
                .map_or(0, |(i, _)| i);
            let (gone, _) = self.entries.swap_remove(oldest);
            self.slots.remove(&gone.id());
            if let Some(moved) = self.entries.get(oldest) {
                self.slots.insert(moved.0.id(), oldest);
            }
            self.used -= gone.cost();
        }
    }
}
