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
//! i - 1). PORT: files decode in `anvil_sound::decode` (PCM WAV and Ogg Vorbis) and the bus plays through an
//! output stream on the selected `soundDevice`; Apply reopens it without dropping the voice queue.
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]
#![allow(clippy::type_complexity)] // engine query tuples

#[cfg(test)]
anvil_platform::test_entry!();

/// The ECS-core surface this crate uses (see `gd_game_core::prelude`), plus the small camera/window
/// crates: no render stack.
pub mod prelude {
    pub use anvil_app::time::Time;
    pub use anvil_app::{EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_platform::log::{debug, info, warn};
    pub use anvil_platform::math::Float as _;
    pub use anvil_platform::prelude::*;
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::transform::prelude::*;
}

use crate::prelude::*;
use anvil_platform::collections::HashMap;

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
                    (frame::start_of_frame, sessions::boss_and_event_music).chain(),
                    (
                        frame::sessions_and_voices,
                        frame::requests_and_loops
                            .after(gd_game_actors::combat_sounds::CombatSoundsSet)
                            .after(gd_game_actors::casting::CastingSet),
                        frame::emitters_and_preload,
                    )
                        .chain(),
                )
                    .chain(),
            )
            .add_systems(
                PostUpdate,
                (
                    pak::character_callbacks
                        .after(gd_game_core::character::CharacterStage::Animate),
                    mixer::reap_voices,
                ),
            )
            .add_systems(Last, mixer::mix);
    }
}

#[derive(Default)]
pub struct Sounds {
    /// File ids by interned path (`Sym::index`): a file's id is its index in `files` for good (a mod change only
    /// empties the slots).
    file_of_sym: Vec<u32>,
    /// Each file's state, its bank slot when loaded, and who keeps it loaded.
    files: Vec<cache::FileSlot>,
    /// The last files used, kept loaded up to a budget.
    recent: cache::Recent,
    /// Loaded files nobody keeps (not recent, not held) that a voice still reads: freed once it is done.
    idle: Vec<u32>,
    /// Bank slots of files dropped by a mod change that a voice still reads.
    limbo: Vec<u32>,
    /// `SoundPak` records by name address and length; cleared with the files on a mod change. Every variant of
    /// every pak (file id, `weightN`) lies in `pak_files` / `pak_weights`.
    paks: HashMap<(usize, usize), Option<pak::PakInfo>>,
    pak_files: Vec<u32>,
    pak_weights: Vec<u32>,
    pub listener: listener::Listener,
    preload: Vec<anvil_tasks::Job<Vec<(u32, Option<cache::Fetched>)>>>,
    /// `cache::collect_preload`'s scratch: the files landed this frame.
    landed: Vec<(u32, Option<cache::Loaded>)>,
    holds: Vec<cache::Hold>,
    held: Vec<cache::Held>,
    pending: Vec<pak::PendingPlay>,
    /// The mixer's voice inbox (this side pushes) and the finished voices it hands back to be dropped here: the
    /// audio thread never frees.
    bus: Option<anvil_sound::mix::VoiceTx>,
    grave: Option<anvil_sound::mix::VoiceRx>,
    starter: anvil_sound::mix::VoiceStarter,
    /// Owns the mixing state and the voices; moved to the new device on a `soundDevice` change.
    bus_out: Option<mixer::BusSink>,
}
anvil_ecs::resources!(Sounds);
