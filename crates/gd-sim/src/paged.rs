//! A lock-free append-only table by small integer key, for values derived from one record per level.
//!
//! Two levels of lazily made `Once` cells ([`PAGE`] keys per page): a reader walks two array reads, a first use
//! makes the value once (a racing thread spins until it is published), and nothing is ever freed or moved, so
//! the `&T` stays valid for the process. A key past the table's end has no cell ([`Paged::get`] is `None`).
use anvil_platform::boxed::Box;
use anvil_platform::sync::Once;

const PAGE: usize = 16;

type Page<T> = [Once<Box<T>>; PAGE];

pub(crate) struct Paged<T, const PAGES: usize>(Box<[Once<Box<Page<T>>>; PAGES]>);

impl<T, const PAGES: usize> Default for Paged<T, PAGES> {
    fn default() -> Self {
        Self(Box::new([const { Once::new() }; PAGES]))
    }
}

impl<T: Send + Sync, const PAGES: usize> Paged<T, PAGES> {
    /// The value of `key`, made by `make` on first use; `None` past the table's end.
    #[inline]
    pub(crate) fn get(&self, key: usize, make: impl FnOnce() -> T) -> Option<&T> {
        let page = self.0.get(key / PAGE)?;
        let page = page.call_once(|| Box::new([const { Once::new() }; PAGE]));
        Some(page[key % PAGE].call_once(|| Box::new(make())))
    }
}
