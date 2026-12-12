//! The sound file cache ([`Sounds`]) and its background preload.
//!
//! Files live in the engine's sound bank (`anvil_sound::bank`), one slot per loaded file; the cache keeps their ids
//! in [`FileSlot`]s by file id. A file stays loaded while a creature holds it ([`Held`]) or it is among the
//! recently used (`Sounds::recent`, up to 96 MB); once neither, it is freed as soon as no voice reads it any more
//! (PORT: the engine unloads a sound 5 s after its last release). A voice reads the bank slot until the game thread
//! has dropped it (the grave drain in `mixer::mix`), which is what lets a slot be freed.
//!
//! Preload: [`preload_sounds`] warms the cache in background tasks when a creature spawns or the player's equipment /
//! skills change (`SoundPak::PreLoad`). The creature holds what was preloaded for it ([`HeldSounds`]) until it goes
//! or its kit changes. A one-shot whose file is not loaded starts its read in the background and plays when it
//! lands ([`Sounds::file_or_fetch`]); so do event / boss music and conversation voice-overs, whose sound entity
//! exists from the start and gets its voice then ([`start_2d`], [`AwaitedFile`]). Only the main menu and the
//! credits read their music on the spot ([`Sounds::file`]).
use super::Sounds;
use super::listener::{SoundClass, sound};
use super::mixer::{BUFFER_BYTES, OnEnd, VoiceStart, attach_voice, voice_of};
use super::pak::ENGINE_HZ;
use crate::prelude::*;
use anvil_sound::bank::{self, Pcm};
use gd_formats::sym::Sym;
use gd_game_core::data::GameData;

/// The recently used files stay loaded up to 96 MB (file bytes + decoded samples).
const RECENT_BUDGET: usize = 96 << 20;

/// [`Sounds::file_of_sym`] of a path that was never asked for.
pub(super) const NO_FILE: u32 = u32::MAX;

/// A loaded sound file and how the engine plays it (`pak::playback_speed`). `sound` is its bank slot: valid until the
/// cache frees it, so a caller turns it into a voice ([`voice_of`], which takes its hold) before the cache next changes.
#[derive(Clone, Copy)]
pub struct Loaded {
    pub(super) sound: u32,
    /// The WAV's own sample rate; `None` for an `.ogg` (a stream).
    pub rate: Option<u32>,
    /// A one-channel file: only these become 3D buffers.
    pub mono: bool,
}

impl Loaded {
    pub fn speed(&self, freq: f32) -> f32 {
        super::pak::playback_speed(freq, self.rate)
    }
}

/// A file read off the game thread: its bytes, the samples of a small WAV, and what the path says of it.
pub(super) struct Fetched {
    bytes: Vec<u8>,
    pcm: Option<(Vec<f32>, u16, u32)>,
    rate: Option<u32>,
    mono: bool,
}

/// What the cache knows of a file.
#[derive(Clone, Copy)]
enum FileState {
    /// Never read, or gone.
    Unread,
    /// Failed to load: stays so until [`Sounds::clear`].
    Failed,
    Loaded(Loaded),
}

/// A file's cache slot, by id.
pub(super) struct FileSlot {
    key: Sym,
    state: FileState,
    in_flight: bool,
    /// Creature holds ([`Hold`] and [`Held`] entries) of the loaded file.
    holds: u32,
    /// The file is in `Sounds::recent`.
    recent: bool,
    /// The `Recent::clock` of its last use.
    stamp: u64,
    /// File bytes + decoded samples of the loaded file.
    cost: usize,
}

/// The files used last, kept loaded up to [`RECENT_BUDGET`]; the least recently used goes first.
#[derive(Default)]
pub(super) struct Recent {
    ids: Vec<u32>,
    clock: u64,
    used: usize,
}

/// On a creature: marks that [`Sounds::held`] holds the files preloaded for it ([`preload_sounds`]).
#[derive(Component)]
pub(crate) struct HeldSounds;

/// A preload for `owner`: the files it has (each counted in its slot's `holds`), and the ids still read in the
/// background.
pub(super) struct Hold {
    owner: Entity,
    files: Vec<u32>,
    waiting: Vec<u32>,
}

/// The files kept loaded for a creature until it goes or its kit changes.
pub(super) struct Held {
    owner: Entity,
    files: Vec<u32>,
}

