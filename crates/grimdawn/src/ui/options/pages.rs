use super::*;
use gd_formats::options::Opt;
use gd_ui::state::options::Tab;

/// A page's columns of controls, in flow order (column-major). The coordinates are unset here; [`layout`]
/// measures the labels and places them.
///
/// PORT: the engine's page builder (`OptionsWindow::Load`) walks a fixed row cursor with hard-coded column
/// offsets; the port lays each tab out as columns of fixed-height rows, so an omitted option leaves no gap.
pub(super) fn page(tab: Tab) -> Vec<Vec<Ctl>> {
    fn check(k: Opt, t: &'static str) -> Ctl {
        Ctl::Check(k, t, 0.0, 0.0)
    }
    fn check_left(k: Opt, t: &'static str) -> Ctl {
        Ctl::CheckLeft(k, t, 0.0, 0.0, 0.0)
    }
    fn slider(k: Opt, t: &'static str) -> Ctl {
        Ctl::Slider(k, t, 0.0, 0.0, 0.0, 0.0)
    }
    fn drop(s: Shown, t: &'static str) -> Ctl {
        Ctl::Drop(s, t, 0.0, 0.0, 0.0, 0.0)
    }
    match tab {
        Tab::Gameplay => vec![
            vec![
                check(Opt::ClassicCasting, "tagGameplayOption29"),
                check(Opt::TargetLock, "tagGameplayOption20"),
                check(Opt::GamepadTargetLock, "tagGameplayOption31"),
                check(Opt::EvadeFollowCursor, "tagGameplayOption36"),
                check(Opt::LockMapRotation, "tagGameplayOption15"),
                check(Opt::LockItemPickup, "tagGameplayOption11"),
                check(Opt::DayNightCycle, "tagGameplayOption34"),
                check(Opt::QuickBuy, "tagGameplayOption02"),
            ],
            vec![
                check(Opt::BreakingMoveTo, "tagGameplayOption27"),
                check(Opt::CameraShake, "tagGameplayOption25"),
                check(Opt::Gore, "tagGameplayOption16"),
                // (`tagGameplayOption17`, `blood`, only with more than one entry: its list gets one, so never shown.)
                slider(Opt::CorpsePersistence, "tagGameplayOption19"),
                slider(Opt::InactiveUpdateRate, "tagGameplayOption23"),
                slider(Opt::AutoLootRadius, "tagGameplayOption32"),
                drop(Shown::Language, "tagGameplayOption09"),
                drop(Shown::MainMenu, "tagHUDOption20"),
            ],
        ],
        Tab::Interface => vec![
            vec![
                check(Opt::TutorialTips, "tagGameplayOption18"),
                check(Opt::ScreenEffects, "tagHUDOption21"),
                check(Opt::ErrorMessages, "tagGameplayOption30"),
                check(Opt::ExtraRollovers, "tagGameplayOption05"),
                check(Opt::ShowMonsterLevelOnRollover, "tagGameplayOption06"),
                check(Opt::DisplayDamage, "tagGameplayOption04"),
                check(Opt::CritMultipliers, "tagGameplayOption22"),
                check(Opt::AutoItemTooltips, "tagGameplayOption03"),
                check(Opt::SortConfirmBypass, "tagHUDOption09"),
                check(Opt::NewItemHighlight, "tagHUDOption22"),
                // PORT: the HUD FPS counter lives with the other interface toggles (the engine has no tag for it).
                check(Opt::ShowFPS, "Show FPS"),
            ],
            vec![
                check(Opt::TargetOutline, "tagGameplayOption14"),
                check(Opt::ShowTime, "tagHUDOption19"),
                check(Opt::HotbarCooldownCounter, "tagHUDOption14"),
                check(Opt::ToggledAurasSelf, "tagHUDOption15"),
                check(Opt::ToggledAurasOther, "tagHUDOption16"),
                check(Opt::ToggledWeaponEffects, "tagHUDOption17"),
                check(Opt::DetailItemTooltips, "tagHUDOption23"),
                check(Opt::StandardHUD, "tagHUDOption24"),
                check(Opt::TransferConfirmBypass, "tagHUDOption25"),
                check(Opt::LargeCursor, "tagHUDOption26"),
            ],
        ],
        Tab::HealthBars => vec![
            vec![
                check(Opt::PlayerLocalBar, "tagHUDOption06"),
                check(Opt::PlayerBars, "tagHUDOption01"),
                check(Opt::PlayerHealth, "tagHUDOption02"),
                check(Opt::PetBars, "tagHUDOption07"),
                check(Opt::MonsterBars, "tagHUDOption03"),
                check(Opt::MonsterHealth, "tagHUDOption04"),
                check(Opt::MonsterBarsUndamaged, "tagHUDOption08"),
                check(Opt::MonsterIcons, "tagHUDOption05"),
            ],
            vec![
                check(Opt::HealthBarsPercent, "tagHUDOption12"),
                check(Opt::PlayerBarsLarge, "tagHUDOption18"),
                check(Opt::MonsterBarsLarge, "tagHUDOption10"),
                check(Opt::BossBarsLarge, "tagHUDOption11"),
                check(Opt::MonsterBarsDebuffs, "tagHUDOption13"),
            ],
        ],
        Tab::Audio => vec![vec![
            drop(Shown::OutputDevice, "tagAudioOption07"),
            drop(Shown::InputDevice, "tagAudioOption09"),
            check(Opt::VoicechatEnabled, "tagAudioOption11"),
            check(Opt::VoicechatPushToTalk, "tagAudioOption13"),
            check(Opt::MicLoopback, "tagAudioOption10"),
            slider(Opt::MasterVolume, "tagAudioOption01"),
            slider(Opt::MusicVolume, "tagAudioOption02"),
            slider(Opt::EffectsVolume, "tagAudioOption03"),
            slider(Opt::AmbientVolume, "tagAudioOption04"),
            slider(Opt::DialogVolume, "tagAudioOption05"),
            slider(Opt::VoiceVolume, "tagAudioOption12"),
            check(Opt::ErrorSpeech, "tagAudioOption08"),
        ]],
        Tab::Video => vec![
            vec![
                drop(Shown::RenderDevice, "tagVideoOption30"),
                drop(Shown::WindowMode, "tagVideoOption29"),
                drop(Shown::Resolution, "tagVideoOption01"),
                check_left(Opt::Fxaa, "tagVideoOption13"),
                drop(Shown::Aniso, "tagVideoOption25"),
                drop(Shown::Quality(Opt::TextureQuality), "tagVideoOption02"),
                drop(Shown::Shadows, "tagVideoOption03"),
                slider(Opt::UiScale, "tagVideoOption23"),
                slider(Opt::Gamma, "tagVideoOption10"),
            ],
            vec![
                drop(Shown::Quality(Opt::DetailLevel), "tagVideoOption24"),
                drop(Shown::Quality(Opt::ReflectionQuality), "tagVideoOption04"),
                drop(Shown::Quality(Opt::FxQuality), "tagVideoOption27"),
                drop(Shown::Quality(Opt::LightingQuality), "tagVideoOption28"),
                drop(Shown::Weather, "tagVideoOption26"),
                drop(Shown::ColorBlind, "tagVideoOption12"),
                check(Opt::SyncToRefresh, "tagVideoOption11"),
                check(Opt::DetailObjects, "tagVideoOption09"),
                check(Opt::Ambientocclusion, "tagVideoOption15"),
                // PORT: the frame limiter (literal English label; the engine has no tag for it).
                drop(Shown::MaxFps, "FPS Limit"),
            ],
            vec![
                check(Opt::AdvancedEffects, "tagVideoOption08"),
                check(Opt::DepthOfField, "tagVideoOption05"),
                check(Opt::SoftParticles, "tagVideoOption06"),
                check(Opt::HdrLighting, "tagVideoOption16"),
                check(Opt::Fog, "tagVideoOption32"),
            ],
        ],
        // The key list fills the page above; the movement dropdown sits along its bottom edge. PORT: no gamepad, so
        // the real page's `gamepadSupport` check box is left out.
        Tab::KeyBindings => vec![vec![drop(Shown::Movement, "tagGameplayOption35")]],
        Tab::Network => vec![],
    }
}

