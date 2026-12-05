//! Masked UI quads: a texture multiplied by another texture's alpha laid
//! over a screen rect. The bar graphs' cap (`GameBarGraph`'s cap draw,
//! Grim Dawn.exe `StatusBar::Render`) uses it: shader technique "blend2" with
//! `baseTexture` = the cap bitmap over the cap quad and `maskTexture` = the
//! bar's empty bitmap, its UVs (0..1) spanning the bar's widget rect, so the
//! cap only shows inside the empty bitmap's shape (the round orbs).
//! PORT: "blend2" taken as base × mask alpha; the port's UI pass samples the mask
//! over the quad's own uv (the cap quad and the bar rect coincide).
use crate::prelude::*;
use anvil_gfx::ui::pass::{QuadKind, UiMaterialQuad};

pub struct MaskedPlugin;

impl Plugin for MaskedPlugin {
    fn build(&self, _app: &mut App) {}
}

/// A node showing `image` over `dst` (screen px), masked by `mask`'s alpha
/// stretched over `mask_rect` (screen px).
pub fn quad(
    ui: &mut super::Ui,
    image: Handle<Image>,
    mask: Handle<Image>,
    dst: gd_formats::ui::Rect,
    mask_rect: gd_formats::ui::Rect,
) -> Entity {
    let e = ui
        .commands
        .spawn((
            ui.node(dst),
            UiMaterialQuad {
                image,
                color: Color::WHITE,
                uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                kind: QuadKind::Masked,
                mask: Some(mask),
                mask_rect: Rect::new(
                    mask_rect.x,
                    mask_rect.y,
                    mask_rect.x + mask_rect.w,
                    mask_rect.y + mask_rect.h,
                ),
            },
            UiSeq(ui.seq.tick()),
        ))
        .id();
    ui.commands.entity(ui.root).add_child(e);
    e
}
