//! The area's music and ambient sessions, event and boss music.
//!
//! Music and ambient sessions run through the jukebox's crossfading channels (`gd_sim::jukebox`,
//! `Jukebox::Update` and `Load*Playlist`): a session change waits 5 s (music; the old music
//! plays on) or 1 s (ambient), then a 3 s linear crossfade; an empty record ends the session by fading out; music
//! tracks chain at random (never the same twice in a row) with no gap; an ambient session with `enableNightSounds`
//! reloads with its `night*` set when the day flips (at most every 10 s). Ambient one-shots: the first sound of each
//! class plays at once, then a wait of `min + rand % (max - min)` whole seconds after each sound. Event and boss music:
//! [`boss_and_event_music`]. Day or night is `AmbianceManager::GetIsDay`, the area's own cycle
//! (`render::env::Ambiance::is_day`).
use super::Sounds;
use super::listener::{BaseVolume, SoundClass, sound};
use super::mixer::{Fade, OnEnd, attach_voice};
use super::pak::{ENGINE_HZ, Positioned, numbered, start_voice};
use crate::prelude::*;
use anvil_sound::mix::Voice3d;
use gd_formats::arz::Record;
use gd_formats::map::sector::SectorEntry;
use gd_formats::sym::Sym;
use gd_game_core::camera::CameraFocus;
use gd_game_core::data::GameData;
use gd_game_core::save::MapLayout;
use gd_sim::jukebox::Channel;

/// The area's music and ambient sessions (`gd_sim::jukebox`); a session's players
/// ([`SessionSound`]) are keyed by slot.
#[derive(Default)]
pub struct Ambience {
    /// The record last loaded into each channel (`Some(None)`: the empty name, which ends the session).
    music_record: Option<Name>,
    ambient_record: Option<Name>,
    music: Channel,
    ambient: Channel,
    /// Per music session (slot id): the last track picked, and whether it waits for its file.
    last_track: Vec<(u32, usize, bool)>,
    /// Ms until the day / night flip is looked at again (`kDayNightChangeDelay`).
    day_night_wait: f32,
    /// The current ambient session's slot id, its `enableNightSounds`, and its one-shot classes
    /// (frequent, moderate, unique) in its day or night set.
    session_id: u32,
    night_sounds: bool,
    shot_classes: Option<[ShotClass; 3]>,
    loops: Vec<(u32, AmbientLoop)>,
    /// Per one-shot class: the sound playing and the countdown (ms).
    shots: [(Option<Entity>, f32); 3],
    /// (focus, region, menu scene) of the last probe.
    probed: Option<(Vec3, Option<usize>, bool)>,
    /// The sector layers' names there; boss music zone = sector type 3.
    sector_mapped: bool,
    sector_music: Name,
    sector_ambient: Name,
    sector_event: Name,
    in_boss_zone: bool,
    /// The event music last started, and those already played this session.
    last_event: Name,
    played_events: Vec<Sym>,
    /// The playing event music: its sound and its `EventMusicSession` record.
    event: Option<(Entity, Sym)>,
    /// The event session a boss session interrupted: `PlayBossMusic` only fades its sound and
    /// `StopBossMusic` replays it.
    held_event: Option<Sym>,
    boss: Option<Boss>,
    tracked: Vec<Entity>,
    pending_boss: Option<Entity>,
}
anvil_ecs::resources!(Ambience);

/// A record name, `None` for the empty one.
type Name = Option<Sym>;

fn name_of(s: &str) -> Name {
    (!s.is_empty()).then(|| Sym::new(s))
}

fn text(n: Name) -> &'static str {
    n.map_or("", Sym::as_str)
}