impl Sounds {
    /// Cached files still loaded and their bytes (file + decoded samples).
    #[cfg(feature = "dev")]
    pub fn footprint(&self) -> (usize, usize) {
        self.files
            .iter()
            .filter(|f| matches!(f.state, FileState::Loaded(_)))
            .fold((0, 0), |(n, bytes), f| (n + 1, bytes + f.cost))
    }

    /// Drops every loaded sound, pak fact, pending preload and waiting one-shot (the mounted mod changed). A sound
    /// a voice still reads is freed once it is done.
    pub fn clear(&mut self) {
        for f in &mut self.files {
            if let FileState::Loaded(l) = f.state
                && !bank::free(l.sound)
            {
                self.limbo.push(l.sound);
            }
            f.state = FileState::Unread;
            f.in_flight = false;
            f.holds = 0;
            f.recent = false;
        }
        self.recent = Recent::default();
        self.idle.clear();
        self.paks.clear();
        self.pak_files.clear();
        self.pak_weights.clear();
        self.holds.clear();
        self.held.clear();
        self.preload.clear();
        self.pending.clear();
    }

    /// The id of the file at `path`.
    pub fn file_id(&mut self, path: &str) -> u32 {
        let sym = Sym::new(path);
        let at = sym.index();
        if at >= self.file_of_sym.len() {
            self.file_of_sym.resize(Sym::count().max(at + 1), NO_FILE);
        }
        if self.file_of_sym[at] == NO_FILE {
            self.file_of_sym[at] = self.files.len() as u32;
            self.files.push(FileSlot {
                key: sym,
                state: FileState::Unread,
                in_flight: false,
                holds: 0,
                recent: false,
                stamp: 0,
                cost: 0,
            });
        }
        self.file_of_sym[at]
    }

    /// `Some(file)` while file `id` is loaded, `Some(None)` for a file that failed to load, `None` when it was never
    /// read or has gone.
    fn cached(&self, id: u32) -> Option<Option<Loaded>> {
        match self.files[id as usize].state {
            FileState::Unread => None,
            FileState::Failed => Some(None),
            FileState::Loaded(l) => Some(Some(l)),
        }
    }

    /// Stores the file read for `id` (`None`: unreadable) in the bank. A file that is already loaded stays.
    fn install(&mut self, id: u32, fetched: Option<Fetched>) -> Option<Loaded> {
        let slot = &mut self.files[id as usize];
        if let FileState::Loaded(l) = slot.state {
            return Some(l);
        }
        let stored = fetched.and_then(|f| {
            let cost = f.bytes.len() + f.pcm.as_ref().map_or(0, |p| p.0.len() * 4);
            let pcm = f.pcm.map(|(samples, channels, rate)| Pcm {
                samples: samples.into_boxed_slice(),
                channels,
                rate,
            });
            let sound = bank::insert(f.bytes.into_boxed_slice(), pcm);
            if sound.is_none() {
                warn!("sound {}: the sound bank is full", slot.key);
            }
            sound.map(|sound| {
                slot.cost = cost;
                Loaded {
                    sound,
                    rate: f.rate,
                    mono: f.mono,
                }
            })
        });
        slot.state = stored.map_or(FileState::Failed, FileState::Loaded);
        stored
    }

    /// Marks file `id` the latest used, adding it to the recent set if new and dropping the least recently used
    /// files over the budget (never the latest one).
    fn keep(&mut self, id: u32) {
        let recent = &mut self.recent;
        recent.clock += 1;
        let slot = &mut self.files[id as usize];
        slot.stamp = recent.clock;
        if slot.recent {
            return;
        }
        slot.recent = true;
        recent.used += slot.cost;
        recent.ids.push(id);
        while recent.used > RECENT_BUDGET && recent.ids.len() > 1 {
            let oldest = recent
                .ids
                .iter()
                .enumerate()
                .min_by_key(|(_, i)| self.files[**i as usize].stamp)
                .map_or(0, |(at, _)| at);
            let gone = recent.ids.swap_remove(oldest);
            let f = &mut self.files[gone as usize];
            f.recent = false;
            recent.used -= f.cost;
            if f.holds == 0 {
                self.idle.push(gone);
            }
        }
    }

    /// A creature let go of file `id`.
    fn unhold(&mut self, id: u32) {
        let f = &mut self.files[id as usize];
        f.holds -= 1;
        if f.holds == 0 && !f.recent {
            self.idle.push(id);
        }
    }

