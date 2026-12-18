//! Test support: where the data tests find the game, and their rule for missing data.
//! Runtime code never uses it.
//!
//! The install is `GD_ROOT` ([`game_dir`]; there is no default). Data tests get their inputs
//! through [`require`] (or [`game`]): a missing file, or an unset `GD_ROOT`, **panics** with what
//! is missing; with `GD_SKIP_DATA_TESTS=1` it returns None and the test skips. Files a test writes
//! go in a [`TempDir`].
use anvil_platform::fmt::Hex;
use anvil_platform::{env, fs, path, time};
use anvil_platform::{format, string::String};

pub fn game_dir() -> Option<String> {
    env::var(c"GD_ROOT")
}

/// True when `GD_SKIP_DATA_TESTS=1`: data tests skip instead of failing on
/// missing data.
pub fn skip_data_tests() -> bool {
    env::var(c"GD_SKIP_DATA_TESTS").is_some_and(|v| v == "1")
}

/// `path` when it exists; else None under `GD_SKIP_DATA_TESTS=1`, otherwise a
/// panic naming it.
pub fn require(path: &str) -> Option<String> {
    if fs::exists(path) {
        return Some(String::from(path));
    }
    if skip_data_tests() {
        return None;
    }
    panic!()
}

/// The game install ([`game_dir`]) when its database is there (see [`require`]). An unset `GD_ROOT`
/// panics like a missing file (None under `GD_SKIP_DATA_TESTS=1`).
pub fn game() -> Option<String> {
    let Some(dir) = game_dir() else {
        if skip_data_tests() {
            return None;
        }
        panic!();
    };
    require(&path::join(&dir, "database"))?;
    Some(dir)
}

/// A fresh folder under the system temp dir that a test owns: removed with
/// everything in it when the guard drops, also when the test panics. Only
/// folders made by [`TempDir::new`] in this run are ever removed.
pub struct TempDir(String);

impl TempDir {
    /// Creates `<tmp>/<prefix>-<run>-<n>` (a new, empty folder); `<run>` is the start time of this test binary,
    /// which tells concurrent runs apart (a taken name is skipped anyway).
    pub fn new(prefix: &str) -> Self {
        use anvil_platform::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        static RUN: anvil_platform::sync::LazyLock<u64> =
            anvil_platform::sync::LazyLock::new(|| time::unix_now().as_nanos());
        // `TEMP` on Windows, `TMPDIR` or `/tmp` elsewhere.
        let tmp = env::var(c"TEMP")
            .or_else(|| env::var(c"TMPDIR"))
            .unwrap_or_else(|| String::from("/tmp"));
        loop {
            let path = path::join(
                &tmp,
                &format!(
                    prefix,
                    "-",
                    Hex(*RUN),
                    "-",
                    N.fetch_add(1, Ordering::Relaxed)
                ),
            );
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == fs::ErrorKind::AlreadyExists => continue,
                Err(_) => panic!(),
            }
        }
    }

    pub fn path(&self) -> &str {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _removed = fs::remove_dir_all(&self.0);
    }
}
