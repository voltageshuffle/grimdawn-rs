//! Quests (`.qst`), conversations (`.cnv`), area triggers, the game's Lua 5.1 scripts ([`story`], run by [`vm`])
//! and the Shattered Realm dungeon generator ([`endless`]). ECS-free.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod endless;
pub mod story;
pub mod vm;

/// Prelude for the `no_std` crate.
mod prelude {
    pub use alloc::borrow::ToOwned;
    pub use alloc::boxed::Box;
    pub use alloc::string::{String, ToString};
    pub use alloc::vec::Vec;
    pub use alloc::{format, vec};
    pub use anvil_platform::math::Float as _;
}
