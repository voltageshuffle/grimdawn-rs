//! Headless gameplay of the actors: movement and navigation, combat and monster AI, skills and casting,
//! afflictions, pets and the player's combat profile, as ECS components, resources and systems. `gd-game` adds
//! the rest of the rules (world objects, loot, items, story, saves) on top and composes both into its
//! `GameLogicPlugin`.
//!
//! A module here never names a `gd-game` one: an ordering against a `gd-game` system is declared on the `gd-game`
//! side, and state both sides share lives in `gd-game-core`.
//!
//! Binary size: a system with a large body carries `#[inline(never)]`: the ECS inlines a system into both
//! `run_unsafe` and `run_without_applying_deferred`, which would duplicate the body.
// ECS system params and query tuples are one item per input.
#![allow(clippy::type_complexity, clippy::too_many_arguments)]
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]

#[cfg(test)]
anvil_platform::test_entry!();

/// The last `/` segment of a record path (log text).
pub(crate) fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub mod prelude {
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_base::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_platform::log::{debug, error, info, warn};
    pub use anvil_platform::math::Float as _;
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::transform::prelude::*;
    pub use anvil_utils::prelude::*;
    pub use gd_formats::sym::Sym;
    pub use gd_formats::sym::{SymMap, SymSet};
    pub use gd_game_core::combat::Profiles;
}

pub mod afflictions;
pub mod anger_rolls;
pub mod auras;
pub mod autocast;
pub mod casting;
pub mod challenge_areas;
pub mod char_sounds;
pub mod collision;
pub mod colossus;
pub mod combat;
pub mod combat_sounds;
pub mod combo;
pub mod controller_target;
pub mod creature;
pub mod dodge;
pub mod error_vox;
pub mod evade;
pub mod flee;
pub mod floating;
pub mod geysers;
pub mod graeae;
pub mod hotbar;
pub mod lead;
pub mod line_fan;
pub mod melee;
pub mod monster_skills;
pub mod movement;
pub mod nav;
pub mod obstacles;
pub mod orbit;
pub mod patrol;
pub mod patterns;
pub mod pets;
pub mod physics_decoration;
pub mod player;
pub mod ragdoll;
pub mod secondary;
pub mod shapeshift;
pub mod skill_buffs;
pub mod skill_fx;
pub mod spirit;
pub mod teleport;
pub mod turning;
pub mod turrets;
pub mod waves;
pub mod weapon_pool;
pub mod weapon_sets;
