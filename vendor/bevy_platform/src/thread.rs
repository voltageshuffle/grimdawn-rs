//! Provides `sleep` for all platforms.
//!
//! GD-PATCH: `sleep` is `gd_platform::time::sleep` on every target (upstream spins without `std`).

pub use gd_platform::time::sleep;
