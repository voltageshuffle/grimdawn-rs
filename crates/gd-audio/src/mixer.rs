//! The game side of the mixer: every sound entity's [`Voice`] handle over `anvil_sound::mix`'s core, which sums the
//! voices on the audio thread and plays one stereo stream at [`OUT_HZ`] ([`start_bus`]). A `soundDevice` change
//! reopens the stream without dropping the voice queue or the playing voices ([`switch_device`]).
//!
//! WAVs up to [`BUFFER_BYTES`] are decoded once, in the background, and play from memory (the engine's sound
//! buffers); `.ogg` files and bigger WAVs are decoded while they play (the engine's streams), a looped one's next
//! pass from a decoder built on the game thread ([`Spare`]). 2D sounds (music, ambient loops, dialog, stereo
//! files: the engine's `Play2D` / `StartStream`) pass through without ear gains.
use super::Sounds;
use super::cache::Loaded;
use super::devices::{self, AudioDevices};
use super::listener::{BaseVolume, SoundClass, VOICES, sound};
use crate::prelude::*;
use alloc::sync::Arc;
use anvil_platform::sync::Mutex;
use anvil_sound::mix::{BusState, EarGains, LiveAudio, Spare, Voice3d, VoiceCtl, open_output};
use anvil_sound::output::{self, OUT_HZ};
use anvil_sound::ring;
use gd_game_core::options::GameOptions;
use gd_game_core::pause::GamePause;

/// The stream name the sound server shows for the game.
const APP_NAME: &core::ffi::CStr = c"Grim Dawn";

/// Gives `e` its [`Voice`] (as its [`VoiceStart`] says) and hands the voice to the mixer. A voice the mixer cannot
/// take (no audio device: its queue is never drained) ends at once.
pub(super) fn attach_voice(commands: &mut Commands, e: Entity, voice: Voice3d) {
    commands.queue(move |w: &mut World| {
        let Ok(mut entity) = w.get_entity_mut(e) else {
            return;
        };
        let Some(start) = entity.get::<VoiceStart>().copied() else {
            return;
        };
        let ctl = Arc::new(VoiceCtl::default());
        // A file that does not decode never reaches the mixer: its voice is over at once.
        let (bus_voice, spare) = match voice.start(ctl.clone(), start.speed) {
            Some((v, spare)) => (Some(v), spare),
            None => (None, None),
        };
        entity.insert(Voice {
            ctl: ctl.clone(),
            end: start.end,
            spare,
        });
        let sent = match (w.resource_mut::<Sounds>().bus.as_mut(), bus_voice) {
            (Some(inbox), Some(v)) => inbox.push(v).is_ok(),
            _ => false,
        };
        if !sent {
            ctl.finish();
        }
    });
}

/// The mixer's voice of a loaded sound file: a mono one heard in 3D (`ears` Some), or a 2D one.
pub(super) fn voice_of(file: Loaded, looped: bool, ears: Option<EarGains>) -> Voice3d {
    Voice3d::new(file.file, file.pcm, looped, ears)
}

/// A 2D file voice (menu / credits / weather music and loops), no pan; `looped` repeats inside the voice; the entity
/// stays when the file ends ([`OnEnd::Keep`]): the caller manages its lifetime.
pub fn spawn_2d(
    commands: &mut Commands,
    class: SoundClass,
    volume: f32,
    speed: f32,
    file: Loaded,
    looped: bool,
) -> Entity {
    let e = commands
        .spawn(sound(class, volume, OnEnd::Keep, speed))
        .id();
    attach_voice(commands, e, voice_of(file, looped, None));
    e
}

/// A sound fading out to silence, then despawned: `SoundManager::FadeSound` / `SoundManager::Update`
/// (`timeLeft -= min(dt, 100)`, volume = start × timeLeft / total).
#[derive(Component, Clone, Copy, Debug)]
#[component(clone_behavior = Ignore)]
pub struct Fade {
    from: f32,
    total_ms: f32,
    left_ms: f32,
}

impl Fade {
    pub fn out(from: f32, ms: f32) -> Self {
        Fade {
            from,
            total_ms: ms.max(1.0),
            left_ms: ms,
        }
    }
}

