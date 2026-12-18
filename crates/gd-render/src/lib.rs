//! Grim Dawn's look: gamma-space surface / terrain shading, the lighting environment, glow and post chain data
//! (`render`), models and textures (`model`, `textures`), character bodies (`character`), particle effects (`fx`),
//! decals, water, lightning, trails, beams, the see-through scenery, the game camera (`camera`) and the level lights
//! (`render::lights`). Drawing is the port's own Vulkan layer (`gfx`). Gameplay is gd-game's; weather / water read the
//! presentation state (`render::weather::WeatherState`) the app's weather driver writes; the menu backdrop lights
//! itself through [`gd_game_core::backdrop::MenuBackdrop`].
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]
// Engine system params and query tuples are wide by construction.
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

#[cfg(test)]
anvil_platform::test_entry!();

#[cfg(all(feature = "aa-none", feature = "aa-fxaa-fast"))]
compile_error!("features `aa-none` and `aa-fxaa-fast` are alternatives for the same anti-aliasing");

#[cfg(all(feature = "shadow-pcf1", feature = "shadow-pcf3x3"))]
compile_error!("features `shadow-pcf1` and `shadow-pcf3x3` are alternatives for the same filter");
#[cfg(all(feature = "shadow-pcf1", feature = "shadow-pcf-vogel"))]
compile_error!(
    "features `shadow-pcf1` and `shadow-pcf-vogel` are alternatives for the same filter"
);
#[cfg(all(feature = "shadow-pcf3x3", feature = "shadow-pcf-vogel"))]
compile_error!(
    "features `shadow-pcf3x3` and `shadow-pcf-vogel` are alternatives for the same filter"
);
#[cfg(all(feature = "shadow-csm", feature = "shadow-ortho"))]
compile_error!(
    "features `shadow-csm` and `shadow-ortho` are alternatives for the same sun map fit"
);

/// The ECS and app surface this crate uses, from the engine facade crates.
pub mod prelude {
    pub use anvil_app::time::Time;
    pub use anvil_app::{EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_gfx::material::MeshMaterial3d;
    pub use anvil_platform::log::{debug, info, warn};
    pub use anvil_platform::math::Float as _;
    pub use anvil_platform::prelude::*;
    pub use anvil_scene::color::Color;
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::prelude::*;
    pub use anvil_scene::transform::prelude::*;
    pub use anvil_scene::window::Window;
    pub use anvil_utils::prelude::*;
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
mod mesh_cache;
pub mod model;
pub mod render;
pub mod see_through;
pub mod textures;
pub mod trails;
pub mod water;