pub(super) fn ctls(tab: Tab) -> Vec<Ctl> {
    page(tab).into_iter().flatten().collect()
}

/// The layout environment `build` measures with, in reference units: the page's content size (`pageExtent*`),
/// the check-box and dropdown-arrow texture widths, and a label-width measure.
pub(super) struct Env<M: FnMut(&str) -> f32> {
    pub size: Vec2,
    pub check_w: f32,
    pub arrow_w: f32,
    pub measure: M,
}

/// Side margin inside the page, gap between a label and its control, and the column gap range.
const PAD: f32 = 16.0;
const LABEL_GAP: f32 = 10.0;
const COL_GAP_MIN: f32 = 20.0;
const COL_GAP_MAX: f32 = 80.0;
/// The slider track's natural and minimum width, and the dropdown arrow's offset outside its box (reference
/// units).
const TRACK_W: f32 = 215.0;
const TRACK_MIN: f32 = 120.0;
const ARROW_GAP: f32 = 3.0;
/// The smallest a dropdown box may shrink to when the columns must fit a narrow page.
const DROP_MIN: f32 = 60.0;

/// A dropdown's box width (reference units) at shrink factor `f` (1 = natural): the audio device lists stay
/// wide, the others shrink toward [`DROP_MIN`].
fn drop_bw(s: Shown, f: f32) -> f32 {
    let nat = match s {
        Shown::OutputDevice | Shown::InputDevice => return 400.0,
        Shown::MaxFps => 110.0,
        _ => 200.0,
    };
    DROP_MIN + (nat - DROP_MIN) * f
}