/// Runs the [`Fade`]s on virtual time (each step at most 100 ms, so a frame hitch cannot jump a fade).
pub(super) fn fade_sounds(
    mut commands: Commands,
    time: Res<Time>,
    mut q: Query<(Entity, &mut Fade, &mut BaseVolume)>,
) {
    let dt = (time.delta_secs() * 1000.0).min(100.0);
    for (e, mut f, mut v) in &mut q {
        f.left_ms -= dt;
        if f.left_ms <= 0.0 {
            commands.entity(e).try_despawn();
            continue;
        }
        v.0 = f.from * (f.left_ms / f.total_ms).clamp(0.0, 1.0);
    }
}

/// What becomes of a sound entity when its file ends: despawned (one-shots, freeing the voice slot), or kept (loops
/// and voices whose owner ends them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnEnd {
    Despawn,
    Keep,
}

/// How [`attach_voice`] starts the entity's [`Voice`].
#[derive(Component, Clone, Copy)]
#[component(clone_behavior = Ignore)]
pub struct VoiceStart {
    pub(super) end: OnEnd,
    pub(super) speed: f32,
}

/// A sound entity's voice in the mixer. Removing it (or despawning the entity) stops the voice.
#[derive(Component)]
pub struct Voice {
    ctl: Arc<VoiceCtl>,
    end: OnEnd,
    /// A looped stream's next-pass decoder, kept filled by [`refill_spares`].
    spare: Option<Arc<Spare>>,
}

/// A sound the game's pause does not hold: an interface sound (a button's, an item moved in a window, a spoken
/// refusal) or the soundtrack of a video, which sets the pause itself. [`mix`] pauses every other voice while
/// `GamePause::paused()`, whenever it started; the marker is set where the sound is requested
/// (`pak::start_named` for an unpositioned pak, [`spawn_live`]), never inferred from the moment it starts.
#[derive(Component)]
pub struct PlaysWhilePaused;

impl Voice {
    pub(super) fn set_volume(&self, v: f32) {
        self.ctl.set_volume(v);
    }

    fn set_paused(&self, paused: bool) {
        self.ctl.set_paused(paused);
    }

    fn finished(&self) -> bool {
        self.ctl.finished()
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.ctl.stop();
    }
}

/// A WAV of at most this many bytes (24 s of 16-bit 44.1 kHz mono) is decoded once when loaded and played from
/// memory; a bigger one, and every `.ogg`, is decoded while it plays.
pub(super) const BUFFER_BYTES: usize = 4 << 20;

/// The output stream playing the [`Pump`], kept in [`Sounds`] so it lives as long as the bus (dropping it stops
/// playback); `device` is the index actually opened (0 = the default device, also the fallback of one that failed to
/// open).
pub(super) struct BusSink {
    /// Behind a mutex only for `Sync` (the resource holding it): never locked.
    _out: Mutex<output::Output>,
    device: i32,
}

/// Starts the mixer: the voice inbox and the shared mixing state, then the output stream on the options'
/// `soundDevice` ([`open_bus`]).
pub(super) fn start_bus(sounds: &mut Sounds, options: Res<GameOptions>, devices: &AudioDevices) {
    let (inbox_tx, inbox) = ring::channel(VOICES * 4);
    let (grave, grave_rx) = ring::channel(VOICES * 4);
    sounds.bus = Some(inbox_tx);
    sounds.grave = Some(grave_rx);
    sounds.bus_state = Some(Arc::new(Mutex::new(BusState::new(
        inbox,
        grave,
        VOICES * 4,
    ))));
    open_bus(sounds, devices, options.int("soundDevice"));
}

/// Opens the bus's output on the `soundDevice` index (0 = system default) over the shared mixing state. A
/// selected device that fails to open falls back to the default device and is recorded as index 0; no output at
/// all leaves the bus silent. The voices survive the switch.
fn open_bus(sounds: &mut Sounds, devices: &AudioDevices, index: i32) {
    let Some(state) = sounds.bus_state.clone() else {
        return;
    };
    // The old output stops (its audio thread joined) before the new one pulls from the state.
    sounds.bus_out = None;
    let selected = devices::selected_output(devices, index);
    let mut opened = index;
    let mut out = selected
        .as_deref()
        .and_then(|id| open_output(APP_NAME, Some(id), &state));
    if out.is_none() {
        if selected.is_some() {
            warn!("sound device failed to open; using the default");
        }
        opened = 0;
        out = open_output(APP_NAME, None, &state);
    }
    let Some(out) = out else {
        warn!("no audio output device");
        return;
    };
    sounds.bus_out = Some(BusSink {
        _out: Mutex::new(out),
        device: opened,
    });
    info!("sound mixer at {OUT_HZ} Hz");
}

