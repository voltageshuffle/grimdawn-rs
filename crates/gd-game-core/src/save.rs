//! Save data shared with the world: the open map's layout ([`MapLayout`]).
use crate::prelude::*;

#[derive(Resource, Clone)]
#[component(clone_behavior = Ignore)]
pub struct MapLayout(pub alloc::sync::Arc<gd_formats::map::MapFile>);

/// `GameEngine::GetGameDifficultyAsPath`.
pub const DIFFICULTY_DIRS: [&str; 3] = ["Normal", "Elite", "Ultimate"];
