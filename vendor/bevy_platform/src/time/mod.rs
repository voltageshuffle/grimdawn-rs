//! Provides `Instant` for all platforms.
//!
//! GD-PATCH: `Instant` is the `gd_platform` monotonic clock on every non-web target (upstream uses
//! `std::time::Instant` with `std`).

pub use time::Instant;

crate::cfg::switch! {
    crate::cfg::web => {
        use web_time as time;
    }
    _ => {
        mod fallback;

        use fallback as time;
    }
}
