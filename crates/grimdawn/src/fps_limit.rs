//! PORT: the `maxFPS` frame limiter (the engine has no frame-rate cap option; 0, the default, is
//! uncapped). A `Last` system sleeps out the rest of the frame's budget (1 / `maxFPS`); the deadline
//! advances by one budget per frame. A deadline already past skips the sleep and re-phases from now,
//! so no catch-up burst follows. The cap applies focused or not. Pacing sleeps only the bulk of the
//! remaining budget (minus a 2ms margin) and spin-loops the rest: Windows `sleep`
//! quantises to the ~15.6ms system timer tick, which alone would undershoot e.g. a 60 FPS cap to
//! ~50 FPS.
use crate::prelude::*;
use anvil_platform::time::{Instant, sleep};
use core::time::Duration;
use gd_formats::options::Opt;
use gd_game_core::options::GameOptions;

pub struct FpsLimitPlugin;

impl Plugin for FpsLimitPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Last, pace);
    }
}

fn pace(options: Res<GameOptions>, mut next: Local<Option<Instant>>) {
    let fps = options.int(Opt::MaxFPS);
    if fps <= 0 {
        *next = None;
        return;
    }
    let budget = Duration::from_secs_f64(1.0 / fps as f64);
    let now = Instant::now();
    let deadline = match *next {
        Some(t) if t > now => t,
        _ => now + budget,
    };
    let margin = Duration::from_millis(2);
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let left = deadline - now;
        if left > margin {
            sleep(left.saturating_sub(margin));
        } else {
            core::hint::spin_loop();
        }
    }
    *next = Some(deadline + budget);
}
