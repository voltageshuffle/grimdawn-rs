//! The resolved data of items ([`ItemInfo`]: `gd_sim::items::resolve` and the bag footprint), memoised per exact
//! item by [`ItemInfos`], which [`crate::inventory::Inventory`] owns.
use anvil_platform::borrow::Cow;
use anvil_platform::boxed::Box;
use anvil_platform::hash::FixedState;
use anvil_platform::sync::atomic::{AtomicU32, Ordering::Relaxed};
use anvil_platform::vec::Vec;
use core::hash::BuildHasher;
use gd_formats::inventory::{Footprint, bitmap_footprint};
use gd_formats::save::item::Item;
use gd_formats::vfs::{Database, Vfs};
use gd_sim::items::{ResolvedItem, resolve};

/// Entries [`ItemInfos::trim`] lets live; a past-the-cap table is cleared whole by its next `trim`.
const MAX_ENTRIES: u32 = 4096;
/// Slots, a power of two: the table is at most a quarter full at [`MAX_ENTRIES`], so probes stay short.
const SLOTS: usize = 1 << 14;
/// Past this many entries nothing is added (a burst of new items between two trims); a lookup resolves afresh.
const SATURATED: u32 = (SLOTS as u32) / 4 * 3;

#[derive(Clone)]
pub struct ItemInfo {
    pub resolved: ResolvedItem,
    pub size: Footprint,
}

struct Entry {
    item: Item,
    /// `None`: the item's record is unknown.
    info: Option<ItemInfo>,
}

/// Memo of the resolved item per exact [`Item`] (every field), read through `&self`
/// by every system: open-addressed once-cell slots each owning its entry, so a hit is one hash, a short probe and
/// atomic loads, and resolves of different items run in parallel without a lock. Only `&mut` access frees entries
/// ([`Self::trim`]), so a borrowed [`ItemInfo`] never dangles.
pub struct ItemInfos {
    slots: Vec<anvil_platform::sync::Once<Box<Entry>>>,
    used: AtomicU32,
    db: &'static Database,
    vfs: &'static Vfs,
}

impl ItemInfos {
    pub fn new(db: &'static Database, vfs: &'static Vfs) -> Self {
        Self {
            slots: (0..SLOTS)
                .map(|_| anvil_platform::sync::Once::new())
                .collect(),
            used: AtomicU32::new(0),
            db,
            vfs,
        }
    }

    /// The item's resolved data and footprint, `None` for an unknown record. Owned only when the table is
    /// saturated.
    pub fn get(&self, item: &Item) -> Option<Cow<'_, ItemInfo>> {
        let mut i = FixedState.hash_one(item) as usize & (SLOTS - 1);
        loop {
            match self.slots[i].get() {
                Some(e) if e.item == *item => return e.info.as_ref().map(Cow::Borrowed),
                Some(_) => i = (i + 1) & (SLOTS - 1),
                None if self.used.load(Relaxed) >= SATURATED => {
                    return self.resolve(item).map(Cow::Owned);
                }
                None => {
                    let e = self.slots[i].call_once(|| {
                        self.used.fetch_add(1, Relaxed);
                        Box::new(Entry {
                            item: item.clone(),
                            info: self.resolve(item),
                        })
                    });
                    if e.item == *item {
                        return e.info.as_ref().map(Cow::Borrowed);
                    }
                    i = (i + 1) & (SLOTS - 1);
                }
            }
        }
    }

    fn resolve(&self, item: &Item) -> Option<ItemInfo> {
        resolve(self.db, item).map(|resolved| {
            let size =
                bitmap_footprint(self.vfs, resolved.bitmap).unwrap_or(Footprint { w: 1, h: 1 });
            ItemInfo { resolved, size }
        })
    }

    /// Whether [`Self::trim`] has work.
    pub fn over(&self) -> bool {
        self.used.load(Relaxed) > MAX_ENTRIES
    }

    /// Clears a table past [`MAX_ENTRIES`] (`&mut`: no borrowed entry is alive).
    pub fn trim(&mut self) {
        if self.over() {
            self.slots.fill_with(anvil_platform::sync::Once::new);
            *self.used.get_mut() = 0;
        }
    }
}
