//! Video playback (Engine.dll `TheoraVideoPlayer`, exe `Game::LoadModMap` / `Game::UpdateVideo`): the new character's intro
//! and the quest action `PlayVideo` (the expansion intros).
//!
//! The engine keeps a FIFO of video paths. `Game::LoadModMap` queues `video/intro.ogg` for a character that has not
//! been in the game, in single player and without a mod; `ScriptableAction_PlayVideo::Execute` queues its path.
//! One plays at a time (`Game::OpenVideo`: the sounds are paused, `Play`, the screen switches to the video mode);
//! it ends with its stream, or at the first key press, key action or mouse click (`InGameUI::HandleKeyEvent` /
//! `HandleMouseEvent` / `HandleKeyAction`, which swallow the event); then the sounds go on and the next one starts.
//! The file is opened relative to the install (no archive, so no mod replaces it). Its picture is drawn centred,
//! scaled to fit the screen with the bands black (`TheoraVideoPlayer::Render`); its subtitles are
//! `<video>.txt` (or `text_<language>/<name>.txt` in another language), `gd_formats::video::subtitles`. The clock is
//! the sound stream's played time (`GetExternalStreamTime`).
//!
//! Subtitles (`TheoraVideoPlayer::Update`): a line shows from its time on, fades in at 2 per second, and fades out
//! the same way once it is 5 s old; `style_videosubtitle`'s font, at most `min(1, width / 1920)` of its size,
//! centred, the newest line 50 px above the bottom. PORT: two lines at most show together, the older above
//! (the engine's list scrolls them with an animated offset).
//!
//! PORT: the decoder runs on its own thread and stays at most [`AHEAD`] pictures in front of the clock; the
//! file's sound is queued into the mixer as it is decoded ([`anvil_sound::mix::LiveAudio`], a voice the pause does not
//! hold) and `GamePause::video` holds the world. A mixer that does not move (no sound device) lets the clock
//! follow the wall time instead. The engine's `PlayVideo` flag is not read in single player. A session that
//! skips the menu plays no intro; `GD_VIDEO=<path>` plays that video at the player's entry.
use crate::prelude::*;
use anvil_app::input::InputSystems;
use anvil_platform::collections::Deque;
use anvil_platform::sync::Mutex;
use anvil_platform::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use anvil_scene::image::TextureFormat;
use anvil_sound::mix::LiveAudio;
use gd_audio::SoundClass;
use gd_formats::video::{Event, Video};
use gd_game_core::data::GameData;
use gd_game_core::entry::EnteredGame;
use gd_game_core::pause::GamePause;
use gd_game_core::story::StoryEffect;
use gd_story::story::Effect;
use gd_ui::state::session::AppState;
use gd_ui_kit::UiAssets;

/// The new character's intro (`Game::LoadModMap`).
const INTRO: &str = "video/intro.ogg";
const STYLE: &str = "records/ui/styles/text/style_videosubtitle.dbr";
/// Above the HUD, the windows and the loading cover; the cursor stays on top.
const Z: i32 = 500;
/// Decoded pictures the thread holds in front of the clock.
const AHEAD: usize = 4;
/// A subtitle line's hold before it fades out, and the fades' rate per second (`TheoraVideoPlayer::Update`).
const SUB_HOLD: f32 = 5.0;
const SUB_FADE: f32 = 2.0;
const SUB_LINES: usize = 2;
/// Seconds the sound stream may stand still before the clock follows the wall time.
const STALL: f32 = 0.25;
/// A picture shows this early (one frame at 24 fps).
const FRAME: f32 = 1.0 / 24.0;

pub struct VideoPlugin;

impl Plugin for VideoPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<VideoQueue>()
            .add_systems(PreUpdate, skip.after(InputSystems))
            .add_systems(
                Update,
                (
                    queue_intro.run_if(resource_added::<EnteredGame>),
                    queue_story,
                    start,
                    pump,
                )
                    .chain(),
            );
    }
}

#[derive(Default)]
pub struct VideoQueue(Deque<String>);
anvil_ecs::resources!(VideoQueue);

