//! Quests (`.qst`), conversations (`.cnv`), area triggers, the game's Lua 5.1 scripts ([`story`], run by [`vm`])
//! and the Shattered Realm dungeon generator ([`endless`]). ECS-free.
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

pub mod endless;
pub mod story;
pub mod vm;

/// Prelude for the `no_std` crate.
mod prelude {
    pub use anvil_platform::borrow::ToOwned;
    pub use anvil_platform::boxed::Box;
    pub use anvil_platform::fmt::{Fixed, Fmt, Hex, Sink, Zeros};
    pub use anvil_platform::math::Float as _;
    pub use anvil_platform::string::{String, ToString};
    pub use anvil_platform::vec::Vec;
    pub use anvil_platform::{fmt, format, vec};
}
