//! The Crucible HUD (`UISurvivalHud`, Grim Dawn.exe load `UISurvivalHud::Load`, render
//! `UISurvivalHud::Render`, update `UISurvivalHud::Update`) and its
//! objective window (`UIObjectiveWindow`, load `UIObjectiveWindow::Load`, render `UIObjectiveWindow::Render`).
//!
//! In `GameInfo::GetMode() == 1` the HUD (`UIPlayerHud::Load`) shows both and hides the quest
//! tracker for the whole session. The pane (`hudSurvivalWindow`, `survivalpane_table.dbr`, 378x128 at
//! x 10 / y 40, right / top aligned) draws, in order: the background, the multiplier icon
//! (`survivalMultiplier1..10` by the 1..10 counter), the additive glows (multiplier / subtractor at
//! (232, -50), tribute at (46, 41), timer at (140, 22)), then the tribute, wave tier, score and timer
//! texts (plain integers, the timer "mm:ss" as `PlayStats::GetBonusFormattedTime`). Below 10 s the timer
//! text pulses red: alpha = triangle wave of `(time % 1750) / 1750 * 0.85 + 0.35` (folded above 0.775).
//! The glows start on GameEvents 63 (tribute gained: `tributeEarnedSound`), 64 (multiplier up: the
//! multiplier glow; reset: the subtractor glow and `timerFailedSound`) and 65 (timer add); all four use
//! the `multiplierpulse` record: alpha 1 -> 0 -> 1 -> 0 over three 350 ms legs. The objective window
//! (241 wide at y 320, right / top, black shade alpha 0.25, the quest tracker's border, `tagObjectives`
//! title, a bullet and the localised wrapped tag per objective) is drawn whenever visible, also empty.
//!
//! The timer warning sound re-triggers whenever the clip ends while the timer is under 10 s and stops when
//! the window leaves ([`timer_warning`]); the five rollovers (`survivalpane_*rollover`) show through
//! [`PaneRollovers`] (the `^n^n` paragraph break of the timer text shows as one); the pane's update gate
//! (`IsGameWaiting`) is unknown; the timer text's red is a tint on the style colour (the engine overrides the colour).
//!
//! The HUD shift (`UIPlayerHud::Render`, `UIPlayerHud::ToggleCompass`): the Crucible pane, the Shattered Realm
//! pane, `hudInfoIconWindow` and `hudChallengeAreaWindow` are drawn at their window origin + `UIPlayerHud.paneShift`;
//! their hover tests reuse the drawn origin; the objective window is not shifted. Mode 2 (no minimap) sets (0, 0),
//! mode 3 (the floating minimap) (−(160·s + 20), 0), mode 4 (−15 − `UIPlayerHud.minimapWidth`, 0). See [`hud_shift`].
use super::UiAssets;
use super::{URect, Widget};
use crate::prelude::*;
use gd_formats::options::Opt;
use gd_formats::ui::{TextBox, WindowDef};
use gd_game_core::data::GameData;
use gd_ui::state::survival::{PaneRollovers, SurvivalView, Zone, compass_mode, hud_shift};

#[inline(never)]
fn collect_views(
    a: (
        gd_game_core::session::NewSession,
        Option<NonSend<gd_game_core::story::StoryRuntime>>,
        ResMut<SurvivalView>,
    ),
    b: (
        gd_game_core::session::NewSession,
        Option<NonSend<gd_game_core::story::StoryRuntime>>,
        ResMut<EndlessView>,
    ),
    c: (
        gd_game_core::session::NewSession,
        Option<NonSend<gd_game_core::story::StoryRuntime>>,
        Res<GameData>,
        Res<gd_ui::HudValues>,
        Res<gd_game_core::session::GameMode>,
        ResMut<MutatorView>,
        Res<super::text::FontCache>,
        Local<Option<(Vec<String>, usize, u32, u64)>>,
    ),
) {
    collect(a.0, a.1, a.2);
    collect_endless(b.0, b.1, b.2);
    collect_mutators(c.0, c.1, c.2, c.3, c.4, c.5, c.6, c.7);
}

pub fn collect(
    mut fresh: gd_game_core::session::NewSession,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    mut view: ResMut<SurvivalView>,
) {
    if fresh.begun() {
        *view = SurvivalView::default();
    }
    let Some(rt) = rt else { return };
    let story = &rt.story;
    let in_dungeon = story
        .player
        .region
        .is_some_and(|r| story.endless.in_dungeon(r, false));
    let survival = &story.game.survival;
    let (mut next, listed) = if story.game.survival_mode {
        let s = survival;
        (
            SurvivalView {
                active: true,
                objective_window: true,
                wave: s.wave_tier,
                score: s.score,
                tribute: story.player.tribute,
                timer_secs: s.timer_ms.max(0) / 1000,
                warning: s.timer_ms > 0 && s.timer_ms < 10_000,
                multiplier: s.multiplier.clamp(1, 10),
                objectives: Vec::new(),
                counters: [
                    s.tribute_gains,
                    s.multiplier_ups,
                    s.multiplier_resets,
                    s.timer_adds,
                ],
            },
            true,
        )
    } else if in_dungeon {
        (
            SurvivalView {
                objective_window: true,
                ..default()
            },
            true,
        )
    } else {
        (SurvivalView::default(), false)
    };
    let texts = || {
        survival
            .objectives
            .iter()
            .map(|(t, _)| t)
            .filter(|_| listed)
    };
    let same_texts = view.objectives.iter().eq(texts());
    let cur = view.bypass_change_detection();
    let held = core::mem::take(&mut cur.objectives);
    let same_rest = *cur == next;
    cur.objectives = held;
    if same_texts && same_rest {
        return;
    }
    next.objectives = if same_texts {
        core::mem::take(&mut view.objectives)
    } else {
        texts().cloned().collect()
    };
    *view = next;
}

/// `GetBonusFormattedTime`: "mm:ss", "00:00" at zero.
pub fn timer_text(secs: i32) -> String {
    let s = secs.max(0);
    format!(Zeros(s / 60 % 60, 2), ":", Zeros(s % 60, 2))
}

const PANE_ROOT: RootTag = RootTag("crucible pane");
const OBJECTIVE_ROOT: RootTag = RootTag("objective");
struct TimerText;
anvil_ecs::components!(TimerText);

/// Glow kinds, in the order of [`SurvivalView::counters`] events: multiplier (up), subtractor (reset),
/// tribute, timer.
const GLOWS: [(&str, [f32; 2]); 4] = [
    ("survivalMultiplierGlow", [232.0, -50.0]),
    ("survivalSubtractorGlow", [232.0, -50.0]),
    ("survivalTributeGlow", [46.0, 41.0]),
    ("survivalTimerGlow", [140.0, 22.0]),
];

struct Glow {
    kind: usize,
    image: Handle<Image>,
}
anvil_ecs::components!(Glow);