enum Msg {
    /// The picture size and the sound's rate (none: no sound track), before anything else.
    Header {
        size: UVec2,
        rate: Option<u32>,
    },
    Frame {
        time: f32,
        rgba: Vec<u8>,
    },
    End,
}

/// The decoder-to-player mailbox, one lock for the epoch check and every buffer that changes hands.
struct Inbox {
    /// Messages of the playing video in decode order.
    msgs: Vec<Msg>,
    /// Interleaved stereo samples decoded since the player last took them.
    audio: Vec<f32>,
    /// Picture buffers the player is done with, for the decoder to fill again.
    spare: Vec<Vec<u8>>,
}

/// What the decoder thread and the player share, one process-lifetime table (one video plays at a time).
/// A video owns an epoch: `current` names the one that plays (0: none), so a decoder that was stopped but has
/// not noticed yet can neither push into the next video's queue nor count its pictures.
struct Shared {
    queue: Mutex<Inbox>,
    current: AtomicU32,
    /// Pictures decoded and not yet shown; changed with the `queue` lock held when a decoder adds one.
    ahead: AtomicUsize,
    next: AtomicU32,
}

static SHARED: Shared = Shared {
    queue: Mutex::new(Inbox {
        msgs: Vec::new(),
        audio: Vec::new(),
        spare: Vec::new(),
    }),
    current: AtomicU32::new(0),
    ahead: AtomicUsize::new(0),
    next: AtomicU32::new(1),
};

impl Shared {
    /// Sends `msg` of decoder `epoch` unless that video is over; a picture counts toward `ahead`.
    fn push(&self, epoch: u32, msg: Msg) -> bool {
        let mut q = self.queue.lock();
        if self.current.load(Ordering::Relaxed) != epoch {
            return false;
        }
        if matches!(msg, Msg::Frame { .. }) {
            self.ahead.fetch_add(1, Ordering::Relaxed);
        }
        q.msgs.push(msg);
        true
    }

    /// Queues the file's samples of decoder `epoch` as interleaved stereo (`mono`: each one twice).
    fn push_audio(&self, epoch: u32, samples: &[f32], mono: bool) {
        let mut q = self.queue.lock();
        if self.current.load(Ordering::Relaxed) != epoch {
            return;
        }
        if mono {
            q.audio.extend(samples.iter().flat_map(|&x| [x, x]));
        } else {
            q.audio.extend_from_slice(samples);
        }
    }
}

pub struct Playing {
    epoch: u32,
    root: Entity,
    live: Option<LiveAudio>,
    /// Messages taken from `SHARED` and being handled (empty between pumps, capacity kept).
    inbox: Vec<Msg>,
    /// Samples taken from `SHARED` this pump (empty between pumps, capacity kept).
    incoming: Vec<f32>,
    /// Interleaved stereo samples decoded and not yet queued (`LiveAudio`'s queue is bounded), from `backlog_at`.
    backlog: Vec<f32>,
    backlog_at: usize,
    /// The file's audio is all in `backlog`: close the voice once it drains.
    audio_ended: bool,
    image: Option<(Handle<Image>, Entity, UVec2)>,
    frames: Deque<(f32, Vec<u8>)>,
    clock: f32,
    last_played: f32,
    stall: f32,
    ended: bool,
    subs: Vec<(f32, String)>,
    shown: Vec<(usize, Entity)>,
    skipped: bool,
}
anvil_ecs::resources!(Playing);

impl Drop for Playing {
    fn drop(&mut self) {
        if SHARED.current.load(Ordering::Relaxed) == self.epoch {
            SHARED.current.store(0, Ordering::Relaxed);
        }
    }
}

/// `Game::LoadModMap`: a character that has not been in the game gets the intro, in single player without a mod.
fn queue_intro(
    mut queue: ResMut<VideoQueue>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    data: Res<GameData>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
) {
    #[cfg(feature = "dev")]
    if let Some(video) = &hooks.session.video {
        queue.0.push_back(video.clone());
        return;
    } else if hooks.session.skip_menu {
        return;
    }
    if data.active_mod().is_none() && gd_game::entry::first_time_in_game(loaded.as_deref()) {
        queue.0.push_back(INTRO.to_owned());
    }
}

