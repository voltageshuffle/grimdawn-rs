//! Game rules, independent of rendering: stats, combat, skills, items, nav.
//! The pure rules leaf (equations, game mode, factions, the engine RNG) is
//! [`gd_rules`]; the story / Lua layer and Shattered Realm generator live in
//! `gd_story`.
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

/// The alloc names the std prelude would give, plus the float maths `core` lacks.
pub(crate) mod prelude {
    pub use anvil_platform::math::Float as _;
    pub use anvil_platform::{
        borrow::ToOwned,
        boxed::Box,
        fmt,
        fmt::{Fixed, Fmt, HexW, Sink, Zeros},
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };
}

pub mod actor;
pub mod aim;
pub mod anim;
pub mod ascendant;
pub mod attributes;
pub mod beam;
pub mod bounds;
pub mod catalog;
pub mod combat;
pub mod combo;
pub mod crowd;
pub mod crt;
pub mod devotion;
pub mod dps;
pub mod drop_body;
pub mod edit;
pub mod equip;
pub mod grid;
pub mod items;
pub mod jukebox;
pub mod loot_toss;
pub mod minimap_raster;
pub mod nav;
pub(crate) mod paged;
pub mod patrol;
pub mod pattern;
pub mod potions;
pub mod progress;
pub mod proxy;
pub mod racial;
pub mod reclamation;
pub mod setpiece;
pub mod sheet;
pub mod skill_tooltip;
pub mod skills;
pub mod slots;
pub mod sound3d;
pub mod stat_map;
pub mod stats;
pub mod surface;
#[cfg(feature = "testdata")]
pub mod testdata;
pub mod turn;
pub mod weapon_pool;
pub mod weather;
