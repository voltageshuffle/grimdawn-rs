//! gd-sim's data-test fixtures: the install's database and archives, opened
//! once per test binary. Missing data panics unless `GD_SKIP_DATA_TESTS=1`
//! (then None and the test skips): see [`gd_formats::testdata`].
use alloc::sync::Arc;
pub use gd_formats::testdata::*;
use gd_formats::vfs::{Database, Vfs};
use spin::Once;

pub fn db() -> Option<Arc<Database>> {
    static DB: Once<Arc<Database>> = Once::new();
    let dir = game()?;
    Some(
        DB.call_once(|| Arc::new(Database::open(&dir).expect("open the game database")))
            .clone(),
    )
}

pub fn vfs() -> Option<Arc<Vfs>> {
    static VFS: Once<Arc<Vfs>> = Once::new();
    let dir = game()?;
    Some(
        VFS.call_once(|| Arc::new(Vfs::open(&dir).expect("open the game archives")))
            .clone(),
    )
}