/// `ScriptableAction_PlayVideo::Execute`.
fn queue_story(mut effects: MessageReader<StoryEffect>, mut queue: ResMut<VideoQueue>) {
    for e in effects.read() {
        if let Effect::PlayVideo { video } = &e.0 {
            queue.0.push_back(video.clone());
        }
    }
}

/// Any key press or click ends the video and is not seen by the game.
fn skip(
    playing: Option<ResMut<Playing>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
) {
    let Some(mut p) = playing else { return };
    if keys.has_just_pressed() || mouse.has_just_pressed() {
        p.skipped = true;
        keys.clear();
        mouse.clear();
    }
}

/// The subtitle file's text for the video at the engine path `video`: `text_<language>/<name>.txt` of the archives
/// when the language is not the default and has one, else `<video>.txt` beside it (found ignoring case).
fn subtitle_text(data: &GameData, video: &str) -> String {
    let txt = anvil_platform::path::with_extension(video, "txt").replace('\\', "/");
    let name = txt.rsplit('/').next().unwrap_or(&txt);
    let lang = data.language();
    if lang != "en"
        && let Ok(b) = data.vfs.read(&text!("text_", lang, "/", name))
    {
        return String::from_utf8_lossy(&b).into_owned();
    }
    gd_formats::video::find(data.root(), &txt)
        .and_then(|p| Ok(anvil_platform::fs::read_to_string(&p)?))
        .unwrap_or_default()
}

fn start(
    mut commands: Commands,
    mut queue: ResMut<VideoQueue>,
    playing: Option<Res<Playing>>,
    data: Res<GameData>,
    mut seq: ResMut<gd_ui_kit::UiSeqCounter>,
    mut pause: ResMut<GamePause>,
) {
    if playing.is_some() {
        return;
    }
    while let Some(path) = queue.0.pop_front() {
        let file = match gd_formats::video::find(data.root(), &path) {
            Ok(f) => f,
            Err(e) => {
                warn!("video ", path, ": ", e);
                continue;
            }
        };
        let epoch = SHARED.next.fetch_add(1, Ordering::Relaxed);
        {
            let mut q = SHARED.queue.lock();
            q.msgs.clear();
            q.audio.clear();
            q.spare.clear();
            SHARED.ahead.store(0, Ordering::Relaxed);
            SHARED.current.store(epoch, Ordering::Relaxed);
        }
        let spawned = anvil_platform::thread::spawn("video", {
            let file = file.clone();
            move || decode(&file, epoch)
        });
        if spawned.is_err() {
            warn!("video ", path, ": the decoder thread did not start");
            SHARED.current.store(0, Ordering::Relaxed);
            continue;
        }
        info!("playing video ", path);
        let root = commands
            .spawn((
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
                UiSeq(seq.tick()),
                BackgroundColor(Color::BLACK),
                GlobalZIndex(Z),
                DespawnOnExit(AppState::InGame),
            ))
            .id();
        commands.insert_resource(Playing {
            epoch,
            root,
            live: None,
            inbox: Vec::new(),
            incoming: Vec::new(),
            backlog: Vec::new(),
            backlog_at: 0,
            audio_ended: false,
            image: None,
            frames: Deque::new(),
            clock: 0.0,
            last_played: 0.0,
            stall: 0.0,
            ended: false,
            subs: gd_formats::video::subtitles(&subtitle_text(&data, &path)),
            shown: Vec::new(),
            skipped: false,
        });
        pause.video = true;
        return;
    }
    if pause.video {
        pause.video = false;
    }
}

