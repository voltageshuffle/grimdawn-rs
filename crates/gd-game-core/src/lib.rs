//! The gameplay's data leaf: components, resources, messages, pure resolvers
//! and system sets. No systems live here — `gd-game-actors` and `gd-game` add those; `gd-render`
//! reads this crate directly. Layering: `docs/architecture.md`.
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]
#![feature(thread_local)]

#[cfg(test)]
anvil_platform::test_entry!();

#[doc(hidden)]
pub use anvil_platform::sync::Once as __Once;

/// A fixed record name as an interned [`Sym`](gd_formats::sym::Sym), looked up once (not per call).
#[macro_export]
macro_rules! fixed_sym {
    ($name:expr) => {{
        static S: $crate::__Once<::gd_formats::sym::Sym> = $crate::__Once::new();
        *S.call_once(|| ::gd_formats::sym::Sym::new($name))
    }};
}

/// The last `/` segment of a record or resource path.
#[inline]
pub fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub mod prelude {
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_platform::log::{debug, error, info, warn};
    pub use anvil_platform::math::Float as _;
    pub use anvil_platform::prelude::*;
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::transform::prelude::*;
    pub use anvil_utils::prelude::*;
    pub use gd_formats::sym::Sym;
}

pub mod afflictions;
pub mod ascendant;
pub mod backdrop;
pub mod camera;
pub mod casting;
pub mod char_sounds;
pub mod character;
pub mod combat;
pub mod combat_sounds;
pub mod consumables;
pub mod creature;
pub mod data;
pub mod day_clock;
pub mod devotion;
pub mod entry;
pub mod factions;
pub mod floating;
#[cfg(feature = "dev")]
pub mod hooks;
pub mod illusion;
pub mod inventory;
pub mod item_infos;
pub mod levels;
pub mod monster_skills;
pub mod monsters;
pub mod notify;
pub mod options;
pub mod pause;
pub mod pets;
pub mod player;
pub mod player_orders;
pub mod progress;
pub mod reflect_link;
pub mod riftgates;
pub mod rng;
pub mod rules;
pub mod save;
pub mod secondary;
pub mod session;
pub mod shapeshift;
pub mod sheet_dps;
pub mod skill_buffs;
pub mod skill_fx;
pub mod stack;
pub mod stash;
pub mod story;
pub mod story_env;
pub mod synergy;
pub mod turning;
pub mod visuals;
pub mod weak_cache;
pub mod weapon_pool;
pub mod world;
