//! Grim Dawn's look: gamma-space surface / terrain shading, the lighting environment, glow and post chain data
//! (`render`), models and textures (`model`, `textures`), character bodies (`character`), particle effects (`fx`),
//! decals, water, lightning, trails, beams, the see-through scenery, the game camera (`camera`) and the level lights
//! (`render::lights`). Drawing is the port's own Vulkan layer (`gfx`). Gameplay is gd-game's; weather / water read the
//! presentation state (`render::weather::WeatherState`) the app's weather driver writes; the menu backdrop lights
//! itself through [`gd_game_core::backdrop::MenuBackdrop`].
#![no_std]
#![allow(clippy::type_complexity)]
extern crate alloc;

/// The Bevy surface this crate uses, from the granular subcrates.
pub mod prelude {
    pub use crate::gfx::material::MeshMaterial3d;
    pub use bevy_app::prelude::*;
    pub use bevy_ecs::prelude::*;
    pub use bevy_platform::prelude::*;
    pub use bevy_utils::prelude::*;
    pub use gd_game_core::time::{RealTime, Time};
    pub use gd_game_core::{AddMsg, EntityPut, InitDefault};
    pub use gd_platform::math::Float as _;
    pub use gd_scene::color::{Color, LinearRgba, Srgba};
    pub use gd_scene::math::prelude::*;
    pub use gd_scene::prelude::*;
    pub use gd_scene::transform::prelude::*;
    pub use gd_scene::window::Window;
    pub use log::{debug, error, info, trace, warn};
}

pub mod beams;
pub mod camera;
pub mod chaos_beam;
pub mod character;
pub mod decal;
pub mod fx;
pub mod gfx;
pub mod hover;
pub mod icy;
pub mod lightning;
pub mod model;
pub mod render;
pub mod see_through;
pub mod textures;
pub mod trails;
pub mod ui;
pub mod water;
pub mod window_handles;