/// When each glow's pulse started (seconds of the app clock), the counters last seen, and each pane's
/// warning-sound voice.
#[derive(Default)]
pub struct GlowState {
    started: [Option<f64>; 4],
    seen: [u32; 4],
    warn_voice: Option<Entity>,
    endless_voice: Option<Entity>,
}
anvil_ecs::resources!(GlowState);

/// `ColorPulse` of `multiplierpulse` (A = alpha 0, B = alpha 1, 350 ms, one cycle): alpha 1 -> 0 -> 1 -> 0.
fn pulse_alpha(ms: f32) -> f32 {
    let leg = ms / 350.0;
    match leg {
        l if l < 0.0 => 0.0,
        l if l < 1.0 => 1.0 - l,
        l if l < 2.0 => l - 1.0,
        l if l < 3.0 => 3.0 - l,
        _ => 0.0,
    }
}

fn warning_alpha(ms: u128) -> f32 {
    let mut x = (ms % 1750) as f32 / 1750.0 * 0.85 + 0.35;
    if x > 0.775 {
        x = 1.55 - x;
    }
    x
}

/// The endless pane's wider triangle (`UIEndlessHud::Update`): `* 1.25`, folded at 0.975.
fn warning_alpha_endless(ms: u128) -> f32 {
    let mut x = (ms % 1750) as f32 / 1750.0 * 1.25 + 0.35;
    if x > 0.975 {
        x = 1.95 - x;
    }
    x
}

const MASTER: &str = gd_ui_kit::MASTER;

/// The timer warning sound (`UISurvivalHud::Update`): while 0 < bonus < 10 s, re-triggered whenever the clip ends;
/// leaving the window stops it. PORT: the pak's last voice entity being alive stands for `IsPlaying`; the stop is
/// the voice's despawn (the engine's Crucible pane fades 500 ms instead).
fn timer_warning(
    commands: &mut Commands,
    data: &GameData,
    audio: &mut gd_audio::Sounds,
    alive: &Query<()>,
    voice: &mut Option<Entity>,
    warning: bool,
    pak: impl FnOnce() -> Option<&'static str>,
) {
    let playing = voice.is_some_and(|e| alive.contains(e));
    if warning {
        if !playing && let Some(pak) = pak() {
            *voice = gd_audio::play_pak(commands, data, audio, pak, None);
        }
    } else if let Some(e) = voice.take()
        && playing
    {
        commands.entity(e).try_despawn();
    }
}