/// `BossMusicSession::Update`: intro, loop, then the boss death or player death stinger; each state's
/// sound is one entity.
struct Boss {
    name: &'static str,
    looping: Option<(&'static str, f32)>,
    boss_death: Option<(&'static str, f32)>,
    player_death: Option<(&'static str, f32)>,
    /// `EndXFadeMS`: the fade of the playing sound when a stinger starts.
    end_fade: f32,
    state: u8,
    sound: Option<Entity>,
}

fn boss_track(rec: &Record, key: &str, vkey: &str) -> Option<(&'static str, f32)> {
    rec.str(key).map(|p| (p, rec.f32(vkey).unwrap_or(1.0)))
}

/// A monster's `MonsterMusic` facts.
pub(super) struct MonsterMusic {
    name: &'static str,
    radius: f32,
    ignore_layer: bool,
}
anvil_ecs::components!(MonsterMusic);

pub(super) fn cache_monster_music(
    mut commands: Commands,
    data: Res<GameData>,
    new: Query<(Entity, &gd_game_core::monsters::Monster), Added<gd_game_core::monsters::Monster>>,
) {
    for (e, m) in &new {
        let Some(rec) = data.db.get_sym(m.record) else {
            continue;
        };
        let Some(name) = rec.str("MonsterMusic") else {
            continue;
        };
        commands.entity(e).try_put(MonsterMusic {
            name,
            radius: rec.f32("MonsterMusicRadius").unwrap_or(0.0),
            ignore_layer: rec.bool("ignoreBossMusicLayer"),
        });
    }
}

/// A music track or an ambient loop of the (music?, slot) session.
pub(super) struct SessionSound(bool, u32);
anvil_ecs::components!(SessionSound);

const CLASSES: [&str; 3] = ["frequent", "moderate", "unique"];

/// `base` in the day set, `night` + capitalised in the night set.
fn skey(night: bool, base: &str) -> String {
    if night {
        format!("night", capitalized(base))
    } else {
        base.to_owned()
    }
}

fn capitalized(class: &str) -> String {
    class[..1].to_ascii_uppercase() + &class[1..]
}

/// `AmbientSession::Load`: the night set is read when the session was made at
/// night and `enableNightSounds` is on.
fn uses_night(rec: &Record, is_day: bool) -> bool {
    !is_day && rec.bool("enableNightSounds")
}

/// `AmbianceManager::GetIsDay`: the area's own cycle; before the first compute, the default cycle.
fn is_day_now(is_day: Option<&gd_game_core::day_clock::IsDay>, tod: f32) -> bool {
    is_day.map_or_else(
        || gd_game_core::day_clock::DayNightCycle::default().is_day(tod),
        |d| d.day,
    )
}

struct AmbientLoop {
    path: Option<&'static str>,
    volume: f32,
}

#[derive(Default)]
struct ShotClass {
    paths: Vec<&'static str>,
    force2d: Vec<bool>,
    volume: f32,
    min: i32,
    max: i32,
}

impl ShotClass {
    fn read(rec: &Record, night: bool, class: &str) -> Self {
        let paths = numbered(rec, &skey(night, &text!(class, "Sound")));
        let cap = capitalized(class);
        let force2d = (1..=paths.len())
            .map(|n| rec.bool(&skey(night, &text!("force2d", cap, n))))
            .collect();
        ShotClass {
            force2d,
            volume: rec
                .f32(&skey(night, &text!(class, "Volume")))
                .unwrap_or(1.0),
            min: rec
                .i32(&skey(night, &text!(class, "MinTime")))
                .unwrap_or(15)
                .max(0),
            max: rec
                .i32(&skey(night, &text!(class, "MaxTime")))
                .unwrap_or(30),
            paths,
        }
    }

    /// `AmbientSession::UpdateOneShots`: `1000 * (min + rand() % (max - min))` ms.
    fn delay(&self) -> f32 {
        let span = (self.max - self.min).max(1) as u32;
        1000.0 * (self.min as f32 + (gd_game_core::rng::u32(..) % span) as f32)
    }
}

/// Probes the sector layers under the listener for the area's music, ambience, event music and boss music zone, and
/// loads changed sessions; only when the focus, the region or the loaded levels changed.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
pub(super) fn track_area(
    world: Option<Res<MapLayout>>,
    levels: Res<gd_game_core::levels::Levels>,
    focus: Query<&GlobalTransform, With<CameraFocus>>,
    tod: Res<gd_game_core::day_clock::TimeOfDay>,
    is_day: Option<Res<gd_game_core::day_clock::IsDay>>,
    menu: Option<Res<gd_game_core::backdrop::MenuBackdrop>>,
    story: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    mut amb: ResMut<Ambience>,
) {
    use gd_sim::jukebox::{AMBIENT_SWITCH_MS, DAY_NIGHT_WAIT_MS, MUSIC_SWITCH_MS};
    if world.is_none() && menu.is_none() {
        return;
    }
    // In the game the camera focus, in the main menu the scene's map at the character. The sectors are read from
    // the player's own region's level (the Shattered Realm's regions overlap main-world ground).
    // PORT: the engine's ambience / music sector source is not traced.
    let region = gd_game_core::riftgates::player_region(story.as_deref());
    let at = match (&menu, focus.single()) {
        (Some(m), _) => m.view.player.translation,
        (None, Some(f)) => f.translation(),
        (None, None) => Vec3::NAN,
    };
    let key = (at, region, menu.is_some());
    let stale = amb.probed != Some(key)
        || levels.is_changed()
        || menu.as_ref().is_some_and(|m| m.is_changed());
    let amb = &mut *amb;
    if stale {
        amb.probed = Some(key);
        let entry = |layer: usize| match (&menu, &world, focus.single()) {
            (Some(m), ..) => m.sector_entry(m.view.player.translation, layer),
            (None, Some(w), Some(f)) => match region {
                Some(r) => levels.sector_entry_in(&w.0, r, f.translation(), layer),
                None => levels.sector_entry(&w.0, f.translation(), layer),
            },
            _ => None,
        };
        let zone = entry(3).is_some();
        if zone != amb.in_boss_zone {
            debug!("boss music zone: ", zone);
        }
        amb.in_boss_zone = zone;
        // Outside mapped cells whatever plays keeps playing.
        amb.sector_mapped = false;
        if let Some(SectorEntry::Ambient { sounds, .. }) = entry(2) {
            amb.sector_mapped = true;
            for (i, to) in [
                &mut amb.sector_music,
                &mut amb.sector_ambient,
                &mut amb.sector_event,
            ]
            .into_iter()
            .enumerate()
            {
                *to = name_of(sounds.get(i).map_or("", String::as_str));
            }
        }
    }
    if !amb.sector_mapped {
        return;
    }
    // An empty name ends the session; the same name keeps it. No area music while a boss session exists
    // (`ShouldPlayMusic`).
    if amb.boss.is_none() && amb.music_record != Some(amb.sector_music) {
        amb.music_record = Some(amb.sector_music);
        amb.music
            .load(text(amb.sector_music), MUSIC_SWITCH_MS, false, false);
    }
    if amb.ambient_record != Some(amb.sector_ambient) {
        amb.ambient_record = Some(amb.sector_ambient);
        amb.ambient.load(
            text(amb.sector_ambient),
            AMBIENT_SWITCH_MS,
            false,
            is_day_now(is_day.as_deref(), tod.0),
        );
        amb.day_night_wait = DAY_NIGHT_WAIT_MS;
    }
}

/// Plays one file of a music record once at `volume`. A file not loaded yet plays when its background
/// read lands.
fn play_once(
    commands: &mut Commands,
    data: &GameData,
    sounds: &mut Sounds,
    path: &str,
    volume: f32,
) -> Option<Entity> {
    super::cache::start_2d(
        commands,
        data,
        sounds,
        path,
        ENGINE_HZ,
        SoundClass::Music,
        volume,
        OnEnd::Despawn,
    )
}

/// Event and boss music (`AmbianceManager::Update`, `Jukebox::PlayEventMusic` / `PlayBossMusic`,
/// `Player::RegisterMonsterMusic` / `BossMusicStateUpdate`):
/// - the sector's event music record plays once per session per name (`eventMusicName`, `volume`), cutting the area
///   music; when it ends `randomMusicPak` (a music session) resumes, else the area music reloads;
/// - a monster whose record has `MonsterMusic` within `MonsterMusicRadius` of the player tracks for boss music; with the
///   player in a boss music zone (sector type 3) or the record's `ignoreBossMusicLayer`, the boss session starts: the
///   event music fades out over 3 s, the area music is cut, the intro plays, then the loop; when every tracked boss is
///   gone the boss death stinger plays, when the player is dead the player death one (the playing sound fades over
///   `EndXFadeMS`); after the stinger the area music loads again. The ambient sounds go on throughout.
/// - when the boss session ends (`StopBossMusic`) an event session it interrupted (still alive: the 3 s
///   fade does not stop it) plays again from the start at its volume, else the area music reloads.
///
/// PORT: `LeaveFadeMS` (no reader found) is not modelled.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
pub(super) fn boss_and_event_music(
    mut commands: Commands,
    data: Res<GameData>,
    mut sounds: ResMut<Sounds>,
    mut amb: ResMut<Ambience>,
    alive_sounds: Query<(), With<SoundClass>>,
    monsters: Query<(Entity, &GlobalTransform, &MonsterMusic), Without<gd_game_core::combat::Dead>>,
    player: Query<
        (&GlobalTransform, Has<gd_game_core::combat::Dead>),
        With<gd_game_core::player::Player>,
    >,
    volumes: Query<&BaseVolume>,
) {
    use gd_sim::jukebox::MUSIC_SWITCH_MS;
    let Some((pgt, player_dead)) = player.single() else {
        return;
    };
    let amb = &mut *amb;
    let sounds = &mut *sounds;
    // Bosses to track: `MonsterMusic` within `MonsterMusicRadius`.
    for (e, gt, mm) in &monsters {
        let r = mm.radius;
        if gt.translation().distance_squared(pgt.translation()) < r * r {
            if !amb.tracked.contains(&e) {
                amb.tracked.push(e);
            }
            amb.pending_boss = Some(e);
        }
    }
    let fade_out = |commands: &mut Commands, e: Entity, ms: f32| {
        let from = volumes.get(e).map_or(1.0, |v| v.0);
        commands.entity(e).try_put(Fade::out(from, ms));
    };
    if let Some(pending) = amb.pending_boss.take()
        && let Ok((_, _, mm)) = monsters.get(pending)
    {
        debug!(
            "boss music pending: ",
            mm.name, " (zone ", amb.in_boss_zone, ", ignore ", mm.ignore_layer, ")"
        );
        if amb.boss.is_none()
            && (amb.in_boss_zone || mm.ignore_layer)
            && let Some(rec) = data.db.get(mm.name)
        {
            info!("boss music: ", mm.name);
            if let Some((e, name)) = amb.event.take() {
                fade_out(&mut commands, e, 3000.0);
                amb.held_event = Some(name);
            }
            amb.music.stop();
            amb.music_record = None;
            let sound = boss_track(rec, "IntroMusic", "IntroVolume")
                .and_then(|(p, v)| play_once(&mut commands, &data, sounds, p, v));
            amb.boss = Some(Boss {
                name: mm.name,
                looping: boss_track(rec, "LoopMusic", "LoopingVolume"),
                boss_death: boss_track(rec, "BossDeathMusic", "BossDeathVolume"),
                player_death: boss_track(rec, "PlayerDeathMusic", "PlayerDeathVolume"),
                end_fade: rec.f32("EndXFadeMS").unwrap_or(0.0).max(1.0),
                state: 0,
                sound,
            });
        }
    }
    if let Some(mut boss) = amb.boss.take() {
        let bosses_dead =
            !amb.tracked.is_empty() && amb.tracked.iter().all(|e| monsters.get(*e).is_err());
        let playing = boss.sound.is_some_and(|e| alive_sounds.contains(e));
        let mut play = |track: &Option<(&'static str, f32)>, commands: &mut Commands| {
            track
                .as_ref()
                .and_then(|(p, v)| play_once(commands, &data, sounds, p, *v))
        };
        let mut done = false;
        match boss.state {
            0 | 1 => {
                let stinger = if bosses_dead {
                    Some((&boss.boss_death, 2))
                } else if player_dead {
                    Some((&boss.player_death, 3))
                } else {
                    None
                };
                if let Some((track, state)) = stinger {
                    if let Some(e) = boss.sound
                        && alive_sounds.contains(e)
                    {
                        fade_out(&mut commands, e, boss.end_fade);
                    }
                    boss.sound = play(track, &mut commands);
                    boss.state = state;
                } else if !playing {
                    boss.sound = play(&boss.looping, &mut commands);
                    boss.state = 1;
                }
            }
            _ => done = !playing,
        }
        if done {
            // `StopBossMusic`: a living event session replays, else the area music reloads.
            info!("boss music ended: ", boss.name);
            amb.tracked.clear();
            let replay = amb.held_event.take().and_then(|name| {
                let rec = data.db.get_sym(name)?;
                let e = play_once(
                    &mut commands,
                    &data,
                    sounds,
                    rec.str("eventMusicName")?,
                    rec.f32("volume").unwrap_or(1.0),
                )?;
                Some((e, name))
            });
            match replay {
                // The area's name stays remembered, so it is not reloaded over the event.
                Some(ev) => {
                    amb.event = Some(ev);
                    amb.music_record = Some(amb.sector_music);
                }
                None => amb.music_record = None,
            }
        } else {
            amb.boss = Some(boss);
        }
    }
    if amb.boss.is_some() {
        return;
    }
    if amb
        .event
        .as_ref()
        .is_some_and(|(e, _)| !alive_sounds.contains(*e))
        && let Some((_, name)) = amb.event.take()
    {
        match data.db.get_sym(name).and_then(|r| r.str("randomMusicPak")) {
            Some(pak) => {
                amb.music_record = Some(name_of(pak));
                amb.music.load(pak, MUSIC_SWITCH_MS, false, false);
            }
            None => amb.music_record = None,
        }
    }
    if amb.sector_event == amb.last_event {
        return;
    }
    amb.last_event = amb.sector_event;
    if let Some(name) = amb.last_event
        && !amb.played_events.contains(&name)
        && let Some(rec) = data.db.get_sym(name)
    {
        amb.played_events.push(name);
        info!("event music: ", name);
        // `StopMusic` once the event track plays; a track that fails to play leaves the area music running.
        if let Some(e) = rec.str("eventMusicName").and_then(|p| {
            play_once(
                &mut commands,
                &data,
                sounds,
                p,
                rec.f32("volume").unwrap_or(1.0),
            )
        }) {
            amb.music.stop();
            amb.event = Some((e, name));
        }
    }
}

/// `Jukebox::Update`: fades, the day / night reload, the music track chain and the ambient loop;
/// the sessions' fade is the players' volume.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
pub(super) fn drive_sessions(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    sounds: &mut Sounds,
    tod: Res<gd_game_core::day_clock::TimeOfDay>,
    is_day: Option<Res<gd_game_core::day_clock::IsDay>>,
    amb: &mut Ambience,
    mut players: Query<(Entity, &SessionSound, &mut BaseVolume)>,
) {
    use gd_sim::jukebox::{AMBIENT_SWITCH_MS, DAY_NIGHT_WAIT_MS, next_track};
    let dt = time.delta_secs() * 1000.0;
    let day = is_day_now(is_day.as_deref(), tod.0);
    let amb = &mut *amb;
    let sounds = &mut *sounds;
    amb.day_night_wait = (amb.day_night_wait - dt).max(0.0);
    if amb.day_night_wait <= 0.0
        && amb.ambient.next.is_none()
        && !amb.ambient.ending
        && amb.night_sounds
        && let Some(cur) = amb.ambient.cur.as_ref()
        && cur.flag != day
    {
        let name = cur.name.clone();
        amb.ambient.load(&name, AMBIENT_SWITCH_MS, true, day);
        amb.day_night_wait = DAY_NIGHT_WAIT_MS;
    }
    amb.music.update(dt);
    amb.ambient.update(dt);
    for slot in amb.music.audible() {
        // `MusicSession::Load`: every track's SoundDescriptor has volume 0.8 (the ctor default).
        let nominal = 0.8 * slot.volume;
        if let Some((.., mut v)) = players.iter_mut().find(|(_, s, _)| s.0 && s.1 == slot.id) {
            v.set_if_neq(BaseVolume(nominal));
            continue;
        }
        let Some(rec) = data.db.get(&slot.name) else {
            continue;
        };
        let tracks = rec.strs("tracks");
        let randomize = rec.get("randomize").is_none() || rec.bool("randomize");
        let last = amb.last_track.iter_mut().find(|(id, ..)| *id == slot.id);
        // A track still being read stays the pick until it lands.
        let pick = match &last {
            Some(t) if t.2 => t.1,
            _ => next_track(
                tracks.len(),
                last.as_ref().map(|t| t.1),
                randomize,
                gd_game_core::rng::usize(..1 << 16),
            ),
        };
        let file = tracks
            .get(pick)
            .map(|track| sounds.file_or_fetch(&data, track));
        let waiting = matches!(file, Some(Err(true)));
        match last {
            Some(t) => (t.1, t.2) = (pick, waiting),
            None => amb.last_track.push((slot.id, pick, waiting)),
        }
        if let (Some(track), Some(Ok(f))) = (tracks.get(pick), file) {
            info!("music: ", track);
            let speed = f.speed(ENGINE_HZ);
            let e = commands
                .spawn((
                    sound(SoundClass::Music, nominal, OnEnd::Despawn, speed),
                    SessionSound(true, slot.id),
                ))
                .id();
            attach_voice(&mut commands, e, Voice3d::new(f.sound, false, None));
        }
    }
    for slot in amb.ambient.audible() {
        if !amb.loops.iter().any(|(id, _)| *id == slot.id) {
            let l = data.db.get(&slot.name).map_or(
                AmbientLoop {
                    path: None,
                    volume: 1.0,
                },
                |rec| {
                    let night = uses_night(rec, slot.flag);
                    AmbientLoop {
                        path: rec.str(&skey(night, "ambientLoop")),
                        volume: rec.f32(&skey(night, "ambientLoopVolume")).unwrap_or(1.0),
                    }
                },
            );
            amb.loops.push((slot.id, l));
        }
        let Some((_, l)) = amb.loops.iter().find(|(id, _)| *id == slot.id) else {
            continue;
        };
        let v = l.volume * slot.volume;
        if let Some((.., mut b)) = players.iter_mut().find(|(_, s, _)| !s.0 && s.1 == slot.id) {
            b.set_if_neq(BaseVolume(v));
            continue;
        }
        if let Some(path) = l.path
            && let Ok(f) = sounds.file_or_fetch(&data, path)
        {
            info!("ambience: ", path);
            let speed = f.speed(ENGINE_HZ);
            // The loop repeats inside the voice; the session despawns the entity.
            let e = commands
                .spawn((
                    sound(SoundClass::Ambient, v, OnEnd::Keep, speed),
                    SessionSound(false, slot.id),
                ))
                .id();
            attach_voice(&mut commands, e, Voice3d::new(f.sound, true, None));
        }
    }
    for (e, s, _) in &players {
        let channel = if s.0 { &amb.music } else { &amb.ambient };
        if !channel.audible().any(|a| a.id == s.1) {
            commands.entity(e).try_despawn();
        }
    }
    let Ambience {
        music,
        ambient,
        last_track,
        loops,
        ..
    } = &mut *amb;
    last_track.retain(|(id, ..)| music.audible().any(|s| s.id == *id));
    loops.retain(|(id, _)| ambient.audible().any(|s| s.id == *id));
    // A new session (the slot id is unique per load) starts its class timers at 0.
    let id = amb.ambient.cur.as_ref().map_or(0, |c| c.id);
    if id != amb.session_id {
        amb.session_id = id;
        amb.shots = [(None, 0.0); 3];
        let rec = amb
            .ambient
            .cur
            .as_ref()
            .and_then(|c| data.db.get(&c.name).map(|r| (r, c.flag)));
        amb.night_sounds = rec.is_some_and(|(r, _)| r.bool("enableNightSounds"));
        amb.shot_classes = rec.map(|(r, flag)| {
            let night = uses_night(r, flag);
            CLASSES.map(|c| ShotClass::read(r, night, c))
        });
    }
}

/// `SoundDescriptor::SoundDescriptor`'s `fallOff`, which ambient one-shots keep.
const DEFAULT_FALLOFF: f32 = 5.5;

/// `AmbientSession::PlaceOneShot`: 1 m from the ears at `rand() % 360` degrees, level with them
/// (`force2d<Class>N` plays it 2D). It stays there as the player walks on.
pub fn ambient_spot(ears: Vec3, roll: u32) -> Vec3 {
    let a = (roll % 360) as f32 * 0.017444445;
    ears + Vec3::new(a.cos(), 0.0, a.sin())
}

/// `AmbientSession::UpdateFrequent` / `UpdateModerate` / `UpdateUnique`: `rand() % 4` picks 2 and 1
/// semitones down, 44100 Hz or 1 semitone up.
pub const AMBIENT_ONESHOT_HZ: [f32; 4] = [39293.098, 41630.4, 44100.0, 46701.902];

/// `AmbientSession::UpdateOneShots`: per class, while its sound plays the wait is armed once; when
/// nothing plays the wait counts down, and at 0 the next sound starts. The class volume is not scaled
/// by the session fade. A file that cannot be read waits as if it had played.
pub(super) fn ambient_oneshots(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    sounds: &mut Sounds,
    amb: &mut Ambience,
    alive: Query<(), With<SoundClass>>,
) {
    let amb = &mut *amb;
    let Some(classes) = amb.shot_classes.as_ref() else {
        return;
    };
    let dt = time.delta_secs() * 1000.0;
    for (class, shot) in classes.iter().zip(&mut amb.shots) {
        if class.paths.is_empty() {
            continue;
        }
        if shot.0.is_some_and(|e| alive.contains(e)) {
            if shot.1 == 0.0 {
                shot.1 = class.delay();
            }
            continue;
        }
        if shot.1 > 0.0 {
            shot.1 -= dt;
            continue;
        }
        let pick = gd_game_core::rng::usize(..class.paths.len());
        let f = match sounds.file_or_fetch(&data, class.paths[pick]) {
            Ok(f) => f,
            Err(true) => continue,
            Err(false) => {
                shot.1 = class.delay();
                continue;
            }
        };
        let speed = f.speed(AMBIENT_ONESHOT_HZ[gd_game_core::rng::usize(..4)]);
        let place = sounds
            .listener
            .ears
            .filter(|_| f.mono && !class.force2d[pick])
            .map(|ears| Positioned {
                target: None,
                at: ambient_spot(ears, gd_game_core::rng::u32(..)),
                falloff: DEFAULT_FALLOFF,
            });
        let e = start_voice(
            &mut commands,
            &sounds.listener,
            f,
            SoundClass::Ambient,
            class.volume,
            OnEnd::Despawn,
            speed,
            place,
        );
        *shot = (Some(e), 0.0);
    }
}