/// The decoder thread: demuxes and decodes the file, keeping [`AHEAD`] pictures in front of the clock.
fn decode(file: &str, epoch: u32) {
    let stopped = || SHARED.current.load(Ordering::Relaxed) != epoch;
    let run = || -> anvil_platform::error::Result<()> {
        let mut v = Video::open(file)?;
        let mut header = false;
        let mut picture_bytes = 0;
        while let Some(e) = v.step()? {
            if stopped() {
                return Ok(());
            }
            if !header && let Some((w, h)) = v.picture_size() {
                header = true;
                let rate = v.audio().map(|(_, r)| r);
                picture_bytes = w as usize * h as usize * 4;
                SHARED.push(
                    epoch,
                    Msg::Header {
                        size: UVec2::new(w, h),
                        rate,
                    },
                );
            }
            match e {
                Event::Frame { time, new } => {
                    if !new {
                        continue;
                    }
                    while SHARED.ahead.load(Ordering::Relaxed) >= AHEAD {
                        if stopped() {
                            return Ok(());
                        }
                        anvil_platform::time::sleep(anvil_platform::time::Duration::from_millis(4));
                    }
                    let mut rgba = SHARED.queue.lock().spare.pop().unwrap_or_default();
                    if rgba.len() != picture_bytes {
                        rgba.clear();
                        rgba.resize(picture_bytes, 0);
                    }
                    v.picture_rgba(&mut rgba);
                    SHARED.push(
                        epoch,
                        Msg::Frame {
                            time: time as f32,
                            rgba,
                        },
                    );
                }
                Event::Audio => {
                    let mono = v.audio().is_some_and(|(c, _)| c == 1);
                    SHARED.push_audio(epoch, v.samples(), mono);
                }
            }
        }
        Ok(())
    };
    if let Err(e) = run() {
        warn!("video ", file, ": ", e);
    }
    SHARED.push(epoch, Msg::End);
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn pump(
    mut commands: Commands,
    playing: Option<ResMut<Playing>>,
    real: Res<RealTime>,
    pause: Res<GamePause>,
    data: Res<GameData>,
    window: Res<Window>,
    mut nodes: Query<&mut Node>,
    mut tints: Query<&mut ImageNode>,
    children: Query<&Children>,
    mut assets: UiAssets,
) {
    let Some(mut p) = playing else { return };
    let win = &*window;
    if p.skipped || (p.ended && p.frames.is_empty()) {
        commands.entity(p.root).despawn();
        info!("video ", if p.skipped { "skipped" } else { "ended" });
        commands.remove_resource::<Playing>();
        return;
    }
    let p = &mut *p;
    {
        let mut q = SHARED.queue.lock();
        core::mem::swap(&mut q.msgs, &mut p.inbox);
        core::mem::swap(&mut q.audio, &mut p.incoming);
    }
    for m in p.inbox.drain(..) {
        match m {
            Msg::Header { size, rate } => {
                if let Some(rate) = rate
                    && let Some((live, input)) = LiveAudio::new(rate)
                {
                    let voice =
                        gd_audio::spawn_live(&mut commands, SoundClass::Effects, 1.0, input);
                    commands.entity(p.root).add_child(voice);
                    p.live = Some(live);
                }
                let img = Image::fill(
                    size.x,
                    size.y,
                    1,
                    TextureFormat::Rgba8Unorm,
                    &[0, 0, 0, 255],
                );
                let handle = assets.images.add(img);
                let node = commands
                    .spawn((
                        Node { ..default() },
                        UiSeq(assets.seq.tick()),
                        ImageNode::new(handle.clone()),
                        ChildOf(p.root),
                    ))
                    .id();
                p.image = Some((handle, node, size));
            }
            Msg::Frame { time, rgba } => p.frames.push_back((time, rgba)),
            Msg::End => {
                p.ended = true;
                p.audio_ended = true;
            }
        }
    }
    if p.live.is_some() {
        if p.backlog.is_empty() {
            core::mem::swap(&mut p.backlog, &mut p.incoming);
        } else {
            p.backlog.extend_from_slice(&p.incoming);
        }
    }
    p.incoming.clear();
    if let Some(l) = &mut p.live {
        if p.backlog_at < p.backlog.len() {
            p.backlog_at += 2 * l.push(&p.backlog[p.backlog_at..]);
            if p.backlog_at >= p.backlog.len() {
                p.backlog.clear();
                p.backlog_at = 0;
            } else if p.backlog_at >= 1 << 20 {
                p.backlog.drain(..p.backlog_at);
                p.backlog_at = 0;
            }
        }
        if p.audio_ended && p.backlog.is_empty() {
            l.close();
        }
    }
    let dt = real.delta_secs();
    match &p.live {
        Some(l) => {
            let played = l.played();
            if played != p.last_played {
                p.last_played = played;
                p.stall = 0.0;
                p.clock = played;
            } else {
                p.stall += dt;
                if p.stall >= STALL && !pause.unfocused {
                    p.clock += dt;
                }
            }
        }
        None if p.image.is_some() => p.clock += dt,
        None => {}
    }
    let Some((handle, node, size)) = &p.image else {
        return;
    };
    let (node, size) = (*node, *size);
    let mut due: Option<Vec<u8>> = None;
    while p.frames.front().is_some_and(|f| f.0 <= p.clock + FRAME)
        && let Some((_, rgba)) = p.frames.pop_front()
    {
        SHARED.ahead.fetch_sub(1, Ordering::Relaxed);
        if let Some(skipped) = due.replace(rgba) {
            SHARED.queue.lock().spare.push(skipped);
        }
    }
    if let Some(rgba) = due {
        let old = assets
            .images
            .get_mut(handle)
            .and_then(|img| img.data.replace(rgba));
        if let Some(old) = old {
            SHARED.queue.lock().spare.push(old);
        }
    }
    let (w, h) = (win.width(), win.height());
    let fit = (w / size.x as f32).min(h / size.y as f32);
    let (nw, nh) = (size.x as f32 * fit, size.y as f32 * fit);
    if let Ok(mut n) = nodes.get_mut(node) {
        let (left, top, width, height) = (
            Val::Px(((w - nw) * 0.5).floor()),
            Val::Px(((h - nh) * 0.5).floor()),
            Val::Px(nw.ceil()),
            Val::Px(nh.ceil()),
        );
        if n.left != left || n.top != top || n.width != width || n.height != height {
            (n.left, n.top, n.width, n.height) = (left, top, width, height);
        }
    }
    let alive = |t: f32| p.clock >= t && p.clock < t + SUB_HOLD + 1.0 / SUB_FADE;
    let lit = (0..p.subs.len()).filter(|&i| alive(p.subs[i].0));
    let mut want = [0usize; SUB_LINES];
    let mut len = 0;
    for i in lit
        .clone()
        .skip(lit.clone().count().saturating_sub(SUB_LINES))
    {
        want[len] = i;
        len += 1;
    }
    let want = &want[..len];
    if !want.iter().copied().eq(p.shown.iter().map(|s| s.0)) {
        for (_, e) in p.shown.drain(..) {
            commands.entity(e).despawn();
        }
        let screen = Vec2::new(win.physical_size().x as f32, win.physical_size().y as f32);
        let s = (screen.x / 1920.0).min(1.0);
        for (k, &i) in want.iter().enumerate() {
            let line = commands
                .spawn((
                    Node {
                        width: Val::Percent(100.0),
                        height: Val::Percent(100.0),
                        ..default()
                    },
                    UiSeq(assets.seq.tick()),
                    ChildOf(p.root),
                ))
                .id();
            let text = assets.fonts.tag(&p.subs[i].1).to_owned();
            let mut ui = assets.ui(
                &mut commands,
                &data,
                line,
                s,
                1.0 / win.scale_factor(),
                screen,
            );
            let lh = ui.line_height(STYLE);
            let width = ui.text_width(STYLE, &text);
            let up = (want.len() - 1 - k) as f32 * lh;
            ui.text_line_colored(
                STYLE,
                Vec2::new(
                    (screen.x * 0.5 - width * 0.5).round(),
                    (screen.y - 50.0 - up - lh * 0.5).round(),
                ),
                &text,
                Color::WHITE.with_alpha(0.0),
                None,
            );
            p.shown.push((i, line));
        }
    }
    for &(i, line) in &p.shown {
        let t = p.subs[i].0;
        let alpha = ((p.clock - t) * SUB_FADE)
            .min(1.0 - (p.clock - t - SUB_HOLD) * SUB_FADE)
            .clamp(0.0, 1.0);
        for c in children.get(line).into_iter().flatten() {
            if let Ok(mut img) = tints.get_mut(*c) {
                img.color.set_alpha(alpha);
            }
        }
    }
}