fn track_w(f: f32) -> f32 {
    TRACK_MIN + (TRACK_W - TRACK_MIN) * f
}

/// A tab's row height, top margin, and whether its rows sit along the page bottom (the key list's footer).
fn tab_metrics(tab: Tab) -> (f32, f32, bool) {
    match tab {
        Tab::Gameplay => (40.0, 15.0, false),
        Tab::Interface => (36.0, 15.0, false),
        Tab::HealthBars => (40.0, 15.0, false),
        Tab::Audio => (33.0, 15.0, false),
        Tab::Video => (35.0, 20.0, false),
        Tab::KeyBindings => (35.0, 0.0, true),
        Tab::Network => (35.0, 0.0, false),
    }
}

/// Places a tab's controls: sizes the columns to their widest left labels, spreads them across the page
/// (shrinking dropdown boxes when they would not fit), and sets every control just past its label, clamped
/// inside the page's right edge. Returns the controls in flow order with page-local reference coordinates.
pub(super) fn layout<M: FnMut(&str) -> f32>(tab: Tab, env: &mut Env<M>) -> Vec<Ctl> {
    let mut cols = page(tab);
    let (row_h, top, bottom) = tab_metrics(tab);
    let n = cols.len();
    let usable = env.size.x - 2.0 * PAD;
    let mut label_max = vec![0.0f32; n];
    for (i, col) in cols.iter().enumerate() {
        for c in col {
            let lw = match *c {
                Ctl::CheckLeft(_, t, ..) | Ctl::Slider(_, t, ..) | Ctl::Drop(_, t, ..) => {
                    (env.measure)(t)
                }
                _ => 0.0,
            };
            label_max[i] = label_max[i].max(lw);
        }
    }
    // A row's width at shrink factor `f` (dropdown boxes and slider tracks shrink together).
    let mut row_w = |c: &Ctl, lm: f32, f: f32| -> f32 {
        match *c {
            Ctl::Check(_, t, ..) => env.check_w + LABEL_GAP + (env.measure)(t),
            Ctl::CheckLeft(..) => lm + LABEL_GAP + env.check_w,
            Ctl::Slider(..) => lm + LABEL_GAP + track_w(f),
            Ctl::Drop(s, ..) => lm + LABEL_GAP + drop_bw(s, f) + ARROW_GAP + env.arrow_w,
        }
    };
    let mut col_w = |col: &[Ctl], lm: f32, f: f32| -> f32 {
        col.iter().map(|c| row_w(c, lm, f)).fold(0.0, f32::max)
    };
    let mut widths_at =
        |f: f32| -> Vec<f32> { (0..n).map(|i| col_w(&cols[i], label_max[i], f)).collect() };
    let fits = |w: &[f32]| -> bool {
        w.iter().sum::<f32>() + COL_GAP_MIN * n.saturating_sub(1) as f32 <= usable
    };
    // The largest shrink factor whose columns fit the page (1 = natural widths; binary search down to 0).
    let mut f = 1.0;
    if n > 1 && !fits(&widths_at(f)) {
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if fits(&widths_at(mid)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        f = lo;
    }
    let widths = widths_at(f);
    let total: f32 = widths.iter().sum();
    let gap = if n > 1 {
        ((usable - total) / (n - 1) as f32).clamp(COL_GAP_MIN, COL_GAP_MAX)
    } else {
        0.0
    };
    let mut x = PAD;
    for (i, col) in cols.iter_mut().enumerate() {
        let col_right = (x + widths[i]).min(env.size.x - PAD);
        let lm = label_max[i];
        let base_y = if bottom {
            env.size.y - row_h - 8.0
        } else {
            top
        };
        for (r, c) in col.iter_mut().enumerate() {
            let cy = base_y + row_h * r as f32 + row_h * 0.5;
            let ctrl_x = x + lm + LABEL_GAP;
            match c {
                Ctl::Check(_, _, bx, by) => {
                    *bx = x;
                    *by = cy - 12.0;
                }
                Ctl::CheckLeft(_, _, lx, lcy, bx) => {
                    *lx = x;
                    *lcy = cy;
                    *bx = ctrl_x.min(col_right - env.check_w).max(x);
                }
                Ctl::Slider(_, _, lx, lcy, x0, x1) => {
                    *lx = x;
                    *lcy = cy;
                    let tw = track_w(f);
                    let a = ctrl_x.min(col_right - tw).max(x);
                    *x0 = a;
                    *x1 = a + tw;
                }
                Ctl::Drop(s, _, lx, lcy, x0, x1) => {
                    *lx = x;
                    *lcy = cy;
                    let bw = drop_bw(*s, f);
                    let a = ctrl_x.min(col_right - bw - ARROW_GAP - env.arrow_w).max(x);
                    let bw = (col_right - a - ARROW_GAP - env.arrow_w).min(bw).max(20.0);
                    *x0 = a;
                    *x1 = a + bw;
                }
            }
        }
        x += widths[i] + gap;
    }
    cols.into_iter().flatten().collect()
}

/// What a dropdown's rows / shown text read besides the draft: the audio device lists, render adapters, mounted
/// localisations, primary monitor and tag table. `screen` (physical size) is the resolution fallback.
pub(super) struct ChoiceCtx<'a> {
    devices: &'a gd_audio::devices::AudioDevices,
    pub adapters: &'a crate::render_devices::RenderAdapters,
    pub languages: &'a [&'static gd_formats::text::Language],
    pub tags: &'a gd_formats::text::TagTable,
    monitor: Option<&'a anvil_scene::window::Monitor>,
    screen: Vec2,
}

