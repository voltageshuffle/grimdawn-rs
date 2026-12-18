//! Additive-blend UI quads. The real game draws the devotion map's art
//! (constellations, stars, nebulae, glows) with the `additive` blend style
//! (`GraphicsCanvas::RenderStyledRect`, name "additive" in `DevotionStar::Render`,
//! `DevotionConstellation::Render`, `DevotionWindow::Render`'s render `DevotionWindow::RenderMap`) and the bag grids'
//! new-item glow (`BagWidget::Render`, `gd_ui::newitems`). The port's UI pass has an additive pipeline
//! (source-alpha + one); this attaches a [`UiMaterialQuad`] with that kind.
//! PORT: source-alpha / one is the blend assumed for the engine's "additive" style (the
//! particle additive state in `gd_render::fx::render` is the same).
use crate::prelude::*;
use anvil_gfx::ui::pass::{QuadKind, UiMaterialQuad};

pub struct AdditivePlugin;

impl Plugin for AdditivePlugin {
    fn build(&self, _app: &mut App) {}
}

/// A node showing `image` with additive blending over `dst` (screen px).
pub fn quad(
    ui: &mut super::Ui,
    image: Handle<Image>,
    dst: gd_formats::ui::Rect,
    color: Color,
) -> Entity {
    let e = ui
        .commands
        .spawn((
            ui.node(dst),
            UiMaterialQuad {
                image,
                color,
                uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                kind: QuadKind::Additive,
                mask: None,
                mask_rect: Rect::default(),
            },
            UiSeq(ui.seq.tick()),
        ))
        .id();
    ui.commands.entity(ui.root).add_child(e);
    e
}

/// Adds additive blending to an existing node `e`.
pub fn queue_additive(commands: &mut Commands, e: Entity, image: Handle<Image>, color: Color) {
    commands.entity(e).put(UiMaterialQuad {
        image,
        color,
        uv: Rect::new(0.0, 0.0, 1.0, 1.0),
        kind: QuadKind::Additive,
        mask: None,
        mask_rect: Rect::default(),
    });
}
