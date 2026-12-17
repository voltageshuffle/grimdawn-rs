//! Pure game rules: equation strings ([`expr`]), the session game mode ([`mode`]), faction standing maths
//! ([`faction`]) and the engine's random stream ([`Rng`]). Shared by gd-sim and gd-story. No ECS, no I/O beyond
//! reading a [`gd_formats`] record.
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

pub mod expr;
pub mod faction;
pub mod mode;
pub mod rng;

pub use rng::Rng;
