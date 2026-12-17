use crate::prelude::*;

/// The game moves the player to `0`.
#[derive(Clone, Copy, PartialEq)]
pub struct GateTravel(pub Vec3);
anvil_ecs::messages!(GateTravel);

/// The player's region (`Entity::GetRegion`); `None` without a story.
pub fn player_region(rt: Option<&crate::story::StoryRuntime>) -> Option<usize> {
    rt?.story.player.region
}