impl<'a> ChoiceCtx<'a> {
    pub(super) fn new(
        devices: &'a gd_audio::devices::AudioDevices,
        monitor: Option<&'a anvil_scene::window::Monitor>,
        screen: Vec2,
        adapters: &'a crate::render_devices::RenderAdapters,
        languages: &'a [&'static gd_formats::text::Language],
        tags: &'a gd_formats::text::TagTable,
    ) -> Self {
        Self {
            devices,
            adapters,
            languages,
            tags,
            monitor,
            screen,
        }
    }
}

/// A device dropdown's rows: row 0 "Default" sets index 0 (the system default), row k + 1 sets the list's entry k.
fn device_rows(
    k: Opt,
    entries: &[gd_audio::devices::AudioDeviceEntry],
) -> Vec<(String, Vec<(Opt, Value)>)> {
    core::iter::once(("Default".to_string(), vec![(k, Value::Int(0))]))
        .chain(
            entries
                .iter()
                .enumerate()
                .map(|(i, e)| (e.name.clone(), vec![(k, Value::Int(i as i32 + 1))])),
        )
        .collect()
}

/// The device a stored index shows: 0 / out of range → "Default", else the entry's name.
fn device_shown(index: i32, entries: &[gd_audio::devices::AudioDeviceEntry]) -> String {
    index
        .checked_sub(1)
        .and_then(|i| entries.get(i as usize))
        .map_or_else(|| "Default".to_string(), |e| e.name.clone())
}

/// The stored `language` option string (e.g. "English"); the factory default when the value is missing or
/// not a string.
pub(super) fn language_option(o: &GameOptions) -> &str {
    match o.get(Opt::Language) {
        Value::Str(s) => s,
        _ => "English",
    }
}

/// A render adapter's row label: "`[i] name`" — 1-based display, the stored `device` index is 0-based.
fn adapter_label(i: usize, e: &crate::render_devices::RenderAdapter) -> String {
    format!("[", i + 1, "] ", e.name)
}

