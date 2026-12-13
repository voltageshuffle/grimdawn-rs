//! The port's own render layer: device, surface, frame graph, GPU caches and one drawer per kind of geometry. Vulkan is
//! the only backend; Linux and Windows are the only targets. [`anvil_gfx::gpu`] is the thin Vulkan layer over `anvil-vk`; shaders
//! are Slang, compiled to SPIR-V by `build.rs` (`shader` only looks the variants up), so no shader compiler runs at
//! startup.
//!
//! # Design
//! - **One world.** There is no render sub-app or extract schedule. The frame is a main-world
//!   system (`plugin::drive_main_window`, in `Last`) that reads the gameplay components directly
//!   and collects draws (`driver::collect_draws`, in parallel for the world meshes).
//! - **Explicit frame graph, one encoder.** An ordered list of passes over the window view plus offscreen views sorted
//!   by camera `order`, recorded into the frame's single `gpu::CommandEncoder`; `Surface::end_frame` submits and
//!   presents. Two frame slots give the CPU one frame of lead; no submit thread. Buffer and texture writes are queued
//!   on the device (`gpu::Device::write_buffer`) and run ahead of the frame's commands.
//! - **Bindless, device addresses, push constants** (see [`anvil_gfx::gpu`]). Per-frame data (views, globals, per-draw records,
//!   bone palettes, particles, UI vertices) goes in the frame's bump arena (`frame.arena`); material records are
//!   persistent buffers. Each Rust mirror of a shader struct is checked against slangc's reflection at build time.
//! - **No generic material machinery.** Each drawer (`world`, `terrain`, `water`, `lava`,
//!   `ripple`, `decal`, `fx`, `weather_ribbon`, `envmap`, `distort`, ...) owns its pipelines, its
//!   per-frame draw list and its sort, and reuses its persistent buffers from frame to frame.
//!   The engine's deferred G-buffer is emulated inside `gd_world.slang`'s fragment; all
//!   geometry is drawn forward.
//! - **Culling is conservative.** World draws are frustum-culled before preparation (the
//!   reflected view too); sun and point shadow casters are culled per shadow map with bounds that
//!   include animated skins (`skin_bounds`). A false negative is a visible bug, so bounds are
//!   padded.
//! - **Gamma-space end to end** (the engine's convention): every texture uploads UNORM and is
//!   sampled raw; blending happens on gamma values; the swapchain is UNORM too. The scene renders
//!   into a float16 HDR target (lit values exceed 1) that the finish pass writes as gamma bytes,
//!   applying the tone curve only when `hdrLighting` is enabled.
//!   There is no sRGB decode or encode anywhere.
//! - **Reverse Z.** Depth bias and winding follow it (a positive bias moves toward the camera).
//!
//! # Frame order (`driver::GfxRenderer::render`)
//! ```text
//! water noise → shadow maps (sun cascade, point paraboloids) → reflection target →
//! offscreen views (dolls, portraits, portrait glow composites) → scene glow view →
//! world opaque + terrain + world rest (one pass) → receiver depth → SSAO →
//! scene glow blur → overlays (one pass, depth read-only and sampled in place: decals, water, lava, ripples,
//! envmaps, weather ribbons, fx, then fog + scene glow composite) → distortion → tonemap → post chain (bloom, DoF, FXAA) → UI → swapchain
//! ```
//!
//! # Contracts
//! - `Image` is CPU-authoritative and re-uploadable per frame (video, minimap, loading pie,
//!   portrait gradient); GPU-only targets (no CPU data) are created once.
//! - `Frustum` (gd-audio, ragdoll), `DollRig` (the doll light rig), `RenderLayers`
//!   (0 main / 6 glow / 7 composite / 21-23 doll / 24-26 portrait), `Visibility` (Hidden = not
//!   drawn), `NoFrustumCulling` / `NotShadowCaster`.
//! - `GdDefaults` fallback textures, `GlowComposite::scene`, the `MeshTag` f32 channel (grass
//!   wind strength, decal alpha tag), skinned bindposes.
//! - Session lifecycle: every new resource gets its reset/KEEP entry in `grimdawn/src/exit`.

pub mod decal;
pub mod distort;
pub mod driver;
pub mod envmap;
pub mod fx;
pub mod glow;
pub mod lava;
#[cfg(feature = "lights-tiled")]
mod light_tiles;
pub mod offscreen;
pub mod palette;
pub mod plugin;
pub mod post;
pub mod receiver_depth;
pub mod reflection;
pub mod ripple;
pub mod shader;
pub mod shadow;
pub mod shadow_cast;
mod skin_bounds;
mod state;
pub mod terrain;
pub mod tonemap;
pub mod water;
pub mod water_noise;
pub mod weather_ribbon;
pub mod world;

pub use plugin::GfxPlugin;
#[cfg(feature = "dev")]
pub use plugin::GfxScreenshot;