#[inline(never)]
fn detect_all_events(
    mut state: ResMut<GlowState>,
    mut sounds: MessageWriter<gd_game_core::visuals::PlaySound>,
    mut audio: ResMut<gd_audio::Sounds>,
    a: (
        Res<SurvivalView>,
        Res<Time>,
        Res<GameData>,
        gd_game_core::session::NewSession,
        Commands,
        Query<()>,
    ),
    b: (
        Res<EndlessView>,
        Res<Time>,
        Res<GameData>,
        gd_game_core::session::NewSession,
        Local<Option<[u32; 3]>>,
        Local<Option<(u32, bool)>>,
        Local<bool>,
        Commands,
        Query<()>,
    ),
) {
    detect_events(
        a.0,
        a.1,
        a.2,
        &mut state,
        &mut sounds,
        a.3,
        a.4,
        &mut audio,
        a.5,
    );
    detect_endless_events(
        b.0,
        b.1,
        b.2,
        &mut state,
        &mut sounds,
        b.3,
        b.4,
        b.5,
        b.6,
        b.7,
        &mut audio,
        b.8,
    );
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn detect_events(
    view: Res<SurvivalView>,
    time: Res<Time>,
    data: Res<GameData>,
    state: &mut GlowState,
    sounds: &mut MessageWriter<gd_game_core::visuals::PlaySound>,
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    audio: &mut gd_audio::Sounds,
    alive: Query<()>,
) {
    if fresh.begun() {
        *state = GlowState::default();
    }
    if !view.active {
        if let Some(e) = state.warn_voice.take() {
            commands.entity(e).try_despawn();
        }
        return;
    }
    let table = core::cell::LazyCell::new(|| {
        data.db
            .get(MASTER)
            .and_then(|m| m.str("hudSurvivalWindow").map(str::to_owned))
            .and_then(|p| data.db.get(&p))
    });
    let sound = |k: &str| table.as_ref().and_then(|t| t.str(k));
    let now = time.elapsed_secs_f64();
    let [gains, ups, resets, adds] = view.counters;
    let seen = state.seen;
    // Events 63 / 64 (true) / 64 (false) / 65 -> glow kinds tribute / multiplier / subtractor / timer.
    let events = [(gains, 2, 0), (ups, 0, 1), (resets, 1, 2), (adds, 3, 3)];
    for (count, glow, slot) in events {
        if count > seen[slot] {
            state.started[glow] = Some(now);
            let key = match slot {
                0 => Some("tributeEarnedSound"),
                2 => Some("timerFailedSound"),
                _ => None,
            };
            if let Some(pak) = key.and_then(sound) {
                sounds.write(gd_game_core::visuals::PlaySound { pak, at: None });
            }
        }
    }
    state.seen = view.counters;
    timer_warning(
        &mut commands,
        &data,
        audio,
        &alive,
        &mut state.warn_voice,
        view.warning,
        || sound("timerTenSecondsSound"),
    );
}

fn animate_pane(
    a: (
        Commands,
        Res<Time>,
        Res<GlowState>,
        Query<(Entity, &Glow, &mut Visibility)>,
    ),
    b: (
        Res<SurvivalView>,
        Res<EndlessView>,
        Res<RealTime>,
        Query<&mut ImageNode, With<TimerText>>,
    ),
) {
    animate_glows(a.0, a.1, a.2, a.3);
    animate_warning(b.0, b.1, b.2, b.3);
}

fn animate_glows(
    mut commands: Commands,
    time: Res<Time>,
    state: Res<GlowState>,
    mut glows: Query<(Entity, &Glow, &mut Visibility)>,
) {
    let now = time.elapsed_secs_f64();
    for (e, g, mut vis) in &mut glows {
        let a = state.started[g.kind].map_or(0.0, |t| pulse_alpha(((now - t) * 1000.0) as f32));
        if a <= 0.0 {
            vis.set_if_neq(Visibility::Hidden);
            continue;
        }
        vis.set_if_neq(Visibility::Inherited);
        commands
            .entity(e)
            .try_put(anvil_gfx::ui::pass::UiMaterialQuad {
                image: g.image.clone(),
                color: Color::srgba(1.0, 1.0, 1.0, a),
                uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                kind: anvil_gfx::ui::pass::QuadKind::Additive,
                mask: None,
                mask_rect: Rect::default(),
            });
    }
}

fn animate_warning(
    view: Res<SurvivalView>,
    endless: Res<EndlessView>,
    clock: Res<RealTime>,
    mut texts: Query<&mut ImageNode, With<TimerText>>,
) {
    let ms = clock.elapsed().as_millis();
    let tint = if view.warning {
        Color::srgba(1.0, 0.0, 0.0, warning_alpha(ms))
    } else if endless.warning {
        Color::srgba(1.0, 0.0, 0.0, warning_alpha_endless(ms))
    } else {
        Color::WHITE
    };
    for mut i in &mut texts {
        if i.color != tint {
            i.color = tint;
        }
    }
}

#[inline(never)]
fn build_panes(
    mut assets: UiAssets,
    mut zones: ResMut<PaneRollovers>,
    a: (
        gd_game_core::session::NewSession,
        Commands,
        Res<Window>,
        Res<GameData>,
        Res<SurvivalView>,
        Roots,
        Local<Option<(UVec4, u64, SurvivalView)>>,
        Option<Res<gd_game::compass::CompassMode>>,
    ),
    b: (
        gd_game_core::session::NewSession,
        Commands,
        Res<Window>,
        Res<GameData>,
        Res<EndlessView>,
        Roots,
        Local<Option<(UVec4, EndlessView, u64)>>,
        Option<Res<gd_game::compass::CompassMode>>,
    ),
    c: (
        gd_game_core::session::NewSession,
        Commands,
        Res<Window>,
        Res<GameData>,
        Res<MutatorView>,
        Roots,
        Local<Option<(UVec4, MutatorView, u64)>>,
        Option<Res<gd_game::compass::CompassMode>>,
    ),
    d: (
        gd_game_core::session::NewSession,
        Commands,
        Res<Window>,
        Res<GameData>,
        Res<SurvivalView>,
        Roots,
        Local<Option<(UVec2, u32, bool, Vec<String>, u64)>>,
    ),
) {
    build_pane(
        a.0,
        a.1,
        a.2,
        a.3,
        a.4,
        a.5,
        a.6,
        &mut assets,
        &mut zones,
        a.7,
    );
    build_endless_pane(
        b.0,
        b.1,
        b.2,
        b.3,
        b.4,
        b.5,
        b.6,
        &mut assets,
        &mut zones,
        b.7,
    );
    build_mutators(
        c.0,
        c.1,
        c.2,
        c.3,
        c.4,
        c.5,
        c.6,
        &mut assets,
        &mut zones,
        c.7,
    );
    build_objectives(d.0, d.1, d.2, d.3, d.4, d.5, d.6, &mut assets);
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn build_pane(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    view: Res<SurvivalView>,
    roots: Roots,
    mut built: Local<Option<(UVec4, u64, SurvivalView)>>,
    assets: &mut UiAssets,
    zones: &mut PaneRollovers,
    compass: Option<Res<gd_game::compass::CompassMode>>,
) {
    if fresh.begun() {
        *built = None;
    }
    let win = &*window;
    let size = win.physical_size();
    let mode = compass_mode(compass.as_deref());
    let sk = size
        .extend(mode as u32)
        .extend(assets.scale(size).to_bits());
    let generation = assets.fonts.generation;
    if !view.is_changed()
        && built
            .as_ref()
            .is_some_and(|(s, g, _)| *s == sk && *g == generation)
    {
        return;
    }
    let key = SurvivalView {
        counters: [0; 4],
        objectives: Vec::new(),
        ..*view
    };
    if size.x == 0 {
        // Minimised: the view may change unseen, so the pane rebuilds whole on restore.
        *built = None;
        return;
    }
    if built
        .as_ref()
        .is_some_and(|(s, g, v)| *s == sk && *g == generation && *v == key)
    {
        return;
    }
    *built = Some((sk, generation, key));
    zones.crucible.clear();
    roots.despawn(&mut commands, PANE_ROOT);
    if !view.active {
        return;
    }
    let root = gd_ui_kit::spawn_hud_overlay(&mut commands, PANE_ROOT, &mut assets.seq);
    let mut ui = assets.ui(
        &mut commands,
        &data,
        root,
        assets.scale(size),
        1.0 / win.scale_factor(),
        Vec2::new(size.x as f32, size.y as f32),
    );
    let Some(table_path) = ui
        .record(MASTER)
        .and_then(|m| m.str("hudSurvivalWindow").map(str::to_owned))
    else {
        return;
    };
    let Some(table) = ui.record(&table_path) else {
        return;
    };
    let field = |k: &str| table.str(k).unwrap_or("").to_owned();
    let pane = WindowDef::from_record(table).screen_rect(ui.screen.x, ui.screen.y, ui.s);
    let origin = Vec2::new(pane.x, pane.y) + hud_shift(ui.s, mode);
    let bitmap = |ui: &mut super::Ui, rec: &str| {
        if let Some(Widget::Bitmap { bitmap, x, y }) = ui.widget(rec) {
            ui.bitmap(&bitmap, x, y, origin);
        }
    };
    bitmap(&mut ui, &field("survivalBackground"));
    let multiplier = field(&text!("survivalMultiplier", view.multiplier.clamp(1, 10)));
    bitmap(&mut ui, &multiplier);
    // The rollover areas, in the engine's test order: multiplier icon, score, timer, tribute, wave tier.
    if let Some(Widget::Bitmap { bitmap, x, y }) = ui.widget(&multiplier)
        && let Some((_, px)) = ui.image(&bitmap)
    {
        let rect = URect::new(
            origin.x + ui.sc(x),
            origin.y + ui.sc(y),
            ui.sc(px.x as f32),
            ui.sc(px.y as f32),
        );
        zones.crucible.push(Zone {
            field: "survivalMultiplierRollover",
            rect,
            record: field("survivalMultiplierRollover"),
            lines: None,
        });
    }
    for (name, rollover) in [
        ("survivalScore", "survivalScoreRollover"),
        ("survivalTimer", "survivalTimerRollover"),
        ("survivalTributes", "survivalTributeRollover"),
        ("survivalWaveTier", "survivalWaveTierRollover"),
    ] {
        if let Some(r) = ui.record(&field(name)) {
            let b = TextBox::from_record(r).rect;
            zones.crucible.push(Zone {
                field: rollover,
                rect: URect::new(
                    origin.x + ui.sc(b.x),
                    origin.y + ui.sc(b.y),
                    ui.sc(b.w),
                    ui.sc(b.h),
                ),
                record: field(rollover),
                lines: None,
            });
        }
    }
    for (kind, (name, at)) in GLOWS.iter().enumerate() {
        let Some(Widget::Bitmap { bitmap, .. }) = ui.widget(&field(name)) else {
            continue;
        };
        let Some((image, px)) = ui.image(&bitmap) else {
            continue;
        };
        let r = URect::new(
            origin.x + ui.sc(at[0]),
            origin.y + ui.sc(at[1]),
            ui.sc(px.x as f32),
            ui.sc(px.y as f32),
        );
        let e = ui
            .commands
            .spawn((ui.node(r), Visibility::Hidden, UiSeq(ui.seq.tick())))
            .id();
        ui.commands.entity(e).put(Glow { kind, image });
        ui.commands.entity(ui.root).add_child(e);
    }
    let text = |ui: &mut super::Ui, rec: &str, s: String| -> Option<Entity> {
        let r = ui.record(rec)?;
        let tb = TextBox::from_record(r);
        ui.text(&tb, origin, &s)
    };
    text(
        &mut ui,
        &field("survivalTributes"),
        view.tribute.to_string(),
    );
    text(&mut ui, &field("survivalWaveTier"), view.wave.to_string());
    text(&mut ui, &field("survivalScore"), view.score.to_string());
    if let Some(e) = text(
        &mut ui,
        &field("survivalTimer"),
        timer_text(view.timer_secs),
    ) {
        ui.commands.entity(e).try_put(TimerText);
    }
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn build_objectives(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    view: Res<SurvivalView>,
    roots: Roots,
    mut built: Local<Option<(UVec2, u32, bool, Vec<String>, u64)>>,
    assets: &mut UiAssets,
) {
    if fresh.begun() {
        *built = None;
    }
    let win = &*window;
    let size = win.physical_size();
    let sb = assets.scale(size).to_bits();
    let generation = assets.fonts.generation;
    if size.x == 0
        || built.as_ref().is_some_and(|(s, b, w, o, g)| {
            *s == size
                && *b == sb
                && *w == view.objective_window
                && *o == view.objectives
                && *g == generation
        })
    {
        return;
    }
    *built = Some((
        size,
        sb,
        view.objective_window,
        view.objectives.clone(),
        generation,
    ));
    roots.despawn(&mut commands, OBJECTIVE_ROOT);
    if !view.objective_window {
        return;
    }
    let root = gd_ui_kit::spawn_hud_overlay(&mut commands, OBJECTIVE_ROOT, &mut assets.seq);
    let mut ui = assets.ui(
        &mut commands,
        &data,
        root,
        assets.scale(size),
        1.0 / win.scale_factor(),
        Vec2::new(size.x as f32, size.y as f32),
    );
    let Some(rec) = ui
        .record(MASTER)
        .and_then(|m| m.str("hudObjectiveWindow").map(str::to_owned))
        .and_then(|p| ui.record(&p))
    else {
        return;
    };
    let field = |k: &str| rec.str(k).unwrap_or("").to_owned();
    let wr = WindowDef::from_record(rec).screen_rect(ui.screen.x, ui.screen.y, ui.s);
    let (title_style, obj_style) = (field("titleFontStyle"), field("objectiveFontStyle"));
    let (title_lh, obj_lh) = (ui.line_height(&title_style), ui.line_height(&obj_style));
    let bullet = match ui.widget(&field("objectiveBullet")) {
        Some(Widget::Bitmap { bitmap, .. }) => ui.image(&bitmap),
        _ => None,
    };
    let bullet_w = bullet.as_ref().map_or(0.0, |(_, s)| ui.sc(s.x as f32));
    // Lay out (the height goes into the shade): the title line, 3 px, then the wrapped objectives.
    let mut lines: Vec<(f32, f32, String, bool)> = Vec::new();
    let mut y = title_lh + 3.0;
    let mut height = title_lh;
    for tag in &view.objectives {
        let text = ui.fonts.tag(tag).to_owned();
        for (i, l) in ui
            .wrap_lines(&obj_style, wr.w - bullet_w, &text)
            .into_iter()
            .enumerate()
        {
            lines.push((y, bullet_w, l, i == 0));
            y += obj_lh;
            height += obj_lh;
        }
    }
    let r = URect::new(wr.x, wr.y, wr.w, height.round());
    ui.solid(r, Color::srgba(0.0, 0.0, 0.0, 0.25));
    ui.border(rec, "", r, 1.0);
    let title = ui.fonts.tag(&field("titleTag")).to_owned();
    ui.text_line(&title_style, Vec2::new(r.x, r.y), &title, 1.0);
    for (ly, x, text, first) in lines {
        if first && let Some((img, s)) = bullet.clone() {
            let (w, h) = (ui.sc(s.x as f32), ui.sc(s.y as f32));
            ui.quad(img, URect::new(r.x, r.y + ly, w, h), None, Color::WHITE);
        }
        ui.text_line(&obj_style, Vec2::new(r.x + x, r.y + ly), &text, 1.0);
    }
}

/// What the Shattered Realm's pane shows (`UIEndlessHud::Load` / `Update` / `Render`). Loaded from
/// `hudEndlessDungeonWindow` (`endlesshud_table.dbr`, 384x190 at x 10 / y 3, right / top), visible while the
/// player's region belongs to a floor of the dungeon. Drawn in order: the progress bar (floor progress / total,
/// `hud::Stat::EndlessProgress`) and the always-full orb, the background, the timer glow (a 350 ms pulse on every
/// timer add), the texts: "Shard" and the dungeons generated, "Chunk" and the floor number + 1 (boss floor
/// included), the bonus timer "mm:ss" (below 10 s it pulses red: alpha = triangle of
/// `(t % 1750) / 1750 * 1.25 + 0.35` folded at 0.975). Hover `UIEndlessHud::HitTestRollover`: each text's own box
/// (the bar first, its result dropped), Shard -> `endlessDungeonNameRollover`, Chunk -> `endlessFloorNameRollover`,
/// timer -> `endlessTimerRollover` (`^n^n` paragraph breaks show as blank spacer lines).
/// PORT: the timer's style record (`style_survivalpane_s`) exists only in the Crucible's mod, so
/// `style_endlessdungeon_s` stands in outside it.
#[derive(Default, Clone, PartialEq)]
pub struct EndlessView {
    pub active: bool,
    /// Floor index + 1 and the dungeons generated.
    pub floor: u32,
    pub shard: u32,
    pub timer_secs: i32,
    pub warning: bool,
    pub timer_adds: u32,
    /// Event 64 with a timer that was out (`Survival::timer_failures`) and event 65 with a loss (`timer_cuts`).
    pub timer_failures: u32,
    pub timer_cuts: u32,
    /// The dungeon's active floor index and whether its boss is dead (event 67's floor / boss complete sounds).
    pub active_floor: u32,
    pub boss_dead: bool,
}
anvil_ecs::resources!(EndlessView);

const ENDLESS_ROOT: RootTag = RootTag("shattered realm pane");

pub fn collect_endless(
    mut fresh: gd_game_core::session::NewSession,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    mut view: ResMut<EndlessView>,
) {
    if fresh.begun() {
        *view = EndlessView::default();
    }
    let Some(rt) = rt else { return };
    let s = &rt.story;
    let region = s.player.region.filter(|r| s.endless.in_dungeon(*r, false));
    let next = match region {
        Some(r) => EndlessView {
            active: true,
            floor: s.endless.floor_of(r).map_or(0, |i| i as u32 + 1),
            shard: s.endless.generated,
            timer_secs: s.game.survival.timer_ms.max(0) / 1000,
            warning: s.game.survival.timer_ms > 0 && s.game.survival.timer_ms < 10_000,
            timer_adds: s.game.survival.timer_adds,
            timer_failures: s.game.survival.timer_failures,
            timer_cuts: s.game.survival.timer_cuts,
            active_floor: s.endless.dungeon.as_ref().map_or(0, |d| d.active as u32),
            boss_dead: s.endless.boss_dead,
        },
        None => EndlessView::default(),
    };
    if *view != next {
        *view = next;
    }
}

/// The endless HUD's events (only while the pane shows): every timer change (event 65,
/// `UIEndlessHud::OnBonusTimerChanged`) pulses the timer glow, a positive one also plays `bonusTimeSound`; the
/// glow also pulses once when the bonus first drops to 60 s or less (the latch clears above it); the timer under
/// 10 s plays `timerTenSecondsSound` ([`timer_warning`]); event 64 with its byte false (`UIEndlessHud::OnTimerFailed`)
/// plays `timerFailedSound`; a floor completing (event 67, `UIEndlessHud::OnSoundEvent`) plays
/// `floorCompleteSound`, the boss's death `bossCompleteSound`.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn detect_endless_events(
    view: Res<EndlessView>,
    time: Res<Time>,
    data: Res<GameData>,
    state: &mut GlowState,
    sounds: &mut MessageWriter<gd_game_core::visuals::PlaySound>,
    mut fresh: gd_game_core::session::NewSession,
    // The timer adds, failures and cuts last seen while the pane showed (the view zeroes them while hidden).
    mut seen: Local<Option<[u32; 3]>>,
    mut last: Local<Option<(u32, bool)>>,
    mut low: Local<bool>,
    mut commands: Commands,
    audio: &mut gd_audio::Sounds,
    alive: Query<()>,
) {
    let counters = [view.timer_adds, view.timer_failures, view.timer_cuts];
    if fresh.begun() {
        *seen = None;
        *last = None;
        *low = false;
        state.endless_voice = None;
    }
    if !view.active {
        *seen = None;
        if let Some(e) = state.endless_voice.take() {
            commands.entity(e).try_despawn();
        }
        return;
    }
    let table = core::cell::LazyCell::new(|| {
        data.db
            .get(MASTER)
            .and_then(|m| m.str("hudEndlessDungeonWindow").map(str::to_owned))
            .and_then(|p| data.db.get(&p))
    });
    let mut play = |key: &str| {
        if let Some(pak) = table.as_ref().and_then(|t| t.str(key)) {
            sounds.write(gd_game_core::visuals::PlaySound { pak, at: None });
        }
    };
    let now = time.elapsed_secs_f64();
    let [adds, failures, cuts] = seen.unwrap_or(counters);
    if view.timer_adds > adds {
        state.started[3] = Some(now);
        play("bonusTimeSound");
    }
    if view.timer_cuts > cuts {
        state.started[3] = Some(now);
    }
    if view.timer_failures > failures {
        play("timerFailedSound");
    }
    *seen = Some(counters);
    let running = view.timer_secs > 0 || view.warning;
    let under_minute = running && view.timer_secs <= 60;
    if under_minute && !*low {
        state.started[3] = Some(now);
    }
    *low = under_minute || (*low && view.timer_secs <= 60);
    timer_warning(
        &mut commands,
        &data,
        audio,
        &alive,
        &mut state.endless_voice,
        view.warning,
        || table.as_ref().and_then(|t| t.str("timerTenSecondsSound")),
    );
    if let Some((floor, boss)) = *last {
        if view.active_floor > floor {
            play("floorCompleteSound");
        }
        if view.boss_dead && !boss {
            play("bossCompleteSound");
        }
    }
    *last = Some((view.active_floor, view.boss_dead));
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn build_endless_pane(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    view: Res<EndlessView>,
    roots: Roots,
    mut built: Local<Option<(UVec4, EndlessView, u64)>>,
    assets: &mut UiAssets,
    zones: &mut PaneRollovers,
    compass: Option<Res<gd_game::compass::CompassMode>>,
) {
    if fresh.begun() {
        *built = None;
    }
    let win = &*window;
    let size = win.physical_size();
    let mode = compass_mode(compass.as_deref());
    let sk = size
        .extend(mode as u32)
        .extend(assets.scale(size).to_bits());
    let generation = assets.fonts.generation;
    if size.x == 0
        || built
            .as_ref()
            .is_some_and(|(s, v, g)| *s == sk && *v == *view && *g == generation)
    {
        return;
    }
    *built = Some((sk, view.clone(), generation));
    zones.endless.clear();
    roots.despawn(&mut commands, ENDLESS_ROOT);
    if !view.active {
        return;
    }
    let root = gd_ui_kit::spawn_hud_overlay(&mut commands, ENDLESS_ROOT, &mut assets.seq);
    let mut ui = assets.ui(
        &mut commands,
        &data,
        root,
        assets.scale(size),
        1.0 / win.scale_factor(),
        Vec2::new(size.x as f32, size.y as f32),
    );
    let Some(table) = ui
        .record(MASTER)
        .and_then(|m| m.str("hudEndlessDungeonWindow").map(str::to_owned))
        .and_then(|p| ui.record(&p))
    else {
        return;
    };
    let field = |k: &str| table.str(k).unwrap_or("").to_owned();
    let pane = WindowDef::from_record(table).screen_rect(ui.screen.x, ui.screen.y, ui.s);
    let origin = Vec2::new(pane.x, pane.y) + hud_shift(ui.s, mode);
    gd_ui::hud::bar_field(
        &mut ui,
        &field("endlessProgressBar"),
        origin,
        gd_ui::hud::Stat::EndlessProgress,
    );
    gd_ui::hud::bar_field(
        &mut ui,
        &field("endlessOrbBitmap"),
        origin,
        gd_ui::hud::Stat::Full,
    );
    if let Some(Widget::Bitmap { bitmap, x, y }) = ui.widget(&field("endlessBackground")) {
        ui.bitmap(&bitmap, x, y, origin);
    }
    if let Some(Widget::Bitmap { bitmap, x, y }) = ui.widget(&field("endlessLowTimeGlow"))
        && let Some((image, px)) = ui.image(&bitmap)
    {
        let r = URect::new(
            origin.x + ui.sc(x),
            origin.y + ui.sc(y),
            ui.sc(px.x as f32),
            ui.sc(px.y as f32),
        );
        let e = ui
            .commands
            .spawn((ui.node(r), Visibility::Hidden, UiSeq(ui.seq.tick())))
            .id();
        ui.commands.entity(e).put(Glow { kind: 3, image });
        ui.commands.entity(ui.root).add_child(e);
    }
    for (names, rollover) in [
        (
            ["endlessDungeonName", "endlessDungeonCounter"],
            "endlessDungeonNameRollover",
        ),
        (
            ["endlessFloorName", "endlessFloorCounter"],
            "endlessFloorNameRollover",
        ),
        (["endlessTimer", "endlessTimer"], "endlessTimerRollover"),
    ] {
        for name in &names[..if names[0] == names[1] { 1 } else { 2 }] {
            if let Some(r) = ui.record(&field(name)) {
                let b = TextBox::from_record(r).rect;
                zones.endless.push(Zone {
                    field: rollover,
                    rect: URect::new(
                        origin.x + ui.sc(b.x),
                        origin.y + ui.sc(b.y),
                        ui.sc(b.w),
                        ui.sc(b.h),
                    ),
                    record: field(rollover),
                    lines: None,
                });
            }
        }
    }
    let text = |ui: &mut super::Ui, rec: &str, s: Option<String>| -> Option<Entity> {
        let r = ui.record(rec)?;
        let mut tb = TextBox::from_record(r);
        if tb
            .style
            .as_deref()
            .is_none_or(|p| ui.data.db.get(p).is_none())
        {
            tb.style = Some("records/ui/styles/text/style_endlessdungeon_s.dbr".to_owned());
        }
        let s = s.or_else(|| tb.tag.as_ref().map(|t| ui.fonts.tag(t).to_owned()))?;
        ui.text(&tb, origin, &s)
    };
    text(&mut ui, &field("endlessDungeonName"), None);
    text(&mut ui, &field("endlessFloorName"), None);
    text(
        &mut ui,
        &field("endlessDungeonCounter"),
        Some(view.shard.to_string()),
    );
    text(
        &mut ui,
        &field("endlessFloorCounter"),
        Some(view.floor.to_string()),
    );
    if let Some(e) = text(
        &mut ui,
        &field("endlessTimer"),
        Some(timer_text(view.timer_secs)),
    ) {
        ui.commands.entity(e).try_put(TimerText);
    }
}

#[derive(Clone, PartialEq)]
struct MutatorIcon {
    bitmap: String,
    name: String,
    description: String,
    /// The pak's attribute lines (localised, `^X` codes kept).
    attributes: Vec<String>,
}

#[derive(Default, Clone, PartialEq)]
pub struct MutatorView {
    icons: Vec<MutatorIcon>,
}
anvil_ecs::resources!(MutatorView);

const MUTATOR_ROOT: RootTag = RootTag("mutator pane");

/// The mutators the info icon window lists (`UIInfoIconWindow::Update`): always in the Crucible, in the Shattered
/// Realm while the player is in the dungeon, else in a challenge area that shows the HUD. An icon's attribute lines
/// (`UIInfoIconWindow::GetRolloverText`): the mutator's pak of the game difficulty at level 1 when it
/// `affectsPlayers`, else at the main player's character level, printed as an `AttributePak`'s text (class 19).
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn collect_mutators(
    mut fresh: gd_game_core::session::NewSession,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    data: Res<GameData>,
    hud: Res<gd_ui::HudValues>,
    mode: Res<gd_game_core::session::GameMode>,
    mut view: ResMut<MutatorView>,
    fonts: Res<super::text::FontCache>,
    mut last: Local<Option<(Vec<String>, usize, u32, u64)>>,
) {
    if fresh.begun() {
        *view = MutatorView::default();
        *last = None;
    }
    let Some(rt) = rt else { return };
    let s = &rt.story;
    let shown = s.game.survival_mode
        || s.player
            .region
            .is_some_and(|r| s.endless.in_dungeon(r, false));
    let list = if shown {
        Some(&s.game.survival.mutators)
    } else {
        hud.challenge_area.as_ref().map(|c| &c.mutators)
    };
    let empty = Vec::new();
    let inputs = (list.unwrap_or(&empty), mode.0.difficulty, hud.level);
    let generation = fonts.generation;
    if last.as_ref().is_some_and(|(l, d, lv, g)| {
        l == inputs.0 && *d == inputs.1 && *lv == inputs.2 && *g == generation
    }) {
        return;
    }
    *last = Some((inputs.0.clone(), inputs.1, inputs.2, generation));
    let icons = if let Some(list) = list {
        let tags = data.tags();
        let key = ["normalMutator", "eliteMutator"]
            .get(mode.0.difficulty)
            .copied()
            .unwrap_or("ultimateMutator");
        list.iter()
            .filter_map(|m| {
                let r = data.db.get(m)?;
                let level = if r.f32("affectsPlayers").is_some_and(|v| v != 0.0) {
                    1
                } else {
                    hud.level.max(1)
                };
                let attributes = r
                    .str(key)
                    .and_then(|p| data.db.get(p))
                    .map(|pak| {
                        use gd_sim::items::{resolve, tooltip};
                        let mut attrs = resolve::record_attrs_at(
                            pak,
                            resolve::Source::Base,
                            level as usize - 1,
                        );
                        attrs.sort_by_key(tooltip::store_rank);
                        attrs
                            .iter()
                            .filter_map(|a| tooltip::attribute_line_rich(tags, a))
                            .collect()
                    })
                    .unwrap_or_default();
                Some(MutatorIcon {
                    bitmap: r
                        .str("bitmapName")
                        .filter(|b| !b.is_empty())
                        .unwrap_or("ui/infoiconpane/generic_mutatoricon.tex")
                        .to_owned(),
                    name: r.str("mutatorName").unwrap_or("").to_owned(),
                    description: r.str("description").unwrap_or("").to_owned(),
                    attributes,
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    if view.icons != icons {
        view.icons = icons;
    }
}

/// Builds the mutator icons (`UIInfoIconWindow::Render`: icons laid right to left from the window's right edge
/// with `iconSpacing`, no background or text). Rollover: the name in text class 7, the description (when set) in
/// class 17, the attribute lines in class 19.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn build_mutators(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    view: Res<MutatorView>,
    roots: Roots,
    mut built: Local<Option<(UVec4, MutatorView, u64)>>,
    assets: &mut UiAssets,
    zones: &mut PaneRollovers,
    compass: Option<Res<gd_game::compass::CompassMode>>,
) {
    if fresh.begun() {
        *built = None;
    }
    let win = &*window;
    let size = win.physical_size();
    let mode = compass_mode(compass.as_deref());
    let sk = size
        .extend(mode as u32)
        .extend(assets.scale(size).to_bits());
    let generation = assets.fonts.generation;
    if size.x == 0
        || built
            .as_ref()
            .is_some_and(|(s, v, g)| *s == sk && *v == *view && *g == generation)
    {
        return;
    }
    *built = Some((sk, view.clone(), generation));
    zones.mutators.clear();
    roots.despawn(&mut commands, MUTATOR_ROOT);
    if view.icons.is_empty() {
        return;
    }
    let root = gd_ui_kit::spawn_hud_overlay(&mut commands, MUTATOR_ROOT, &mut assets.seq);
    let mut ui = assets.ui(
        &mut commands,
        &data,
        root,
        assets.scale(size),
        1.0 / win.scale_factor(),
        Vec2::new(size.x as f32, size.y as f32),
    );
    let Some(table) = ui
        .record(MASTER)
        .and_then(|m| m.str("hudInfoIconWindow").map(str::to_owned))
        .and_then(|p| ui.record(&p))
    else {
        return;
    };
    let pane = WindowDef::from_record(table).screen_rect(ui.screen.x, ui.screen.y, ui.s);
    let spacing = ui.sc(table.f32("iconSpacing").unwrap_or(6.0));
    let shift = hud_shift(ui.s, mode);
    let mut x = pane.x + pane.w + shift.x;
    let engine = ui.record("records/game/gameengine.dbr");
    let style = |class: usize| {
        engine
            .as_ref()
            .and_then(|e| e.str(gd_sim::items::tooltip::CLASS_KEYS[class]))
            .unwrap_or("records/ui/styles/text/style_textwhite_sizen_bold.dbr")
            .to_owned()
    };
    for icon in &view.icons {
        let Some((image, px)) = ui.image(&icon.bitmap) else {
            continue;
        };
        let (w, h) = (ui.sc(px.x as f32), ui.sc(px.y as f32));
        x -= w;
        let rect = URect::new(x, pane.y + shift.y, w, h);
        ui.quad(image, rect, None, Color::WHITE);
        let mut lines = vec![(style(7), ui.fonts.tag(&icon.name).to_owned(), false)];
        if !icon.description.is_empty() {
            lines.push((style(17), ui.fonts.tag(&icon.description).to_owned(), true));
        }
        lines.extend(icon.attributes.iter().map(|t| (style(19), t.clone(), true)));
        zones.mutators.push(Zone {
            field: "mutatorIcon",
            rect,
            record: gd_ui::lootfilter::RECORD.to_owned(),
            lines: Some(lines),
        });
        x -= spacing;
    }
}

/// `Game.PlayFullscreenGlow` (`GameEngine::ShowGlowEffect`): a trigger sets the target to 1 when it is 0.
#[derive(Default)]
pub struct GlowOverlay {
    level: f32,
    target: f32,
}
anvil_ecs::resources!(GlowOverlay);

/// The `InGameUI` overlay ramp (`InGameUI::Update`): the level follows its target at 1 per second; on
/// reaching 1 the target falls back to 0, so a trigger makes a 2 s triangle 0 -> 1 -> 0.
fn ramp(level: &mut f32, target: &mut f32, dt: f32) {
    if *level < *target {
        *level = (*level + dt).min(*target);
        if *level >= 1.0 {
            *target = 0.0;
        }
    } else if *level > *target {
        *level = (*level - dt).max(*target);
    }
}

const GLOW_OVERLAY_ROOT: RootTag = RootTag("glow overlay");

struct GlowOverlayNode;
anvil_ecs::components!(GlowOverlayNode);

fn overlay_pulse(clock: &RealTime) -> f32 {
    let ms = clock.elapsed().as_millis() as f64;
    ((ms * 0.003_141_593) % core::f64::consts::TAU) as f32
}

/// The fullscreen glow: `ui/hud/wavecompleted_glowoverlay01.tex` (hardcoded in the engine) over the whole screen
/// in white with alpha `clamp(level + 0.1 sin(t * 0.003141593 per ms), 0, 1)`, only with the `screenEffects`
/// option. PORT: plain alpha blending (the canvas default state's blend is not read).
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn fullscreen_glow(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    mut effects: MessageReader<gd_game_core::story::StoryEffect>,
    window: Res<Window>,
    data: Res<GameData>,
    clock: Res<RealTime>,
    mut glow: ResMut<GlowOverlay>,
    roots: Roots,
    mut nodes: Query<(&mut ImageNode, &mut Visibility), With<GlowOverlayNode>>,
    mut built: Local<Option<UVec2>>,
    mut assets: UiAssets,
    options: Res<gd_game_core::options::GameOptions>,
) {
    if fresh.begun() {
        *glow = GlowOverlay::default();
        *built = None;
    }
    for e in effects.read() {
        if matches!(e.0, gd_story::story::Effect::FullscreenGlow) && glow.target == 0.0 {
            debug!("ui: fullscreen glow");
            glow.target = 1.0;
        }
    }
    let glow = &mut *glow;
    ramp(&mut glow.level, &mut glow.target, clock.delta_secs());
    if (glow.level <= 0.0 && glow.target == 0.0) || !options.flag(Opt::ScreenEffects) {
        for (_, mut v) in &mut nodes {
            v.set_if_neq(Visibility::Hidden);
        }
        return;
    }
    let win = &*window;
    let size = win.physical_size();
    if *built != Some(size) || nodes.is_empty() {
        *built = Some(size);
        roots.despawn(&mut commands, GLOW_OVERLAY_ROOT);
        let root = gd_ui_kit::spawn_root(&mut commands, GLOW_OVERLAY_ROOT, 3, &mut assets.seq);
        let mut ui = assets.ui(
            &mut commands,
            &data,
            root,
            assets.scale(size),
            1.0 / win.scale_factor(),
            Vec2::new(size.x as f32, size.y as f32),
        );
        debug!("ui: fullscreen glow overlay built for ", size);
        if let Some((image, _)) = ui.image("ui/hud/wavecompleted_glowoverlay01.tex") {
            let e = ui.quad_stretch(
                image,
                URect::new(0.0, 0.0, size.x as f32, size.y as f32),
                Color::srgba(1.0, 1.0, 1.0, 0.0),
            );
            ui.commands.entity(e).try_put(GlowOverlayNode);
        }
        return;
    }
    let alpha = (overlay_pulse(&clock).sin() * 0.1 + glow.level).clamp(0.0, 1.0);
    for (mut img, mut v) in &mut nodes {
        img.color = Color::srgba(1.0, 1.0, 1.0, alpha);
        v.set_if_neq(Visibility::Inherited);
    }
}

/// The "sundered" overlay's ramp state (`InGameUI.sunderedLevel`, `InGameUI.sunderedTarget`).
#[derive(Default)]
pub struct SunderedOverlay {
    level: f32,
    target: f32,
}
anvil_ecs::resources!(SunderedOverlay);

const SUNDERED_ROOT: RootTag = RootTag("sundered");

struct SunderedNode;
anvil_ecs::components!(SunderedNode);

/// The "sundered" overlay (`InGameUI::Update` / `InGameUI::Render`): while the player's damage multiplier
/// accumulator (`Character::GetDamageMultiplier` = `DurationDamageManager::GetFixedDamage(61)`, from enemy skills'
/// `offensiveSlowDamageMult*`) is nonzero and the target is 0 the target becomes 1: the level repeats the 2 s
/// triangle ([`ramp`]) while the condition holds. `ui/hud/hud_statusoverlay_sundered01.tex` over the whole screen
/// above the HUD with alpha `clamp(sin(t * 0.003141593 per ms) * 0.3 + level, 0, 1)`, only with the
/// `screenEffects` option. PORT: plain alpha blending. `negativeDamageMult` does not feed it.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn sundered_overlay(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    clock: Res<RealTime>,
    values: Res<gd_ui::HudVitals>,
    mut state: ResMut<SunderedOverlay>,
    roots: Roots,
    mut nodes: Query<(&mut ImageNode, &mut Visibility), With<SunderedNode>>,
    mut built: Local<Option<UVec2>>,
    mut assets: UiAssets,
    options: Res<gd_game_core::options::GameOptions>,
) {
    if fresh.begun() {
        *state = SunderedOverlay::default();
        *built = None;
    }
    let state = &mut *state;
    if values.damage_taken_debuff != 0.0 && state.target == 0.0 {
        state.target = 1.0;
    }
    ramp(&mut state.level, &mut state.target, clock.delta_secs());
    if (state.level <= 0.0 && state.target == 0.0) || !options.flag(Opt::ScreenEffects) {
        for (_, mut v) in &mut nodes {
            v.set_if_neq(Visibility::Hidden);
        }
        return;
    }
    let win = &*window;
    let size = win.physical_size();
    if *built != Some(size) || nodes.is_empty() {
        *built = Some(size);
        roots.despawn(&mut commands, SUNDERED_ROOT);
        let root = gd_ui_kit::spawn_root(&mut commands, SUNDERED_ROOT, 3, &mut assets.seq);
        let mut ui = assets.ui(
            &mut commands,
            &data,
            root,
            assets.scale(size),
            1.0 / win.scale_factor(),
            Vec2::new(size.x as f32, size.y as f32),
        );
        if let Some((image, _)) = ui.image("ui/hud/hud_statusoverlay_sundered01.tex") {
            let e = ui.quad_stretch(
                image,
                URect::new(0.0, 0.0, size.x as f32, size.y as f32),
                Color::srgba(1.0, 1.0, 1.0, 0.0),
            );
            ui.commands.entity(e).try_put(SunderedNode);
        }
        return;
    }
    let alpha = (overlay_pulse(&clock).sin() * 0.3 + state.level).clamp(0.0, 1.0);
    for (mut img, mut v) in &mut nodes {
        img.color = Color::srgba(1.0, 1.0, 1.0, alpha);
        v.set_if_neq(Visibility::Inherited);
    }
}

const LOW_HEALTH_ROOT: RootTag = RootTag("low health");

struct LowHealthNode;
anvil_ecs::components!(LowHealthNode);

/// The low-health screen overlay (`InGameUI::Update` / `InGameUI::Render`): `system/textures/lowhealth.tex` over
/// the whole screen under the HUD, its level a pure function of the life fraction `p`: 0 above
/// `lowHealthEffectPercentage` (0.3) + 0.0125, `minOpacity` (0.7) at the threshold - 0.0125 (linear between), up to
/// 1 as life drops to 0; alpha is `clamp(sin(t * 0.003141593 per ms) * 0.1 + level)`; only with the
/// `screenEffects` option. PORT: the one-hit flash drawn over the HUD is not drawn.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn low_health_overlay(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    clock: Res<RealTime>,
    values: Res<gd_ui::HudVitals>,
    roots: Roots,
    mut nodes: Query<(&mut ImageNode, &mut Visibility), With<LowHealthNode>>,
    mut built: Local<Option<UVec2>>,
    mut assets: UiAssets,
    options: Res<gd_game_core::options::GameOptions>,
    mut limits: Local<Option<(f32, f32)>>,
) {
    if fresh.begun() {
        *built = None;
        *limits = None;
    }
    let (thr, min) = *limits.get_or_insert_with(|| {
        data.db.get(gd_ui_kit::MASTER).map_or((0.3, 0.7), |m| {
            (
                m.f32("lowHealthEffectPercentage").unwrap_or(0.3),
                m.f32("lowHealthEffectMinOpacity").unwrap_or(0.7),
            )
        })
    });
    let p = if values.health_max > 0.0 {
        values.health / values.health_max
    } else {
        1.0
    };
    let band = 0.0125;
    let level = if p > thr + band {
        0.0
    } else if p > thr - band {
        (1.0 - (p - (thr - band)) / (2.0 * band)) * min
    } else {
        (1.0 - p / (thr - band)) * (1.0 - min) + min
    };
    if level <= 0.0 || values.health_max <= 0.0 || !options.flag(Opt::ScreenEffects) {
        for (_, mut v) in &mut nodes {
            v.set_if_neq(Visibility::Hidden);
        }
        return;
    }
    let win = &*window;
    let size = win.physical_size();
    if *built != Some(size) || nodes.is_empty() {
        *built = Some(size);
        roots.despawn(&mut commands, LOW_HEALTH_ROOT);
        let root = gd_ui_kit::spawn_root(&mut commands, LOW_HEALTH_ROOT, -1, &mut assets.seq);
        let mut ui = assets.ui(
            &mut commands,
            &data,
            root,
            assets.scale(size),
            1.0 / win.scale_factor(),
            Vec2::new(size.x as f32, size.y as f32),
        );
        if let Some((image, _)) = ui.image("system/textures/lowhealth.tex") {
            let e = ui.quad_stretch(
                image,
                URect::new(0.0, 0.0, size.x as f32, size.y as f32),
                Color::srgba(1.0, 1.0, 1.0, 0.0),
            );
            ui.commands.entity(e).try_put(LowHealthNode);
        }
        return;
    }
    let alpha = (overlay_pulse(&clock).sin() * 0.1 + level).clamp(0.0, 1.0);
    for (mut img, mut v) in &mut nodes {
        img.color = Color::srgba(1.0, 1.0, 1.0, alpha);
        v.set_if_neq(Visibility::Inherited);
    }
}

pub struct SurvivalUiPlugin;

impl Plugin for SurvivalUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<SurvivalView>()
            .init_default::<EndlessView>()
            .init_default::<GlowState>()
            .init_default::<PaneRollovers>()
            .init_default::<GlowOverlay>()
            .init_default::<SunderedOverlay>()
            .init_default::<MutatorView>()
            .add_systems(
                Update,
                (
                    collect_views,
                    detect_all_events,
                    build_panes,
                    animate_pane,
                    fullscreen_glow,
                    sundered_overlay,
                    low_health_overlay,
                )
                    .chain()
                    .in_set(gd_ui_kit::UiPlaySet),
            );
    }
}
