//! The mixer ([`BusState`]): every sound entity's [`Voice`] is summed in blocks of [`BLOCK`] frames on the audio
//! thread, and an output stream (`output`) on the selected device plays that one stereo stream at [`OUT_HZ`]
//! ([`start_bus`]). A `soundDevice` change reopens the stream without dropping the voice queue or the playing voices
//! ([`switch_device`]).
//!
//! WAVs up to [`BUFFER_BYTES`] are decoded once, in the background, and play from memory (the engine's sound
//! buffers); `.ogg` files and bigger WAVs are decoded while they play (the engine's streams), a looped one's next
//! pass from a decoder built on the game thread ([`Spare`]). PORT: the pitch / rate conversion is linear
//! interpolation. 2D sounds (music, ambient loops, dialog, stereo files: the engine's `Play2D` / `StartStream`)
//! pass through without ear gains.
use super::Sounds;
use super::cache::Loaded;
use super::decode::Decoder;
use super::devices::{self, AudioDevices};
use super::listener::{BaseVolume, SoundClass, VOICES, sound};
use super::output::{self, OUT_HZ};
use super::ring::{self, Rx, Tx};
use crate::prelude::*;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use gd_game_core::options::GameOptions;
use gd_game_core::pause::GamePause;
use gd_platform::sync::Mutex;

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
            ctl.done.store(true, Ordering::Relaxed);
        }
    });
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
    attach_voice(commands, e, Voice3d::of(file, looped, None));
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

/// The two ears' gains of one playing 3D voice (distance gain × pan, `Listener::gains`), shared with the mixing
/// thread; they scale the voice's clamped volume.
#[derive(Clone, Default)]
pub struct EarGains(Arc<[AtomicU32; 2]>);

impl EarGains {
    pub(super) fn set(&self, g: [f32; 2]) {
        self.0[0].store(g[0].to_bits(), Ordering::Relaxed);
        self.0[1].store(g[1].to_bits(), Ordering::Relaxed);
    }

    fn get(&self) -> [f32; 2] {
        [
            f32::from_bits(self.0[0].load(Ordering::Relaxed)),
            f32::from_bits(self.0[1].load(Ordering::Relaxed)),
        ]
    }
}

#[derive(Clone)]
pub(super) struct Pcm {
    pub(super) samples: Arc<[f32]>,
    pub(super) channels: u16,
    pub(super) rate: u32,
}

/// One file to play: a mono one heard in 3D (`ears` Some), or a 2D one (music, ambient loops, stereo files: `ears`
/// None, the samples pass through). `looped` repeats the file inside the voice.
pub struct Voice3d {
    file: super::cache::SoundFile,
    pcm: Option<Pcm>,
    looped: bool,
    ears: Option<EarGains>,
    /// Samples the game pushes as it makes them ([`LiveAudio`]); the other fields are then unused.
    live: Option<LiveAudio>,
}

impl Voice3d {
    pub(super) fn of(file: Loaded, looped: bool, ears: Option<EarGains>) -> Self {
        Voice3d {
            file: file.file,
            pcm: file.pcm,
            looped,
            ears,
            live: None,
        }
    }

    /// The mixer's side of the voice, played at `speed` (the file's rate × `speed`; the mixer divides by its own rate
    /// when it takes the voice, `BusState::mix_block`); a looped stream also gets the decoder of its next pass
    /// ([`Spare`]).
    fn start(self, ctl: Arc<VoiceCtl>, speed: f32) -> Option<(BusVoice, Option<Arc<Spare>>)> {
        if let Some(live) = self.live {
            let rate = live.0.rate;
            let voice = BusVoice {
                ctl,
                src: Src::Live(LiveSrc::new(live.0)),
                channels: 2,
                step: rate as f64 * speed as f64,
                looped: false,
                ears: None,
                gain: None,
            };
            return Some((voice, None));
        }
        let mut spare = None;
        let (src, channels, rate) = match self.pcm {
            Some(p) => (
                Src::Pcm {
                    samples: p.samples,
                    at: 0.0,
                },
                p.channels,
                p.rate,
            ),
            None => {
                let dec = self.file.decoder()?;
                let (channels, rate) = (dec.channels(), dec.rate());
                if self.looped {
                    spare = Some(Arc::new(Spare {
                        slot: Mutex::new(Some(self.file.decoder()?)),
                        fresh: AtomicBool::new(true),
                        file: self.file,
                    }));
                }
                (
                    Src::Stream(Box::new(Stream {
                        dec,
                        spare: spare.clone(),
                        cur: [0.0; 2],
                        next: [0.0; 2],
                        at: 0.0,
                        primed: false,
                        last: false,
                    })),
                    channels,
                    rate,
                )
            }
        };
        let voice = BusVoice {
            ctl,
            src,
            channels: channels.max(1) as usize,
            step: rate as f64 * speed as f64,
            looped: self.looped,
            ears: self.ears,
            gain: None,
        };
        Some((voice, spare))
    }
}