    /// Frees the sounds nobody wants (neither held nor recent) that no voice reads any more.
    fn sweep(&mut self) {
        self.limbo.retain(|&sound| !bank::free(sound));
        let files = &mut self.files;
        self.idle.retain(|&id| {
            let f = &mut files[id as usize];
            let FileState::Loaded(l) = f.state else {
                return false;
            };
            if f.holds != 0 || f.recent {
                return false;
            }
            if bank::free(l.sound) {
                f.state = FileState::Unread;
                return false;
            }
            true
        });
    }

    /// The sound file at `path`, read on first use (a WAV not preloaded streams).
    pub fn file(&mut self, data: &GameData, path: &str) -> Option<Loaded> {
        let id = self.file_id(path);
        let loaded = match self.cached(id) {
            Some(hit) => hit,
            None => {
                let key = self.files[id as usize].key;
                let fetched = match data.vfs.read(key.as_str()) {
                    Ok(bytes) => Some(fetch_of(key.as_str(), bytes, false)),
                    Err(e) => {
                        warn!("sound {key}: {e:#}");
                        None
                    }
                };
                self.install(id, fetched)
            }
        };
        if loaded.is_some() {
            self.keep(id);
        }
        loaded
    }

    /// [`Sounds::fetch`] of the file at `path`.
    pub fn file_or_fetch(&mut self, data: &GameData, path: &str) -> Result<Loaded, bool> {
        let id = self.file_id(path);
        self.fetch(data, id)
    }

    /// File `id` when it is loaded. Otherwise its read starts in the background and this returns
    /// `Err(true)` while it is on its way, `Err(false)` for a file that failed to load: a one-shot never reads the
    /// archive on the game thread.
    pub fn fetch(&mut self, data: &GameData, id: u32) -> Result<Loaded, bool> {
        match self.cached(id) {
            Some(Some(l)) => {
                self.keep(id);
                Ok(l)
            }
            Some(None) => Err(false),
            None => {
                let slot = &mut self.files[id as usize];
                if !slot.in_flight {
                    slot.in_flight = true;
                    let (key, data) = (slot.key, *data);
                    self.preload.push(anvil_tasks::Job::spawn(move || {
                        let fetched = data
                            .vfs
                            .read(key.as_str())
                            .inspect_err(|e| warn!("sound {key}: {e:#}"))
                            .ok()
                            .map(|b| fetch_of(key.as_str(), b, true));
                        vec![(id, fetched)]
                    }));
                }
                Err(true)
            }
        }
    }

    /// Preloads the sound files `ids` for `owner` (`SoundPak::PreLoad`): the loaded ones at once, the rest read in
    /// a background task (one read per file however many owners wait for it); [`collect_preload`] hands `owner` the
    /// whole set ([`HeldSounds`]), replacing its older one.
    fn warm(&mut self, data: &GameData, owner: Entity, ids: &mut Vec<u32>) {
        ids.sort_unstable();
        ids.dedup();
        let mut hold = Hold {
            owner,
            files: Vec::new(),
            waiting: Vec::new(),
        };
        let mut todo = Vec::new();
        for &id in ids.iter() {
            let slot = &mut self.files[id as usize];
            match slot.state {
                FileState::Loaded(_) => {
                    slot.holds += 1;
                    hold.files.push(id);
                    continue;
                }
                FileState::Failed => continue,
                FileState::Unread => {}
            }
            if !slot.in_flight {
                slot.in_flight = true;
                todo.push((id, slot.key));
            }
            hold.waiting.push(id);
        }
        if let Some(old) = self.holds.iter().position(|h| h.owner == owner) {
            let old = self.holds.remove(old);
            for id in old.files {
                self.unhold(id);
            }
        }
        self.holds.push(hold);
        if todo.is_empty() {
            return;
        }
        let data = *data;
        self.preload.push(anvil_tasks::Job::spawn(move || {
            todo.into_iter()
                .map(|(id, key)| {
                    let fetched = data
                        .vfs
                        .read(key.as_str())
                        .ok()
                        .map(|b| fetch_of(key.as_str(), b, true));
                    (id, fetched)
                })
                .collect()
        }));
    }
}

/// A 2D sound entity whose file was still being read when it started ([`start_2d`]): it exists, and counts as
/// playing, from that frame, and [`start_awaited`] gives it its voice when the file lands (PORT: a few frames late).
#[derive(Component)]
pub(super) struct AwaitedFile {
    id: u32,
    hz: f32,
}

