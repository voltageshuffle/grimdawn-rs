//! The altar window's state ([`AltarMenu`]): the binary's `ascendant.rs` opens it, `gd_ui::altar` draws it.
use crate::prelude::*;

#[derive(Default)]
pub struct AltarMenu {
    pub open: bool,
    /// The altar it was opened at (`AltarWindow.altarId`); `None` (opened by the Altar Window key): a view of the
    /// boxes as activated.
    pub altar: Option<Entity>,
    pub offering: gd_game_core::ascendant::Offering,
    /// The reagent list's tab (`AltarWindow.reagentTab`): 0 = `reagentTabButton1` (the inclusive formulas),
    /// 1 = `reagentTabButton2` (the exclusive ones).
    pub tab: u8,
    pub scroll: [f32; 3],
}
anvil_ecs::resources!(AltarMenu);

impl AltarMenu {
    /// Opens the window at `altar` (`None`: the view) with the boxes `offering`; the tab stays as last shown
    /// (`AltarWindow.reagentTab` is set only by the tab buttons, `AltarWindow::SetReagentTab`).
    pub fn show(&mut self, altar: Option<Entity>, offering: gd_game_core::ascendant::Offering) {
        *self = Self {
            open: true,
            altar,
            offering,
            tab: self.tab,
            scroll: [0.0; 3],
        };
    }
}