/// The aspect suffix the engine appends to a resolution label (`OptionsWindow::AddResolutionDropBox`): the
/// gcd-reduced ratio when it is one of 16:9 / 16:10 / 21:9 / 32:9.
fn aspect_suffix(w: u32, h: u32) -> &'static str {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    if h == 0 {
        return "";
    }
    let g = gcd(w, h);
    match (w / g, h / g) {
        (16, 9) => " (16:9)",
        (16, 10) => " (16:10)",
        (21, 9) => " (21:9)",
        (32, 9) => " (32:9)",
        _ => "",
    }
}

/// A mode's row label: "{w} x {h} @{hz}hz" + the aspect suffix.
fn mode_label(w: u32, h: u32, millihertz: u32) -> String {
    format!(
        w,
        " x ",
        h,
        " @",
        millihertz / 1000,
        "hz",
        aspect_suffix(w, h)
    )
}

/// The stored `resolution` when it passes the window-size clamp ([`crate::settings::window_size`]).
fn stored_resolution(o: &GameOptions) -> Option<(u32, u32)> {
    match o.get(Opt::Resolution) {
        Value::Vec2(w, h) => crate::settings::window_size(*w, *h),
        _ => None,
    }
}

/// The resolution dropdown's rows (`OptionsWindow::AddResolutionDropBox`): the effective primary monitor's modes
/// at least 1024 x 720, labelled and deduped, ascending by (w, h); when the stored resolution is valid but no
/// mode row carries it, the window's physical size is appended as the last row.
/// PORT: a row writes `resolution` only (the engine also writes `refreshRate`).
/// PORT: no synthetic common resolutions; the list is the monitor's modes (and that fallback row).
fn resolution_rows(o: &GameOptions, ctx: &ChoiceCtx) -> Vec<(String, Vec<(Opt, Value)>)> {
    let mut rows: Vec<(String, Vec<(Opt, Value)>)> = Vec::new();
    if let Some(m) = ctx.monitor {
        let mut modes: Vec<(u32, u32, u32)> = m
            .video_modes
            .iter()
            .filter(|v| v.physical_size.x >= 1024 && v.physical_size.y >= 720)
            .map(|v| {
                (
                    v.physical_size.x,
                    v.physical_size.y,
                    v.refresh_rate_millihertz,
                )
            })
            .collect();
        modes.sort_by_key(|&(w, h, _)| (w, h));
        for (w, h, hz) in modes {
            let label = mode_label(w, h, hz);
            if rows.iter().any(|(l, _)| *l == label) {
                continue;
            }
            rows.push((
                label,
                vec![(Opt::Resolution, Value::Vec2(w as i32, h as i32))],
            ));
        }
    }
    let carries = |rows: &[(String, Vec<(Opt, Value)>)], w: u32, h: u32| {
        rows.iter().any(|(_, sets)| {
            matches!(sets.first(), Some((_, Value::Vec2(rw, rh))) if (*rw as u32, *rh as u32) == (w, h))
        })
    };
    if let Some((sw, sh)) = stored_resolution(o)
        && !carries(&rows, sw, sh)
    {
        let (w, h) = (ctx.screen.x as u32, ctx.screen.y as u32);
        rows.push((
            format!(w, " x ", h),
            vec![(Opt::Resolution, Value::Vec2(w as i32, h as i32))],
        ));
    }
    rows
}

/// The resolution the dropdown shows: the stored option when valid, else the effective auto size (the primary
/// monitor's physical size, else the window's). Shown as the matching row's label, else "{w} x {h}".
fn resolution_shown(o: &GameOptions, ctx: &ChoiceCtx) -> String {
    let (w, h) = stored_resolution(o).unwrap_or_else(|| {
        ctx.monitor
            .map(|m| m.physical_size)
            .map(|s| (s.x, s.y))
            .unwrap_or((ctx.screen.x as u32, ctx.screen.y as u32))
    });
    resolution_rows(o, ctx)
        .into_iter()
        .find(|(_, sets)| {
            matches!(sets.first(), Some((_, Value::Vec2(rw, rh))) if (*rw as u32, *rh as u32) == (w, h))
        })
        .map(|(label, _)| label)
        .unwrap_or_else(|| format!(w, " x ", h))
}