/// A looped stream's decoder for its next pass: built on the game thread ([`refill_spares`]), never on the audio
/// thread, and swapped in by the mixer at the loop's seam. After the swap the slot holds the spent decoder until the
/// refill drops it.
struct Spare {
    file: super::cache::SoundFile,
    slot: Mutex<Option<Decoder>>,
    /// The slot holds an unused decoder.
    fresh: AtomicBool,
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

/// What the game sets of a playing voice and what the mixer reports back.
struct VoiceCtl {
    /// Linear gain (f32 bits).
    volume: AtomicU32,
    paused: AtomicBool,
    /// Set when the game drops the [`Voice`]: the mixer lets it go.
    stopped: AtomicBool,
    done: AtomicBool,
}

impl Default for VoiceCtl {
    /// Paused at zero volume until [`mix`] starts it.
    fn default() -> Self {
        VoiceCtl {
            volume: AtomicU32::new(0),
            paused: AtomicBool::new(true),
            stopped: AtomicBool::new(false),
            done: AtomicBool::new(false),
        }
    }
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
        self.ctl.volume.store(v.to_bits(), Ordering::Relaxed);
    }

    fn set_paused(&self, paused: bool) {
        self.ctl.paused.store(paused, Ordering::Relaxed);
    }

    fn finished(&self) -> bool {
        self.ctl.done.load(Ordering::Relaxed)
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.ctl.stopped.store(true, Ordering::Relaxed);
    }
}

/// Frames mixed at a time (5.8 ms at 44.1 kHz); a voice's volume and pan changes ramp across one.
const BLOCK: usize = 256;

/// A WAV of at most this many bytes (24 s of 16-bit 44.1 kHz mono) is decoded once when loaded and played from
/// memory; a bigger one, and every `.ogg`, is decoded while it plays.
pub(super) const BUFFER_BYTES: usize = 4 << 20;

/// The game's mixer: every voice summed in blocks of [`BLOCK`] frames into one endless stereo span at the device's
/// rate ([`OUT_HZ`]). Shared behind a mutex so a device switch ([`open_bus`]) keeps the voices. The audio thread never
/// allocates or frees: new voices arrive through `inbox`, finished ones leave through `grave` to be dropped by the
/// game thread ([`mix`]).
pub(super) struct BusState {
    inbox: Rx<BusVoice>,
    grave: Tx<BusVoice>,
    voices: Vec<BusVoice>,
    /// The current block, interleaved stereo; the [`Pump`] copies it out one block at a time.
    out: Box<[f32]>,
}

impl BusState {
    fn mix_block(&mut self) {
        let BusState {
            inbox,
            grave,
            voices,
            out,
        } = self;
        // The voice list never grows past its capacity; the rest waits in the inbox.
        while voices.len() < VOICES * 4
            && let Some(mut v) = inbox.pop()
        {
            v.step /= OUT_HZ as f64;
            voices.push(v);
        }
        out.fill(0.0);
        // Order does not matter (a sum). A finished voice waits for room in `grave`.
        let mut i = 0;
        while i < voices.len() {
            let v = &mut voices[i];
            if !v.ctl.done.load(Ordering::Relaxed) && !v.mix(out) {
                v.ctl.done.store(true, Ordering::Relaxed);
            }
            if v.ctl.done.load(Ordering::Relaxed) && grave.has_room() {
                let pushed = grave.push(voices.swap_remove(i)).is_ok();
                debug_assert!(pushed);
            } else {
                i += 1;
            }
        }
    }
}

/// The output callback's side of the mixer: one [`BLOCK`]-frame span at a time out of the shared [`BusState`],
/// written to the stereo stream.
struct Pump {
    state: Arc<Mutex<BusState>>,
    out: Box<[f32]>,
    at: usize,
}

