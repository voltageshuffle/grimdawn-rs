//! The OS pointer image over the window shell's [`WantedCursor`]: the hardware cursor is the kind's stock texture
//! (hotspot (0,0)), decoded to RGBA8 once per texture and filed in [`CursorImages`]; the runner turns each image
//! into a window cursor the first time it is shown.
use crate::prelude::*;
use anvil_app::shell::{CursorImage, CursorImages, WantedCursor};
use gd_game_core::data::GameData;
use gd_game_core::session::NewSession;
use gd_ui::cursor::{CursorKind, GameCursor};

/// Cache slot of a texture: the kind index (1..=11) and the size; the pet reticles share the plain reticles' textures.
fn slot(c: GameCursor) -> usize {
    let kind = match c.kind {
        CursorKind::PetReticle => CursorKind::Reticle,
        CursorKind::PetReticleAttack => CursorKind::ReticleAttack,
        k => k,
    };
    kind as usize * 2 + usize::from(c.large)
}

/// Follows [`GameCursor`]: one image per cursor texture, so the runner keeps one OS cursor per image.
pub fn follow_game_cursor(
    cursor: Res<GameCursor>,
    data: Res<GameData>,
    mut images: ResMut<CursorImages>,
    mut wanted: ResMut<WantedCursor>,
    mut shown: Local<Option<GameCursor>>,
    mut cache: Local<[Option<Option<u32>>; 24]>,
    mut fresh: NewSession,
) {
    // A new session may mount a mod with other cursor textures.
    if fresh.begun() {
        cache.fill(None);
        images.clear();
        wanted.0 = None;
        *shown = None;
    }
    if *shown == Some(*cursor) {
        return;
    }
    *shown = Some(*cursor);
    let index = cache[slot(*cursor)].get_or_insert_with(|| {
        decode(&data, &cursor.kind.texture(cursor.large)).map(|image| images.push(image))
    });
    if index.is_some() {
        wanted.0 = *index;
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