/// Movement-type rows (`OptionsWindow::Load`): (display tag, English fallback) in `movementType` order.
const MOVEMENT: [(&str, &str); 3] = [
    ("tagMovementClassic", "Classic"),
    ("tagMovementKeyboard", "Keyboard"),
    ("tagMovementKeyboardOnly", "Keyboard Only"),
];

/// Window-mode rows (`OptionsWindow::AddWindowModeDropBox`): (display tag, English fallback) in `screenMode`
/// order.
const WINDOW_MODE: [(&str, &str); 3] = [
    ("tagFullscreen", "Fullscreen"),
    ("tagWindowed", "Windowed"),
    ("tagFullscreenWindowed", "Windowed (Borderless)"),
];

/// Color-blind rows (`OptionsWindow::Load`): (display tag, English fallback) in `colorblind` order.
const COLOR_BLIND: [(&str, &str); 4] = [
    ("tagNormal", "Normal"),
    ("tagProtanopia", "Protanopia"),
    ("tagDeuteranopia", "Deuteranopia"),
    ("tagTritanopia", "Tritanopia"),
];

/// A dropdown value's localized label: the tag's text (`LocalizationManager::Localize`), the English fallback
/// when the tag is missing.
fn label(ctx: &ChoiceCtx, key: &str, fallback: &str) -> String {
    ctx.tags.get(key).unwrap_or(fallback).to_string()
}

/// The value a closed dropdown box shows, localized like the open rows ([`choices`]); product names, language
/// display names and the host's device / resolution / render-device labels stay invariant.
pub(super) fn shown_text(s: Shown, o: &GameOptions, ctx: &ChoiceCtx) -> String {
    match s {
        Shown::Language => gd_formats::text::LANGUAGES
            .iter()
            .find(|l| l.option == language_option(o))
            .map_or("English (US)", |l| l.name)
            .into(),
        Shown::MainMenu => [
            "Grim Dawn",
            "Ashes of Malmouth",
            "Forgotten Gods",
            "Fangs of Asterkarn",
        ]
        .get(o.int(Opt::MainMenu).clamp(0, 3) as usize)
        .copied()
        .unwrap_or_default()
        .into(),
        Shown::OutputDevice => device_shown(o.int(Opt::SoundDevice), &ctx.devices.output),
        Shown::InputDevice => device_shown(o.int(Opt::CaptureDevice), &ctx.devices.input),
        // The stored `device` index clamped to the adapter list (out of range → row 0); no adapter
        // enumerated (headless) keeps the placeholder.
        Shown::RenderDevice => {
            let entries = &ctx.adapters.entries;
            if entries.is_empty() {
                "[1] Vulkan".into()
            } else {
                let i = o.int(Opt::Device).clamp(0, entries.len() as i32 - 1) as usize;
                adapter_label(i, &entries[i])
            }
        }
        // `OptionsWindow::AddWindowModeDropBox`: 0 Fullscreen, 1 Windowed, 2 Windowed (Borderless).
        Shown::WindowMode => {
            let (tag, en) = WINDOW_MODE[o.int(Opt::ScreenMode).clamp(0, 2) as usize];
            label(ctx, tag, en)
        }
        Shown::Resolution => resolution_shown(o, ctx),
        Shown::Aniso => match o.int(Opt::AnisotropicFiltering) {
            n if n <= 1 => label(ctx, "tagOptionOff", "Off"),
            n => format!(n, "x"),
        },
        Shown::Quality(_) | Shown::Weather | Shown::Shadows => {
            let i = selected(s, o);
            let (tag, en) = match s {
                Shown::Quality(_) => (QUALITY[i].0, quality_english(QUALITY[i].0)),
                _ if i == 0 => ("tagOptionOff", "Off"),
                _ => (QUALITY[i - 1].0, quality_english(QUALITY[i - 1].0)),
            };
            label(ctx, tag, en)
        }
        Shown::ColorBlind => {
            let (tag, en) = COLOR_BLIND[o.int(Opt::Colorblind).clamp(0, 3) as usize];
            label(ctx, tag, en)
        }
        Shown::Movement => {
            let (tag, en) = MOVEMENT[o.int(Opt::MovementType).clamp(0, 2) as usize];
            label(ctx, tag, en)
        }
        // PORT: the frame-limiter cap; a value no row carries shows as its number (like a resolution).
        Shown::MaxFps => {
            let n = o.int(Opt::MaxFPS);
            if n <= 0 {
                label(ctx, "tagOptionOff", "Off")
            } else {
                format!(n)
            }
        }
    }
}