impl Pump {
    fn new(state: Arc<Mutex<BusState>>) -> Pump {
        Pump {
            state,
            out: vec![0.0; BLOCK * 2].into_boxed_slice(),
            at: BLOCK * 2,
        }
    }

    fn fill(&mut self, out: &mut [f32]) {
        let mut done = 0;
        while done < out.len() {
            if self.at == self.out.len() {
                let mut s = self.state.lock();
                s.mix_block();
                for (d, v) in self.out.iter_mut().zip(s.out.iter()) {
                    // max/min, not clamp: a NaN sample becomes -1.0 instead of reaching the device.
                    #[allow(clippy::manual_clamp)]
                    {
                        *d = v.max(-1.0).min(1.0);
                    }
                }
                self.at = 0;
            }
            let n = (out.len() - done).min(self.out.len() - self.at);
            out[done..done + n].copy_from_slice(&self.out[self.at..self.at + n]);
            self.at += n;
            done += n;
        }
    }
}

pub struct BusVoice {
    ctl: Arc<VoiceCtl>,
    src: Src,
    /// The file's channels; a mono file feeds both sides, a wider one its first two.
    channels: usize,
    /// File frames per output frame: the file's rate × speed / the mixer's (file frames per second while the voice
    /// waits in the inbox: [`BusState::mix_block`] divides by [`OUT_HZ`] when it takes the voice).
    step: f64,
    looped: bool,
    ears: Option<EarGains>,
    /// The gains the last block ended at (the ramp's start).
    gain: Option<[f32; 2]>,
}

enum Src {
    /// A decoded WAV; `at` is the position in frames.
    Pcm {
        samples: Arc<[f32]>,
        at: f64,
    },
    Stream(Box<Stream>),
    Live(LiveSrc),
}

impl BusVoice {
    /// Adds this voice's next block to `out` (interleaved stereo), its gains ramping from the last block's to the
    /// current volume × ears; false once the file ended or the game let the voice go.
    fn mix(&mut self, out: &mut [f32]) -> bool {
        if self.ctl.stopped.load(Ordering::Relaxed) {
            return false;
        }
        if self.ctl.paused.load(Ordering::Relaxed) {
            return true;
        }
        let vol = f32::from_bits(self.ctl.volume.load(Ordering::Relaxed));
        let to = match &self.ears {
            Some(e) => {
                let [l, r] = e.get();
                [l * vol, r * vol]
            }
            None => [vol, vol],
        };
        let from = self.gain.replace(to).unwrap_or(to);
        let n = (out.len() / 2) as f32;
        let ramp = Ramp {
            gain: from,
            step: [(to[0] - from[0]) / n, (to[1] - from[1]) / n],
        };
        match &mut self.src {
            Src::Pcm { samples, at } => mix_pcm(
                samples,
                self.channels,
                at,
                self.step,
                self.looped,
                out,
                ramp,
            ),
            Src::Stream(s) => s.mix(self.channels, self.step, self.looped, out, ramp),
            Src::Live(l) => l.mix(self.step, out, ramp),
        }
    }
}

/// Interleaved stereo samples the game pushes while a voice plays them (the video's soundtrack, decoded as the
/// file is read): [`spawn_live`]. The voice ends once [`LiveAudio::close`] was called and the queue ran dry; an
/// empty queue before that is silence that holds the position. [`LiveAudio::played`] is the clock a video follows
/// (`SoundManager::GetExternalStreamTime`): it only advances while the voice is mixed, so the game's pause stops it.
#[derive(Clone)]
pub struct LiveAudio(Arc<Live>);

struct Live {
    queue: Mutex<alloc::collections::VecDeque<f32>>,
    closed: AtomicBool,
    /// Frames taken from the queue.
    pulled: core::sync::atomic::AtomicU64,
    rate: u32,
}

impl LiveAudio {
    pub fn new(rate: u32) -> Self {
        LiveAudio(Arc::new(Live {
            queue: Mutex::new(Default::default()),
            closed: AtomicBool::new(false),
            pulled: Default::default(),
            rate,
        }))
    }

    pub fn push(&self, samples: &[f32]) {
        self.0.queue.lock().extend(samples);
    }

    pub fn close(&self) {
        self.0.closed.store(true, Ordering::Relaxed);
    }

