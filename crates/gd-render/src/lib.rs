//! Grim Dawn's look: gamma-space surface / terrain shading, the lighting environment, glow and post chain data
//! (`render`), models and textures (`model`, `textures`), character bodies (`character`), particle effects (`fx`),
//! decals, water, lightning, trails, beams, the see-through scenery, the game camera (`camera`) and the level lights
//! (`render::lights`). Drawing is the port's own Vulkan layer (`gfx`). Gameplay is gd-game's; weather / water read the
//! presentation state (`render::weather::WeatherState`) the app's weather driver writes; the menu backdrop lights
//! itself through [`gd_game_core::backdrop::MenuBackdrop`].
#![no_std]
#![allow(clippy::type_complexity)]
extern crate alloc;

/// The ECS and app surface this crate uses, from the engine facade crates.
pub mod prelude {
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{AddMsg, EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_base::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_gfx::material::MeshMaterial3d;
    pub use anvil_platform::math::Float as _;
    pub use anvil_scene::color::{Color, LinearRgba, Srgba};
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::prelude::*;
    pub use anvil_scene::transform::prelude::*;
    pub use anvil_scene::window::Window;
    pub use anvil_utils::prelude::*;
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
pub mod water;