/// Spawns a 2D sound of `class` playing the file at `path` once (`end` when it ends) at the engine frequency `hz`:
/// at once when the file is loaded, else when its background read lands ([`AwaitedFile`]). `None` for a file that
/// cannot be read.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
pub(super) fn start_2d(
    commands: &mut Commands,
    data: &GameData,
    sounds: &mut Sounds,
    path: &str,
    hz: f32,
    class: SoundClass,
    volume: f32,
    end: OnEnd,
) -> Option<Entity> {
    let id = sounds.file_id(path);
    let file = match sounds.fetch(data, id) {
        Ok(f) => Some(f),
        Err(true) => None,
        Err(false) => return None,
    };
    // The speed of a file still on its way is set when it lands.
    let speed = file.as_ref().map_or(1.0, |f| f.speed(hz));
    let e = commands.spawn(sound(class, volume, end, speed)).id();
    match file {
        Some(f) => attach_voice(commands, e, voice_of(f, false, None)),
        None => {
            commands.entity(e).put(AwaitedFile { id, hz });
        }
    }
    Some(e)
}

/// Starts the [`AwaitedFile`] sounds whose file landed ([`collect_preload`]); one whose file failed goes.
pub(super) fn start_awaited(
    mut commands: Commands,
    data: Res<GameData>,
    sounds: &mut Sounds,
    mut waiting: Query<(Entity, &AwaitedFile, &mut VoiceStart)>,
) {
    for (e, w, mut start) in &mut waiting {
        match sounds.fetch(&data, w.id) {
            Ok(f) => {
                start.speed = f.speed(w.hz);
                commands.entity(e).try_strip::<AwaitedFile>();
                attach_voice(&mut commands, e, voice_of(f, false, None));
            }
            Err(true) => {}
            Err(false) => commands.entity(e).try_despawn(),
        }
    }
}

/// A sound file read: the path and its header say how it plays (`SoundManager::Load`: `.ogg` streams, everything
/// else a RIFF WAVE); `decode` makes the samples of a WAV of at most [`BUFFER_BYTES`], played from memory.
fn fetch_of(key: &str, bytes: Vec<u8>, decode: bool) -> Fetched {
    let wav = anvil_sound::wav::parse(&bytes);
    let rate = (!key.ends_with(".ogg")).then(|| wav.as_ref().map_or(ENGINE_HZ as u32, |w| w.rate));
    let mono = wav.is_some_and(|w| w.channels == 1);
    let pcm = (decode && rate.is_some() && bytes.len() <= BUFFER_BYTES)
        .then(|| anvil_sound::decode::wav_samples(&bytes))
        .flatten();
    Fetched {
        bytes,
        pcm,
        rate,
        mono,
    }
}

impl Sounds {
    /// A new session lets the recently played files go.
    fn forget_recent(&mut self) {
        for id in core::mem::take(&mut self.recent.ids) {
            let f = &mut self.files[id as usize];
            f.recent = false;
            if f.holds == 0 {
                self.idle.push(id);
            }
        }
        self.recent.used = 0;
    }
}

/// The sound cache clears on `model::ModChanged`. A new session lets the recently played files go.
pub(super) fn reset_sounds(
    mut mod_changed: MessageReader<gd_game_core::data::ModChanged>,
    mut sounds: ResMut<Sounds>,
    mut fresh: gd_game_core::session::NewSession,
) {
    if fresh.begun() {
        sounds.forget_recent();
    }
    if mod_changed.read().last().is_some() {
        sounds.clear();
    }
}

