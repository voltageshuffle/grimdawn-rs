//! Sound: area music and ambience from the sector "ambient" layer under the listener (`sessions`), `SoundPak`
//! one-shots for gameplay (`pak`), placed and skill loops (`emitters`), conversation and NPC voices (`dialog`), all
//! summed by the module's own mixer (`mixer`) from the file cache (`cache`).
//!
//! Records: `MusicSession {tracks[], randomize}`, `AmbientSession {ambientLoop(+Volume),
//! {frequent,moderate,unique}Sound1..N, *MinTime/*MaxTime, *Volume, night* variants}`, `SoundPak {soundName1..N,
//! weight1..N, volume, volumeSet, fallOff, pitchUp/pitchStep, force2d}`.
//!
//! Volumes (`gd_game_core::options`): every sound has a [`SoundClass`]; its gain is `masterVolume` × the class's option
//! (`musicVolume`, `effectsVolume`, `ambientVolume`, `dialogVolume`). A voice plays at its own volume × that gain
//! clamped to 1 (DirectSound never amplifies); a 3D voice's distance gain and pan come on top.
//! A sound's voice starts paused at zero volume; `mixer::mix` runs in `Last`, sets the final volume and starts it
//! the same frame its event fires.
//!
//! Pause: `SoundManager::Pause` pauses every playing stream and every sound not flagged by
//! `SoundPak::EnablePauseHack`, and starts later unflagged ones at volume 0; UI widgets flag their sounds. PORT: a
//! pak played without a position ([`mixer::PlaysWhilePaused`]) and a video's soundtrack play during the pause;
//! every other voice is held and resumes in place. Session timers and fades run on virtual [`Time`]. While the
//! window is not focused every sound is paused.
//!
//! Devices: the options Audio tab lists output / input devices by name (index 0 = system default, i >= 1 = entry
//! i - 1). PORT: files decode in `decode` (PCM WAV and Ogg Vorbis) and the bus plays through an
//! output stream on the selected `soundDevice`; Apply reopens it without dropping the voice queue.
#![no_std]
#![allow(clippy::type_complexity)]
extern crate alloc;

/// The ECS-core surface this crate uses (see `gd_game_core::prelude`), plus the small camera/window
/// crates: no render stack.
pub mod prelude {
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{AddMsg, EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_base::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_platform::math::Float as _;
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::transform::prelude::*;
    pub use anvil_utils::prelude::*;
    pub use log::{debug, error, info, warn};
}

use crate::prelude::*;
use alloc::sync::Arc;
use anvil_platform::collections::{HashMap, HashSet};
use anvil_platform::sync::Mutex;

mod cache;
pub mod devices;
mod dialog;
mod emitters;
mod frame;
mod listener;
mod mixer;
mod pak;
mod sessions;

pub use emitters::{spawn_emitter, spawn_loop};
pub use listener::{BaseVolume, SoundClass};
pub use mixer::{Fade, spawn_2d, spawn_live};
pub use pak::{ENGINE_HZ, play_pak};
pub use sessions::Ambience;

pub struct GameAudioPlugin;

impl Plugin for GameAudioPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<Sounds>()
            .init_default::<Ambience>()
            .init_default::<devices::AudioDevices>()
            .add_systems(
                First,
                cache::reset_sounds.after(gd_game_core::data::DataReloadSet),
            )
            .add_systems(Startup, frame::start_audio)
            .add_systems(
                Update,
                // Two chained halves: the listener and landed files before any sound starts, a skill loop moved
                // before its emitter is heard.
                (
                    (frame::start_of_frame, sessions::boss_and_event_music).chain_ignore_deferred(),
                    (
                        frame::sessions_and_voices,
                        frame::requests_and_loops
                            .after(gd_game::combat_sounds::CombatSoundsSet)
                            .after(gd_game::casting::CastingSet),
                        frame::emitters_and_preload,
                    )
                        .chain_ignore_deferred(),
                )
                    .chain(),
            )
            .add_systems(
                PostUpdate,
                (
                    pak::character_callbacks
                        .after(gd_game_core::character::CharacterStage::Animate),
                    mixer::reap_and_refill,
                ),
            )
            .add_systems(Last, mixer::mix);
    }
}

#[derive(Resource, Default)]
pub struct Sounds {
    /// Held weakly: a playing voice or a creature's preloaded sounds keep a file.
    cache: HashMap<String, Option<cache::WeakLoaded>>,
    /// The last files used, held strongly.
    recent: gd_game_core::weak_cache::Recent<cache::Loaded>,
    /// The size at which the next new file drops the dead entries of `cache`.
    prune_at: usize,
    /// `SoundPak` records by name; cleared with the files on a mod change.
    paks: HashMap<String, Option<Arc<pak::PakInfo>>>,
    pub listener: listener::Listener,
    preload: Vec<anvil_tasks::Task<Vec<(String, Option<cache::Loaded>)>>>,
    in_flight: HashSet<String>,
    holds: Vec<cache::Hold>,
    pending: Vec<pak::PendingPlay>,
    /// The mixer's voice inbox (this side pushes) and the finished voices it hands back to be dropped here: the
    /// audio thread never frees.
    bus: Option<anvil_sound::ring::Tx<anvil_sound::mix::BusVoice>>,
    grave: Option<anvil_sound::ring::Rx<anvil_sound::mix::BusVoice>>,
    /// Shared with the output callback; survives a device switch.
    bus_state: Option<Arc<Mutex<anvil_sound::mix::BusState>>>,
    /// Reopened on a `soundDevice` change.
    bus_out: Option<mixer::BusSink>,
}