    pub fn played(&self) -> f32 {
        self.0.pulled.load(Ordering::Relaxed) as f32 / self.0.rate as f32
    }
}

/// A [`LiveAudio`] voice: [`Stream::mix`]'s interpolation over the queue.
pub struct LiveSrc {
    live: Arc<Live>,
    cur: [f32; 2],
    next: [f32; 2],
    at: f64,
    /// Frames loaded into `cur` / `next` (0 to 2).
    have: u8,
    last: bool,
}

enum Pulled {
    Frame([f32; 2]),
    Wait,
    End,
}

impl LiveSrc {
    fn new(live: Arc<Live>) -> Self {
        LiveSrc {
            live,
            cur: [0.0; 2],
            next: [0.0; 2],
            at: 0.0,
            have: 0,
            last: false,
        }
    }

    /// The queue's next frame; `q` is the locked [`Live::queue`].
    fn pull(live: &Live, q: &mut alloc::collections::VecDeque<f32>) -> Pulled {
        match (q.pop_front(), q.pop_front()) {
            (Some(l), Some(r)) => {
                live.pulled.fetch_add(1, Ordering::Relaxed);
                Pulled::Frame([l, r])
            }
            _ if live.closed.load(Ordering::Relaxed) => Pulled::End,
            // A lone sample (the decoder pushes whole frames) stays unplayed.
            _ => Pulled::Wait,
        }
    }

    /// The queue is locked for the whole block, not per frame.
    fn mix(&mut self, step: f64, out: &mut [f32], ramp: Ramp) -> bool {
        let live = &*self.live;
        let mut q = live.queue.lock();
        let [mut gl, mut gr] = ramp.gain;
        let [dl, dr] = ramp.step;
        let mut f = 0;
        while f < out.len() {
            if self.have < 2 {
                match Self::pull(live, &mut q) {
                    Pulled::Frame(fr) => {
                        self.cur = self.next;
                        self.next = fr;
                        self.have += 1;
                        continue;
                    }
                    Pulled::Wait => return true,
                    Pulled::End => return false,
                }
            }
            let t = self.at as f32;
            gl += dl;
            gr += dr;
            out[f] += (self.cur[0] + (self.next[0] - self.cur[0]) * t) * gl;
            out[f + 1] += (self.cur[1] + (self.next[1] - self.cur[1]) * t) * gr;
            f += 2;
            self.at += step;
            while self.at >= 1.0 {
                if self.last {
                    return false;
                }
                match Self::pull(live, &mut q) {
                    Pulled::Frame(fr) => {
                        self.cur = self.next;
                        self.next = fr;
                        self.at -= 1.0;
                    }
                    Pulled::Wait => {
                        // Hold the last frame until the decoder catches up.
                        self.at = 1.0;
                        return true;
                    }
                    Pulled::End => {
                        self.cur = self.next;
                        self.last = true;
                        self.at -= 1.0;
                    }
                }
            }
        }
        true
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
    let mut voice = Voice3d::of(
        Loaded {
            file: super::cache::SoundFile {
                bytes: Arc::from([]),
            },
            pcm: None,
            rate: None,
            mono: false,
        },
        false,
        None,
    );
    voice.live = Some(live);
    attach_voice(commands, e, voice);
    e
}

/// A block's left / right gains: `gain` before the first frame, + `step` each frame.
#[derive(Clone, Copy)]
struct Ramp {
    gain: [f32; 2],
    step: [f32; 2],
}

/// Adds decoded samples to `out` from frame position `at`, `step` frames per output frame, linearly interpolated;
/// false once a file that does not loop ended.
fn mix_pcm(
    s: &[f32],
    channels: usize,
    at: &mut f64,
    step: f64,
    looped: bool,
    out: &mut [f32],
    ramp: Ramp,
) -> bool {
    let frames = s.len() / channels;
    if frames == 0 {
        return false;
    }
    let len = frames as f64;
    let [mut gl, mut gr] = ramp.gain;
    let [dl, dr] = ramp.step;
    let mut pos = *at;
    let mut f = 0;
    while f < out.len() {
        let i = pos as usize;
        let t = (pos - i as f64) as f32;
        let j = if i + 1 < frames {
            i + 1
        } else if looped {
            0
        } else {
            i
        };
        let (a, b) = (i * channels, j * channels);
        let (la, lb) = (s[a], s[b]);
        let l = la + (lb - la) * t;
        let r = if channels > 1 {
            let (ra, rb) = (s[a + 1], s[b + 1]);
            ra + (rb - ra) * t
        } else {
            l
        };
        gl += dl;
        gr += dr;
        out[f] += l * gl;
        out[f + 1] += r * gr;
        f += 2;
        pos += step;
        if pos >= len {
            if !looped {
                return false;
            }
            pos %= len;
        }
    }
    *at = pos;
    true
}

/// A file decoded while it plays (`.ogg`, big WAVs): two frames kept for the interpolation, `at` the position between
/// them.
struct Stream {
    dec: Decoder,
    spare: Option<Arc<Spare>>,
    cur: [f32; 2],
    next: [f32; 2],
    at: f64,
    primed: bool,
    /// `next` is past the file's end (a stream that does not loop).
    last: bool,
}

impl Stream {
    /// The file's next frame (its first two channels; a mono one on both). A looped stream at its end swaps in the
    /// [`Spare`] decoder and goes on from the start; silence while the spare is not ready yet.
    fn frame(&mut self, channels: usize, looped: bool) -> Option<[f32; 2]> {
        let mut l = self.dec.next();
        if l.is_none() && looped {
            let swapped = self.spare.as_ref().is_some_and(|sp| {
                if !sp.fresh.load(Ordering::Acquire) {
                    return false;
                }
                let Some(mut slot) = sp.slot.try_lock() else {
                    return false;
                };
                let Some(d) = slot.as_mut() else {
                    return false;
                };
                core::mem::swap(&mut self.dec, d);
                sp.fresh.store(false, Ordering::Release);
                true
            });
            if !swapped {
                return Some([0.0; 2]);
            }
            l = self.dec.next();
        }
        let l = l?;
        let r = if channels > 1 {
            self.dec.next().unwrap_or(l)
        } else {
            l
        };
        for _ in 2..channels {
            self.dec.next();
        }
        Some([l, r])
    }