/// The options window's Apply changing `soundDevice`: reopens the bus's sink on the new device ([`open_bus`]).
pub(super) fn switch_device(
    options: Res<GameOptions>,
    devices: Res<AudioDevices>,
    sounds: &mut Sounds,
) {
    if !options.is_changed() {
        return;
    }
    let index = options.int("soundDevice");
    if sounds.bus_out.as_ref().is_some_and(|o| o.device == index) {
        return;
    }
    open_bus(sounds, &devices, index);
}

/// Finished voices despawned and the spare voices refilled, one system.
pub(super) fn reap_and_refill(a: (Commands, Query<(Entity, &Voice)>), b: Query<&Voice>) {
    reap_voices(a.0, a.1);
    refill_spares(b);
}

/// Builds a fresh next-pass decoder for every looped stream that used its [`Spare`] (off the audio thread; the spent
/// one is dropped here).
pub(super) fn refill_spares(voices: Query<&Voice>) {
    for sp in voices.iter().filter_map(|v| v.spare.as_ref()) {
        sp.refill();
    }
}

pub(super) fn reap_voices(mut commands: Commands, voices: Query<(Entity, &Voice)>) {
    for (e, v) in &voices {
        if v.end == OnEnd::Despawn && v.finished() {
            commands.entity(e).try_despawn();
        }
    }
}

/// Whether the window's focus loss silences the game: Grim Dawn.exe main loop `Game::MainLoop`: while the window
/// is not active and `(int)(inactiveUpdateRate * 30) <= 0` (default 0) it calls the window's deactivate handler
/// `Game::OnDeactivate` once (`PauseGameTime` in single player, `SoundManager::FastPause` = `Pause`: every playing
/// sound paused); regaining focus calls `Game::OnActivate` (`UnpauseGameTime` unless a menu pause holds,
/// `SoundManager::UnPause` unless game time is still paused). With a rate above 0 nothing is paused (the loop only
/// sleeps).
pub fn unfocused_mute(options: &GameOptions, focused: bool) -> bool {
    !focused && (options.float("inactiveUpdateRate") * 30.0) as i32 <= 0
}

/// The focus change ([`unfocused_mute`]) into `GamePause::unfocused`: the game time's pause and [`mix`]'s mute.
pub(super) fn focus_pause(
    mut focus: MessageReader<anvil_scene::window::WindowFocused>,
    options: Res<GameOptions>,
    mut pause: ResMut<GamePause>,
) {
    if let Some(f) = focus.read().last() {
        pause.unfocused = unfocused_mute(&options, f.focused);
    }
}

/// Volumes from the options, the game pause and the window focus. In `Last`, after every system that starts a
/// sound, so a sound started this frame plays from this frame's mix on. While the game is held every voice is
/// paused except those marked [`PlaysWhilePaused`]; an unfocused window pauses them all.
pub(super) fn mix(
    options: Res<GameOptions>,
    pause: Res<GamePause>,
    mut sounds: ResMut<Sounds>,
    q: Query<(
        Ref<Voice>,
        &SoundClass,
        Option<Ref<BaseVolume>>,
        Has<PlaysWhilePaused>,
    )>,
    mut held: Local<Option<(bool, bool)>>,
) {
    // Finished voices are dropped here, off the audio thread.
    if let Some(grave) = sounds.grave.as_mut() {
        while grave.pop().is_some() {}
    }
    let reread = sounds.listener.sync_volumes(&options);
    let l = &sounds.listener;
    let state = (pause.unfocused, pause.paused());
    let repause = *held != Some(state);
    *held = Some(state);
    for (voice, class, base, exempt) in &q {
        if let Some(b) = base
            && (reread || voice.is_changed() || b.is_changed())
        {
            voice.set_volume(l.voice_volume(*class, b.0));
        }
        if repause || voice.is_changed() {
            let play = !pause.unfocused && (exempt || !pause.paused());
            voice.set_paused(!play);
        }
    }
}

/// A 2D voice of pushed samples ([`LiveAudio`]), kept when it ends like [`spawn_2d`]'s. It plays while the game is
/// paused ([`PlaysWhilePaused`]): the video it belongs to is what pauses the game.
pub fn spawn_live(
    commands: &mut Commands,
    class: SoundClass,
    volume: f32,
    live: LiveAudio,
) -> Entity {
    let e = commands
        .spawn((sound(class, volume, OnEnd::Keep, 1.0), PlaysWhilePaused))
        .id();
    attach_voice(commands, e, Voice3d::live(live));
    e
}