/// Once a frame: frees the sounds nobody wants, lets go of the files held for creatures that are gone, lands the
/// finished background reads and completes the preloads whose files all arrived.
pub(super) fn collect_preload(
    mut commands: Commands,
    sounds: &mut Sounds,
    alive: &Query<(), With<HeldSounds>>,
) {
    let sounds = &mut *sounds;
    sounds.sweep();
    let mut i = 0;
    while i < sounds.held.len() {
        if alive.contains(sounds.held[i].owner) {
            i += 1;
        } else {
            for id in sounds.held.swap_remove(i).files {
                sounds.unhold(id);
            }
        }
    }
    if sounds.holds.is_empty() && sounds.preload.is_empty() {
        return;
    }
    let mut landed: Vec<(u32, Option<Loaded>)> = Vec::new();
    let mut i = 0;
    while i < sounds.preload.len() {
        if let Some(result) = sounds.preload[i].poll() {
            sounds.preload.swap_remove(i);
            for (id, fetched) in result {
                sounds.files[id as usize].in_flight = false;
                let loaded = sounds.install(id, fetched);
                if loaded.is_some() {
                    sounds.keep(id);
                }
                landed.push((id, loaded));
            }
        } else {
            i += 1;
        }
    }
    let mut i = 0;
    while i < sounds.holds.len() {
        let h = &mut sounds.holds[i];
        let files = &mut sounds.files;
        h.waiting
            .retain(|id| match landed.iter().find(|(l, _)| l == id) {
                Some((_, loaded)) => {
                    if loaded.is_some() {
                        files[*id as usize].holds += 1;
                        h.files.push(*id);
                    }
                    false
                }
                // Still read, or dropped by a mod change.
                None => files[*id as usize].in_flight,
            });
        if !h.waiting.is_empty() {
            i += 1;
            continue;
        }
        let Hold { owner, files, .. } = sounds.holds.remove(i);
        commands.entity(owner).try_put(HeldSounds);
        if let Some(old) = sounds.held.iter().position(|h| h.owner == owner) {
            for id in sounds.held.swap_remove(old).files {
                sounds.unhold(id);
            }
        }
        sounds.held.push(Held { owner, files });
    }
}

/// A creature's `CharacterSounds` paks warmed when it spawns.
const CHARACTER_PAKS: [&str; 22] = [
    "voxSound",
    "deathSound1",
    "deathSound2",
    "deathSound3",
    "impactSound",
    "attackSound",
    "swipeSound",
    "stunSound",
    "criticalHitSound",
    "specialAttackSound1",
    "specialAttackSound2",
    "specialAttackSound3",
    "specialAttackSound4",
    "lowHealthSound",
    "footGrass",
    "footDirt",
    "footSand",
    "footSnow",
    "footStone",
    "footWood",
    "footWater",
    "footMud",
];

/// The own record's callback sounds (no form override).
const CALLBACK_PAKS: [&str; 8] = [
    "genericSound1",
    "genericSound2",
    "genericSound3",
    "genericSound4",
    "bodyFallSound",
    "voiceSound1",
    "voiceSound2",
    "voiceSound3",
];

/// Warms the sound cache for new creatures and the player's kit (`SoundPak::PreLoad`): a creature's
/// `CharacterSounds` paks, callback sounds, weapons and effective skills when it spawns or its equipment changes.
pub(super) fn preload_sounds(
    data: Res<GameData>,
    sounds: &mut Sounds,
    new_chars: Query<Entity, Added<gd_game_core::character::Character>>,
    chars: Query<&gd_game_core::character::Character>,
    mut holdings: gd_game::combat_sounds::Holdings,
    mut equip: MessageReader<gd_game_core::inventory::EquipmentChanged>,
    loadouts: Query<&gd_game_core::player::Loadout>,
) {
    let mut owners: Vec<Entity> = new_chars.iter().collect();
    owners.extend(equip.read().map(|ev| ev.player));
    if owners.is_empty() {
        return;
    }
    owners.sort_unstable();
    owners.dedup();
    let mut paks: Vec<&'static str> = Vec::new();
    let mut ids: Vec<u32> = Vec::new();
    for e in owners {
        paks.clear();
        if let Ok(c) = chars.get(e) {
            for slot in CHARACTER_PAKS {
                paks.extend(gd_game::char_sounds::sound(&data, c, slot));
            }
            if let Some(rec) = data.db.get_sym(c.record) {
                paks.extend(
                    CALLBACK_PAKS
                        .iter()
                        .filter_map(|k| rec.str(k).filter(|s| !s.is_empty())),
                );
            }
        }
        // `Holdings::of` includes the shown weapon enchantment's swipe / hit paks
        // (`WeaponEnchantmentPak::Load`).
        paks.extend(gd_game::combat_sounds::weapon_sound_paks(
            &data,
            &holdings.of(e),
        ));
        if let Ok(loadout) = loadouts.get(e) {
            for (skill, _) in &loadout.effective_skills(data.db, data.skill_trees()).skills {
                gd_game::combat_sounds::skill_sound_paks(&data, *skill, &mut paks);
            }
        }
        ids.clear();
        for &p in &paks {
            if let Some(info) = sounds.pak(&data, p) {
                ids.extend_from_slice(sounds.pak_variants(&info));
            }
        }
        sounds.warm(&data, e, &mut ids);
    }
}