/// Quality display tags (`Options::PrintToConsole`) and their file spelling.
pub(super) const QUALITY: [(&str, &str); 5] = [
    ("tagVideoLevel03", "low"),
    ("tagVideoLevel02", "medium"),
    ("tagVideoLevel01", "high"),
    ("tagVideoLevel04", "very high"),
    ("tagVideoLevel06", "ultra"),
];

/// PORT: the `maxFPS` dropdown's caps, after the leading Off (0, uncapped).
const FPS_CAPS: [i32; 5] = [30, 60, 120, 144, 240];

/// The English quality names: the fallback when a tag is missing (an unknown tag keeps medium).
fn quality_english(tag: &str) -> &'static str {
    match tag {
        "tagVideoLevel03" => "Low",
        "tagVideoLevel02" => "Medium",
        "tagVideoLevel01" => "High",
        "tagVideoLevel04" => "Very High",
        "tagVideoLevel06" => "Ultra",
        _ => "Medium",
    }
}

/// Number of quality entries a dropdown offers (without the leading Off of weather / shadows).
/// `OptionsWindow::AddQualityDropBox`: textureQuality Low..High (3); fxQuality, lightingQuality and weather
/// Low..Very High (4); detailLevel (5); shadows Low..Ultra (5) after Off.
pub(super) fn level_count(s: Shown) -> usize {
    match s {
        Shown::Quality(Opt::TextureQuality) => 3,
        Shown::Quality(Opt::DetailLevel) | Shown::Shadows => 5,
        _ => 4,
    }
}

/// The first `n` [`QUALITY`] entries (display tag, file spelling), mapped to rows.
pub(super) fn levels<T>(n: usize, f: impl Fn((&'static str, &'static str)) -> T) -> Vec<T> {
    QUALITY[..n].iter().copied().map(f).collect()
}

/// The quality in the file as an index. `Options::LoadFile`: "low" 0, "high" 2, "very high" 3,
/// "ultra" 4, anything else 1 (medium).
pub(super) fn quality_level(o: &GameOptions, k: Opt) -> usize {
    let q = o.quality(k);
    QUALITY.iter().position(|(_, v)| *v == q).unwrap_or(1)
}

/// The list item a dropdown shows as selected. `OptionsWindow::Load`: the stored quality index clamped to the entry
/// count (a file's "ultra" texture quality shows as High, the file value is kept until a pick); weather: item 0 when
/// `weatherEnabled` is off, else quality + 1; shadows: item 0 when `shadows` is off, else `shadowQuality` + 1.
pub(super) fn selected(s: Shown, o: &GameOptions) -> usize {
    let max = level_count(s) - 1;
    match s {
        Shown::MaxFps => FPS_CAPS
            .iter()
            .position(|&n| n == o.int(Opt::MaxFPS))
            .map_or(0, |i| i + 1),
        Shown::Quality(k) => quality_level(o, k).min(max),
        Shown::Weather if !o.flag(Opt::WeatherEnabled) => 0,
        Shown::Weather => quality_level(o, Opt::WeatherQuality).min(max) + 1,
        Shown::Shadows if !o.flag(Opt::Shadows) => 0,
        Shown::Shadows => quality_level(o, Opt::ShadowQuality).min(max) + 1,
        _ => 0,
    }
}

