//! Pure game rules: equation strings ([`expr`]), the session game mode ([`mode`]), faction standing maths
//! ([`faction`]) and the engine's random stream ([`Rng`]). Shared by gd-sim and gd-story. No Bevy, no I/O beyond
//! reading a [`gd_formats`] record.
#![no_std]

extern crate alloc;

pub mod expr;
pub mod faction;
pub mod mode;
pub mod rng;

pub use rng::Rng;
