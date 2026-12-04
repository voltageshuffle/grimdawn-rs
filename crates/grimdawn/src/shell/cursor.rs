//! The OS pointer image. The hardware cursor is the kind's stock texture (hotspot (0,0)), decoded to RGBA8
//! once per texture and handed to the window as [`WantedCursor`]; the runner turns each image into a window
//! cursor the first time it is shown.
use crate::prelude::*;
use alloc::sync::Arc;
use gd_formats::collections::HashMap;
use gd_game_core::data::GameData;
use gd_game_core::session::NewSession;
use gd_ui::cursor::GameCursor;

/// A decoded cursor texture: straight (not premultiplied) RGBA8.
pub struct CursorImage {
    pub rgba: Vec<u8>,
    pub width: u16,
    pub height: u16,
}

/// The image the OS pointer should show; `None` keeps the system arrow.
#[derive(Resource, Default)]
pub struct WantedCursor(pub Option<Arc<CursorImage>>);

/// Follows [`GameCursor`]: one image per cursor texture, so the runner keeps one OS cursor per image.
pub fn follow_game_cursor(
    cursor: Res<GameCursor>,
    data: Res<GameData>,
    mut wanted: ResMut<WantedCursor>,
    mut shown: Local<Option<GameCursor>>,
    mut cache: Local<HashMap<String, Option<Arc<CursorImage>>>>,
    mut fresh: NewSession,
) {
    // A new session may mount a mod with other cursor textures.
    if fresh.begun() {
        cache.clear();
        *shown = None;
    }
    if *shown == Some(*cursor) {
        return;
    }
    *shown = Some(*cursor);
    let path = cursor.kind.texture(cursor.large);
    let image = cache
        .entry(path.clone())
        .or_insert_with(|| decode(&data, &path).map(Arc::new))
        .clone();
    if image.is_some() {
        wanted.0 = image;
    }
}

/// The cursor texture as the window layer takes it: RGBA8 (the stock textures are BGRA / DXT).
fn decode(data: &GameData, path: &str) -> Option<CursorImage> {
    let bytes = data.vfs.read(&gd_formats::vfs::normalize(path)).ok()?;
    let tex = gd_formats::tex::Tex::parse_owned(bytes).ok()?;
    let frame = tex.frames.first()?;
    Some(CursorImage {
        rgba: frame.decode_rgba8(0).ok()?,
        width: u16::try_from(frame.width).ok()?,
        height: u16::try_from(frame.height).ok()?,
    })
}