/// A dropdown's rows: (text, the options a pick sets). The render-device list is the host's Vulkan adapters
/// (0-based `device` index, no Default row) and the language list the mounted localisations; the file spells
/// qualities in lower case. Row texts localize like [`shown_text`], so the selection matching holds.
pub(super) fn choices(
    s: Shown,
    o: &GameOptions,
    ctx: &ChoiceCtx,
) -> Vec<(String, Vec<(Opt, Value)>)> {
    let ints = |k: Opt, names: &[&str]| {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.to_string(), vec![(k, Value::Int(i as i32))]))
            .collect()
    };
    // (display tag, English fallback) pairs; the pick still sets the row's index.
    let tagged_ints = |k: Opt, rows: &[(&str, &str)]| {
        rows.iter()
            .enumerate()
            .map(|(i, &(tag, en))| (label(ctx, tag, en), vec![(k, Value::Int(i as i32))]))
            .collect()
    };
    match s {
        Shown::MainMenu => ints(
            Opt::MainMenu,
            &[
                "Grim Dawn",
                "Ashes of Malmouth",
                "Forgotten Gods",
                "Fangs of Asterkarn",
            ],
        ),
        Shown::WindowMode => tagged_ints(Opt::ScreenMode, &WINDOW_MODE),
        Shown::ColorBlind => tagged_ints(Opt::Colorblind, &COLOR_BLIND),
        Shown::Movement => tagged_ints(Opt::MovementType, &MOVEMENT),
        Shown::MaxFps => core::iter::once((
            label(ctx, "tagOptionOff", "Off"),
            vec![(Opt::MaxFPS, Value::Int(0))],
        ))
        .chain(
            FPS_CAPS
                .iter()
                .map(|&n| (format!(n), vec![(Opt::MaxFPS, Value::Int(n))])),
        )
        .collect(),
        Shown::Aniso => [1, 2, 4, 8, 16]
            .into_iter()
            .map(|n| {
                (
                    if n == 1 {
                        label(ctx, "tagOptionOff", "Off")
                    } else {
                        format!(n, "x")
                    },
                    vec![(Opt::AnisotropicFiltering, Value::Int(n))],
                )
            })
            .collect(),
        Shown::Quality(k) => levels(level_count(s), |(tag, v)| {
            (
                label(ctx, tag, quality_english(tag)),
                vec![(k, Value::Quality(v.to_string()))],
            )
        }),
        Shown::Weather => core::iter::once((
            label(ctx, "tagOptionOff", "Off"),
            vec![(Opt::WeatherEnabled, Value::Bool(false))],
        ))
        .chain(levels(level_count(s), |(tag, v)| {
            (
                label(ctx, tag, quality_english(tag)),
                vec![
                    (Opt::WeatherEnabled, Value::Bool(true)),
                    (Opt::WeatherQuality, Value::Quality(v.to_string())),
                ],
            )
        }))
        .collect(),
        Shown::Shadows => core::iter::once((
            label(ctx, "tagOptionOff", "Off"),
            vec![(Opt::Shadows, Value::Bool(false))],
        ))
        .chain(levels(level_count(s), |(tag, v)| {
            (
                label(ctx, tag, quality_english(tag)),
                vec![
                    (Opt::Shadows, Value::Bool(true)),
                    (Opt::ShadowQuality, Value::Quality(v.to_string())),
                ],
            )
        }))
        .collect(),
        Shown::OutputDevice => device_rows(Opt::SoundDevice, &ctx.devices.output),
        // PORT: the engine binds this list to `soundDevice` (an `OptionsWindow::Load` bug), not replicated.
        Shown::InputDevice => device_rows(Opt::CaptureDevice, &ctx.devices.input),
        Shown::Resolution => resolution_rows(o, ctx),
        Shown::RenderDevice => ctx
            .adapters
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                (
                    adapter_label(i, e),
                    vec![(Opt::Device, Value::Int(i as i32))],
                )
            })
            .collect(),
        Shown::Language => ctx
            .languages
            .iter()
            .map(|l| {
                (
                    l.name.to_string(),
                    vec![(Opt::Language, Value::Str(l.option.to_string()))],
                )
            })
            .collect(),
    }
}

/// The knob's bitmap index into [`KNOB`] (`MenuSlider::Draw`): held while dragged, else lit while the cursor is
/// on the knob, else up.
pub(super) fn knob_bitmap(dragged: bool, hovered: bool) -> usize {
    match (dragged, hovered) {
        (true, _) => 1,
        (false, true) => 2,
        _ => 0,
    }
}

/// The rollover text tag of the control labelled `label` (`OptionsWindow::Load`): the label's
/// `tag<Page>Option<NN>` with `Option` → `Desc`, except the microphone list and the three voice-chat boxes,
/// whose rollover repeats the label.
pub(super) fn rollover_tag(label: &str) -> String {
    match label {
        "tagAudioOption09" | "tagAudioOption10" | "tagAudioOption11" | "tagAudioOption13" => {
            label.to_string()
        }
        _ => label.replacen("Option", "Desc", 1),
    }
}

/// A slider option's value as 0..1 and back. PORT: corpse persistence / background FPS / auto loot radius are
/// taken as 0..1 too.
pub(super) fn slider_get(o: &GameOptions, k: Opt) -> f32 {
    o.float(k).clamp(0.0, 1.0)
}
