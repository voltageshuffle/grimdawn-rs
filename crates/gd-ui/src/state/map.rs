//! The local / world map window's state ([`MapWindow`]) and its legend table ([`LEGEND`]): the binary's
//! `localmap` module builds it, the window manager and `gd_ui::rollover` read it.
use crate::prelude::*;
use gd_formats::ui::Rect as URect;
use gd_game::riftgates::RiftgateMap;
use gd_ui_kit::contains;

/// Legend buttons in the record's order (`iconbutton_party` is left out:
/// single player).
pub const LEGEND: [&str; 12] = [
    "hero",
    "mission",
    "riftgate",
    "npc",
    "shrine",
    "transmutenpc",
    "aoi",
    "caravan",
    "inventor",
    "vendor",
    "witch",
    "smith",
];

/// `records/ui/mapaerial/iconbutton_<LEGEND[i]>rollover.dbr`.
const LEGEND_ROLLOVERS: [&str; 12] = [
    "records/ui/mapaerial/iconbutton_herorollover.dbr",
    "records/ui/mapaerial/iconbutton_missionrollover.dbr",
    "records/ui/mapaerial/iconbutton_riftgaterollover.dbr",
    "records/ui/mapaerial/iconbutton_npcrollover.dbr",
    "records/ui/mapaerial/iconbutton_shrinerollover.dbr",
    "records/ui/mapaerial/iconbutton_transmutenpcrollover.dbr",
    "records/ui/mapaerial/iconbutton_aoirollover.dbr",
    "records/ui/mapaerial/iconbutton_caravanrollover.dbr",
    "records/ui/mapaerial/iconbutton_inventorrollover.dbr",
    "records/ui/mapaerial/iconbutton_vendorrollover.dbr",
    "records/ui/mapaerial/iconbutton_witchrollover.dbr",
    "records/ui/mapaerial/iconbutton_smithrollover.dbr",
];

pub struct MapWindow {
    pub open: bool,
    pub local: bool,
    pub zoom: f32,
    pub zoom_to: f32,
    pub pan: Vec2,
    pub layout: LocalLayout,
    /// Per nugget type: ms left of the legend click's blink.
    pub blink: [f32; 21],
    pub legend_hover: Option<usize>,
    pub button_hover: Option<usize>,
    pub drag: Option<(Vec2, Vec2)>,
}
anvil_ecs::resources!(MapWindow);

#[derive(Default, Clone, PartialEq)]
pub struct LocalLayout {
    pub window: Option<URect>,
    pub pane: URect,
    pub close: Option<URect>,
    pub center: Option<URect>,
    pub switch: Option<URect>,
    pub zoom: [Option<URect>; 2],
    pub legend: Vec<(usize, URect)>,
    pub mpp: f32,
}

impl Default for MapWindow {
    fn default() -> Self {
        Self {
            open: false,
            local: true,
            zoom: 65.0,
            zoom_to: 65.0,
            pan: Vec2::ZERO,
            layout: LocalLayout::default(),
            blink: [0.0; 21],
            legend_hover: None,
            button_hover: None,
            drag: None,
        }
    }
}

impl MapWindow {
    pub fn world_shown(&self, rift: &RiftgateMap) -> bool {
        (rift.open || self.open) && !self.local
    }
    pub fn local_shown(&self, rift: &RiftgateMap) -> bool {
        (rift.open || self.open) && self.local
    }
    pub fn covers(&self, rift: &RiftgateMap, p: Vec2) -> bool {
        self.local_shown(rift) && self.layout.window.is_some_and(|r| contains(&r, p))
    }
    /// The legend icon under the cursor: its rect and [`LEGEND`] index.
    pub fn legend_hover(&self, rift: &RiftgateMap) -> Option<(URect, usize)> {
        let i = self.legend_hover.filter(|_| self.local_shown(rift))?;
        let r = self.layout.legend.iter().find(|(k, _)| *k == i)?.1;
        Some((r, i))
    }

    /// The rollover record of the [`LEGEND`] entry `i`.
    pub fn legend_record(i: usize) -> &'static str {
        LEGEND_ROLLOVERS[i]
    }

    pub fn switch(&mut self, rift: &RiftgateMap) {
        self.local = !self.local;
        if !rift.open {
            self.open = true;
        }
    }
}
