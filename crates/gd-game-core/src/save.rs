//! Save data shared with the world: the open map's layout ([`MapLayout`]).
use crate::prelude::*;

/// The open world map, owned here: readers borrow it, background jobs read what they need through
/// `gd_formats::map::read_level` / `read_minimap` on a reader of their own.
#[derive(Resource)]
pub struct MapLayout(pub gd_formats::map::MapFile);

impl MapLayout {
    /// The first spawn point's world position.
    pub fn spawn_point(&self) -> Option<Vec3> {
        let sp = self.0.spawn_points.first()?;
        let r = self.0.regions.get(sp.region as usize)?;
        Some(crate::levels::region_origin(r) + Vec3::from(sp.position))
    }
}

/// `GameEngine::GetGameDifficultyAsPath`.
pub const DIFFICULTY_DIRS: [&str; 3] = ["Normal", "Elite", "Ultimate"];