    fn advance(&mut self, channels: usize, looped: bool) {
        self.cur = self.next;
        match self.frame(channels, looped) {
            Some(f) => self.next = f,
            None => self.last = true,
        }
    }

    /// [`mix_pcm`] for a stream.
    fn mix(
        &mut self,
        channels: usize,
        step: f64,
        looped: bool,
        out: &mut [f32],
        ramp: Ramp,
    ) -> bool {
        if !self.primed {
            self.primed = true;
            let Some(f) = self.frame(channels, looped) else {
                return false;
            };
            self.next = f;
            self.advance(channels, looped);
        }
        let [mut gl, mut gr] = ramp.gain;
        let [dl, dr] = ramp.step;
        let mut f = 0;
        while f < out.len() {
            let t = self.at as f32;
            gl += dl;
            gr += dr;
            out[f] += (self.cur[0] + (self.next[0] - self.cur[0]) * t) * gl;
            out[f + 1] += (self.cur[1] + (self.next[1] - self.cur[1]) * t) * gr;
            f += 2;
            self.at += step;
            while self.at >= 1.0 {
                self.at -= 1.0;
                if self.last {
                    return false;
                }
                self.advance(channels, looped);
            }
        }
        true
    }
}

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
    sounds.bus_state = Some(Arc::new(Mutex::new(BusState {
        inbox,
        grave,
        voices: Vec::with_capacity(VOICES * 4),
        out: vec![0.0; BLOCK * 2].into_boxed_slice(),
    })));
    open_bus(sounds, devices, options.int("soundDevice"));
}

/// An output on `device` (None = the system default) mixing from `state`.
fn open_output(device: Option<&str>, state: &Arc<Mutex<BusState>>) -> Option<output::Output> {
    let mut pump = Pump::new(state.clone());
    output::open(device, Box::new(move |out| pump.fill(out)))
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
        .and_then(|id| open_output(Some(id), &state));
    if out.is_none() {
        if selected.is_some() {
            warn!("sound device failed to open; using the default");
        }
        opened = 0;
        out = open_output(None, &state);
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
        if sp.fresh.load(Ordering::Acquire) {
            continue;
        }
        let Some(dec) = sp.file.decoder() else {
            continue;
        };
        let mut slot = sp.slot.lock();
        *slot = Some(dec);
        sp.fresh.store(true, Ordering::Release);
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
    mut focus: MessageReader<gd_scene::window::WindowFocused>,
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
