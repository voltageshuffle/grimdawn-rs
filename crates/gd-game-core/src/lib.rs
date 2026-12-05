//! The gameplay's data leaf: components, resources, messages, pure resolvers
//! and system sets. No systems live here — `gd-game` adds those; `gd-render`
//! reads this crate directly. Layering: `docs/architecture.md`.
//!
//! Binary size: a component or resource that derives `Clone` also carries `#[component(clone_behavior = Ignore)]`
//! (nothing clones entities, and the ECS's default behaviour instantiates a clone handler per type). A system with a
//! large body carries `#[inline(never)]`: the ECS inlines a system into both `run_unsafe` and
//! `run_without_applying_deferred`, which would duplicate the body.
// the engine system parameters are long by nature.
#![allow(clippy::type_complexity)]
#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;

#[doc(hidden)]
pub use spin as __spin;

/// A fixed record name as an interned [`Sym`](gd_formats::sym::Sym), looked up once (not per call).
#[macro_export]
macro_rules! fixed_sym {
    ($name:expr) => {{
        static S: $crate::__spin::Once<::gd_formats::sym::Sym> = $crate::__spin::Once::new();
        *S.call_once(|| ::gd_formats::sym::Sym::new($name))
    }};
}

pub mod prelude {
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{AddMsg, EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_base::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_platform::math::Float as _;
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::transform::prelude::*;
    pub use anvil_utils::prelude::*;
    pub use log::{debug, error, info, warn};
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
pub mod entry;
pub mod factions;
pub mod floating;
#[cfg(feature = "dev")]
pub mod hooks;
pub mod illusion;
pub mod inventory;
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
