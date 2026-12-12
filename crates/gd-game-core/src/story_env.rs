//! The script host's [`DataEnv`](gd_story::story::lua::DataEnv) hook that needs gd-sim's `items::resolve`.
use gd_formats::inventory::{Footprint, bitmap_footprint};
use gd_formats::vfs::{Database, Vfs};

/// The bag footprint of a new item of `record`; 1×1 without a readable bitmap, as the inventory sizes it.
pub fn item_footprint(db: &Database, vfs: &Vfs, record: &str) -> Option<Footprint> {
    let item = gd_formats::save::item::Item {
        base_name: record.into(),
        ..Default::default()
    };
    let r = gd_sim::items::resolve::resolve(db, &item)?;
    Some(bitmap_footprint(vfs, r.bitmap).unwrap_or(Footprint { w: 1, h: 1 }))
}
