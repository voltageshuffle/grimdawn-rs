//! The main-menu backdrop's state: the menu record's view, the menu map's sector data, its levels
//! and its fixed clock. Present only while the menu scene exists; gd-render draws it, gd-audio reads
//! its music and sector data.
use crate::levels::Levels;
use crate::prelude::*;
use alloc::sync::Arc;
use gd_formats::map::MapFile;

#[derive(Clone, Debug)]
pub struct MenuView {
    pub index: usize,
    pub map: String,
    pub eye: Vec3,
    pub target: Vec3,
    /// Vertical, radians.
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    /// The character's place: `mmPlayerPosition`, rotation, `mmPlayerScale`.
    pub player: Transform,
    pub music: Option<String>,
    /// `mmVignetteBitmap` and `mmLogo`.
    pub vignette: Option<String>,
    pub logo: Option<String>,
}

#[derive(Resource)]
pub struct MenuBackdrop {
    pub view: MenuView,
    pub map: Option<Arc<MapFile>>,
    pub levels: Levels,
    /// `mmTime` (`GD_TIME` overrides): the scene's fixed clock.
    pub time: f32,
}

impl MenuBackdrop {
    pub fn sector_entry(
        &self,
        pos: Vec3,
        layer: usize,
    ) -> Option<&gd_formats::map::sector::SectorEntry> {
        self.levels.sector_entry(self.map.as_ref()?, pos, layer)
    }

    /// The menu camera's distance to its character (`mmCameraPosition` to `mmPlayerPosition`): the depth-of-field
    /// focus (PORT: the engine's menu depth of field is unchecked).
    pub fn cam_distance(&self) -> f32 {
        self.view.eye.distance(self.view.player.translation)
    }
}
