//! Returning freed memory to the system. The engine allocator (`anvil_platform::heap`) keeps emptied small-block
//! slabs with their pages and up to 64 MB of freed large blocks (over 64 KB) mapped for reuse, and never gives
//! pages back on free, so after a level unloads or a session ends the resident set would stay above what is live.
//! After such a free event (fewer loaded levels, lingering levels let go, a new `SessionEpoch`) and [`SETTLE`] of
//! real time with no level building or spawning (`StreamedMap::busy`), a background task runs `heap::trim`, which
//! gives those pages back. While streaming is busy the trim waits, so a travel's load reuses what its unload freed.
use crate::prelude::*;

/// How long after a free event, with streaming idle, the trim runs.
const SETTLE: anvil_platform::time::Duration = anvil_platform::time::Duration::from_secs(10);

pub struct HeapPlugin;

impl Plugin for HeapPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Last,
            trim_after_free.after(gd_game::levels::despawn_unloaded),
        );
    }
}

#[derive(Default)]
struct Trim {
    levels: usize,
    released: u64,
    due: Option<anvil_platform::time::Duration>,
    running: Option<anvil_tasks::Job<()>>,
}

/// Starts a trim [`SETTLE`] after a level unloaded, lingering levels were let go or a session ended, once streaming
/// is idle and unless the last one still runs.
fn trim_after_free(
    levels: Res<gd_game_core::levels::Levels>,
    lingering: Res<gd_world::Lingering>,
    streamed: Option<Res<gd_world::StreamedMap>>,
    epoch: Res<gd_game_core::session::SessionEpoch>,
    time: Res<RealTime>,
    mut trim: Local<Trim>,
) {
    let now = time.elapsed();
    let loaded = levels.loaded.len();
    let released = lingering.released();
    if loaded < trim.levels || released != trim.released || epoch.is_changed() {
        trim.due = Some(now + SETTLE);
    }
    (trim.levels, trim.released) = (loaded, released);
    if trim.due.is_some() && streamed.is_some_and(|s| s.busy()) {
        trim.due = Some(now + SETTLE);
        return;
    }
    if trim.due.is_none_or(|d| now < d) || trim.running.as_ref().is_some_and(|t| !t.is_finished()) {
        return;
    }
    trim.due = None;
    trim.running = Some(anvil_tasks::Job::spawn(anvil_platform::heap::trim));
}
