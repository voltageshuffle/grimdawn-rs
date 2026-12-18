//! `GD_SHOT`: save a screenshot after `GD_SHOT_FRAMES` (default 120)
//! frames or `GD_SHOT_SECS` (default 90) seconds, whichever comes first, then
//! exit. With `GD_SHOT_ON=<text>` the capture is tied to an event instead:
//! the first cast skill or spawned effect whose record contains `text`
//! ([`gd_game_core::visuals::notify`]), plus `GD_SHOT_DELAY` seconds (comma list for several
//! shots: `x.jpg` → `x-0.jpg`, `x-1.jpg`, ...; default 0.3). A watchdog thread ends
//! the process if the frame loop stalls. The capture itself is the gfx renderer's
//! readback: setting `GfxScreenshot.path` makes the main-window drive render that
//! frame with readback into `GfxScreenshot.taken`, which [`tick`] writes as a JPEG.
use crate::prelude::*;
use anvil_platform::fs;
use anvil_platform::time::Instant;
use gd_formats::jpeg::{self, Format, Sampling};

pub struct AutoShotPlugin;

struct Shot {
    path: String,
    at: u32,
    frame: u32,
    secs: f32,
    requested: Option<Instant>,
    start: Instant,
    /// `GD_SHOT_ON` delays still to take (secs after the trigger) and taken files.
    delays: Vec<f32>,
    taken: Vec<String>,
}
anvil_ecs::resources!(Shot);

impl Plugin for AutoShotPlugin {
    fn build(&self, app: &mut App) {
        let hooks = app
            .world()
            .resource::<gd_game_core::hooks::Hooks>()
            .shot
            .clone();
        let Some(path) = hooks.path else {
            return;
        };
        let (at, secs) = (hooks.frames, hooks.secs);
        let deadline = anvil_platform::time::Duration::from_secs_f32(secs + 60.0);
        let watchdog = anvil_platform::thread::spawn("shot-watchdog", move || {
            anvil_platform::time::sleep(deadline);
            let mut err = anvil_platform::io::Stderr;
            fmtln!(
                err,
                "GD_SHOT watchdog: no screenshot after ",
                Fixed(deadline.as_secs_f32(), 1),
                " s, exiting"
            );
            anvil_platform::process::exit(2);
        });
        drop(watchdog);
        let start = Instant::now();
        let delays = hooks.delays;
        app.insert_resource(Shot {
            path,
            at,
            frame: 0,
            secs,
            requested: None,
            start,
            delays,
            taken: Vec::new(),
        })
        .init_default::<gd_render::gfx::GfxScreenshot>()
        .add_systems(Update, tick);
    }
}

fn tick(
    mut shot: ResMut<Shot>,
    mut screenshot: ResMut<gd_render::gfx::GfxScreenshot>,
    mut exit: MessageWriter<AppExit>,
    trigger: Option<Res<gd_game_core::visuals::ShotTrigger>>,
) {
    shot.frame += 1;
    if let Some(taken) = screenshot.taken.take() {
        save_jpg(&taken);
    }
    if !shot.delays.is_empty() || !shot.taken.is_empty() {
        let fired = trigger.and_then(|t| t.0);
        if let Some(t0) = fired
            && let Some(&d) = shot.delays.first()
            && t0.elapsed().as_secs_f32() >= d
        {
            shot.delays.remove(0);
            let n = shot.taken.len();
            let many = shot.delays.len() + n > 0;
            let path = if many {
                shot.path.replacen(".jpg", &format!("-", n, ".jpg"), 1)
            } else {
                shot.path.clone()
            };
            info!(
                "GD_SHOT_ON: capturing ",
                path, " ", d, " s after the trigger"
            );
            fs::remove_file(&path).unwrap_or_default();
            screenshot.path = Some(path.clone());
            shot.taken.push(path);
        }
        if shot.delays.is_empty()
            && shot
                .taken
                .iter()
                .all(|p| fs::metadata(p).is_ok_and(|m| m.len > 0))
        {
            exit.write(AppExit::Success);
        }
        if fired.is_none() && shot.start.elapsed().as_secs_f32() >= shot.secs {
            warn!("GD_SHOT_ON: no trigger within ", shot.secs, " s");
            exit.write(AppExit::Success);
        }
        return;
    }
    if shot.requested.is_none()
        && (shot.frame >= shot.at || shot.start.elapsed().as_secs_f32() >= shot.secs)
    {
        info!(
            "GD_SHOT: capturing at frame ",
            shot.frame,
            " (",
            Fixed(shot.start.elapsed().as_secs_f32(), 1),
            " s)"
        );
        fs::remove_file(&shot.path).unwrap_or_default();
        screenshot.path = Some(shot.path.clone());
        shot.requested = Some(Instant::now());
    }
    // The gfx drive reads the frame back in this frame's Last and the next tick saves it: wait for the file
    // (give up after 20 s).
    if let Some(t) = shot.requested
        && (fs::metadata(&shot.path).is_ok_and(|m| m.len > 0) || t.elapsed().as_secs() > 20)
    {
        exit.write(AppExit::Success);
    }
}

fn save_jpg(shot: &gd_render::gfx::plugin::TakenShot) {
    if let Err(e) = write_jpg(&shot.path, shot.width, shot.height, &shot.rgba) {
        error!("GD_SHOT: save ", shot.path, ": ", e);
    }
}

/// A JPEG of `rgba` (`w * h * 4` bytes, rows top to bottom; alpha dropped, full-resolution chroma so UI text stays
/// legible).
fn write_jpg(path: &str, w: u32, h: u32, rgba: &[u8]) -> fs::Result<()> {
    fs::write(
        path,
        &jpeg::encode(w, h, Format::Rgba, Sampling::Full, rgba),
    )
}
