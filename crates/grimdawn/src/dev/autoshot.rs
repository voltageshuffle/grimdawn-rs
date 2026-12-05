//! `GD_SHOT`: save a screenshot after `GD_SHOT_FRAMES` (default 120)
//! frames or `GD_SHOT_SECS` (default 90) seconds, whichever comes first, then
//! exit. With `GD_SHOT_ON=<text>` the capture is tied to an event instead:
//! the first cast skill or spawned effect whose record contains `text`
//! ([`notify`]), plus `GD_SHOT_DELAY` seconds (comma list for several
//! shots: `x.png` → `x-0.png`, `x-1.png`, ...; default 0.3). A watchdog thread ends
//! the process if the frame loop stalls. The capture itself is the gfx renderer's
//! readback: setting `GfxScreenshot.path` makes the main-window drive render that
//! frame with readback into `GfxScreenshot.taken`, which [`tick`] writes as a PNG.
use crate::prelude::*;
use anvil_platform::fs;
use anvil_platform::time::Instant;
use core::fmt::Write as _;

pub struct AutoShotPlugin;

#[derive(Resource)]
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

impl Plugin for AutoShotPlugin {
    fn build(&self, app: &mut App) {
        // `main` inserts the hooks before the plugins.
        let hooks = app
            .world()
            .resource::<gd_game_core::hooks::Hooks>()
            .shot
            .clone();
        let Some(path) = hooks.path else {
            return;
        };
        let (at, secs) = (hooks.frames, hooks.secs);
        let deadline = core::time::Duration::from_secs_f32(secs + 60.0);
        let watchdog = anvil_platform::thread::spawn("shot-watchdog", move || {
            anvil_platform::time::sleep(deadline);
            writeln!(
                anvil_platform::io::Stderr,
                "GD_SHOT watchdog: no screenshot after {deadline:?}, exiting"
            )
            .unwrap_or_default();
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
        .add_systems(Update, tick)
        .add_systems(Startup, no_vsync);
    }
}

/// Unattended runs must not block on presentation: compositors throttle occluded windows, which stalls FIFO
/// swapchains.
fn no_vsync(mut window: ResMut<Window>) {
    window.present_mode = anvil_scene::window::PresentMode::AutoNoVsync;
}

fn tick(
    mut shot: ResMut<Shot>,
    mut screenshot: ResMut<gd_render::gfx::GfxScreenshot>,
    mut exit: MessageWriter<AppExit>,
    trigger: Option<Res<gd_game_core::visuals::ShotTrigger>>,
) {
    shot.frame += 1;
    if let Some(taken) = screenshot.taken.take() {
        save_png(&taken);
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
                shot.path.replacen(".png", &format!("-{n}.png"), 1)
            } else {
                shot.path.clone()
            };
            info!("GD_SHOT_ON: capturing {path} {d} s after the trigger");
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
        // Fallback: no trigger before the deadline.
        if fired.is_none() && shot.start.elapsed().as_secs_f32() >= shot.secs {
            warn!("GD_SHOT_ON: no trigger within {} s", shot.secs);
            exit.write(AppExit::Success);
        }
        return;
    }
    if shot.requested.is_none()
        && (shot.frame >= shot.at || shot.start.elapsed().as_secs_f32() >= shot.secs)
    {
        info!(
            "GD_SHOT: capturing at frame {} ({:.1} s)",
            shot.frame,
            shot.start.elapsed().as_secs_f32()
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

fn save_png(shot: &gd_render::gfx::plugin::TakenShot) {
    if let Err(e) = write_png(&shot.path, shot.width, shot.height, &shot.rgba) {
        error!("GD_SHOT: save {}: {e}", shot.path);
    }
}

/// An 8-bit RGBA PNG of `rgba` (`w * h * 4` bytes, rows top to bottom): one IDAT holding a zlib stream of stored
/// deflate blocks (no compression; a dev screenshot is read once).
fn write_png(path: &str, w: u32, h: u32, rgba: &[u8]) -> fs::Result<()> {
    let stride = w as usize * 4;
    let raw_len = (stride + 1) * h as usize;
    let mut z = Vec::with_capacity(raw_len + raw_len / 65535 * 5 + 16);
    z.extend([0x78, 0x01]);
    let mut adler = (1u32, 0u32);
    let mut block = Vec::with_capacity(65535);
    let flush = |z: &mut Vec<u8>, block: &mut Vec<u8>, last: bool| {
        z.push(u8::from(last));
        let n = block.len() as u16;
        z.extend(n.to_le_bytes());
        z.extend((!n).to_le_bytes());
        z.append(block);
    };
    let mut put = |z: &mut Vec<u8>, block: &mut Vec<u8>, bytes: &[u8]| {
        for &b in bytes {
            adler.0 = (adler.0 + u32::from(b)) % 65521;
            adler.1 = (adler.1 + adler.0) % 65521;
        }
        let mut rest = bytes;
        while !rest.is_empty() {
            let take = (65535 - block.len()).min(rest.len());
            block.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if block.len() == 65535 {
                flush(z, block, false);
            }
        }
    };
    for row in rgba.chunks_exact(stride.max(1)).take(h as usize) {
        put(&mut z, &mut block, &[0]);
        put(&mut z, &mut block, row);
    }
    flush(&mut z, &mut block, true);
    z.extend(((adler.1 << 16) | adler.0).to_be_bytes());

    let mut crc_table = [0u32; 256];
    for (n, slot) in crc_table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    let mut out = Vec::with_capacity(z.len() + 64);
    out.extend([0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let crc = !out[start..].iter().fold(!0u32, |c, &b| {
            crc_table[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8)
        });
        out.extend(crc.to_be_bytes());
    };
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    // 8 bits, colour type 6 (RGBA), deflate, adaptive filtering, no interlace.
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    fs::write(path, &out)
}
