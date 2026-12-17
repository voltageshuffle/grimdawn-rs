//! The port's settings-file helpers the UI kit shares.
use crate::prelude::*;
use gd_game_core::options::GameOptions;

pub fn path() -> String {
    anvil_platform::path::join(&gd_game_core::session::data_dir(), "Settings/options.txt")
}

/// Writes `options` to the player's `options.txt`; options loaded from an override file are never stored.
pub fn store(options: &GameOptions) {
    if options.transient {
        return;
    }
    gd_game_core::session::write_user_file("options", &path(), options.write());
}

/// `uiScale` (float 11): the slider in [0, 1]; the menus use 0.5.
/// PORT: takes effect on Apply, not as the slider moves.
#[derive(Clone, Copy, PartialEq)]
pub struct UiScaleOption(pub f32);
anvil_ecs::resources!(UiScaleOption);

impl Default for UiScaleOption {
    fn default() -> Self {
        Self(0.5)
    }
}

impl UiScaleOption {
    pub fn factor(self, width: u32, height: u32) -> f32 {
        gd_formats::ui::ui_scale_factor(width, height, self.0)
    }
}
