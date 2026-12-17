//! gd-sim's data-test fixtures: the install's database and archives, opened
//! once per test binary. Missing data panics unless `GD_SKIP_DATA_TESTS=1`
//! (then None and the test skips): see [`gd_formats::testdata`].
use anvil_platform::sync::Once;
pub use gd_formats::testdata::*;
use gd_formats::vfs::{Database, Vfs};

pub fn db() -> Option<&'static Database> {
    static DB: Once<Database> = Once::new();
    let dir = game()?;
    Some(DB.call_once(|| Database::open(&dir).ok().expect("open the game database")))
}

pub fn vfs() -> Option<&'static Vfs> {
    static VFS: Once<Vfs> = Once::new();
    let dir = game()?;
    Some(VFS.call_once(|| Vfs::open(&dir).ok().expect("open the game archives")))
}
