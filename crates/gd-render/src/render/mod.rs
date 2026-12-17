//! Grim Dawn's look as data: the game's surface / terrain shading in gamma space, its lighting environment and the
//! deferred renderer's glow; the gfx layer draws it.
//! - Textures are sampled as UNORM (no sRGB decode) and every shader computes the D3D11 deferred renderer's result
//!   directly in gamma space (ambient + sun + point lights + glow, clamped to `[0,1]` like the game's UNORM targets).
//! - The scene renders into an HDR (float) target; blending happens on the raw gamma values as on the game's back
//!   buffer. The final passes ([`post::GammaOut`] data → `gfx::post`) run the engine's post chain, the UI blends over
//!   the gamma values, then the frame is converted gamma → linear for the sRGB swapchain.
pub mod distort;
pub mod env;
pub mod envmap;
pub mod gbuffer_blend;
pub mod grass;
pub mod light_rig;
pub mod lights;
pub mod material;
pub mod point_shadow;
pub mod post;
pub mod shadow;
pub mod terrain;
pub mod weather;

use crate::prelude::*;
use anvil_gfx::buffer::ShaderBuffer;
use anvil_scene::image::{TextureFormat, TextureViewDimension};

pub use material::GdMaterial;

pub struct GdRenderPlugin;

impl Plugin for GdRenderPlugin {
    fn build(&self, app: &mut App) {
        // `Tracking::All` types: the drawers' cached records refresh on `Modified` (`gfx::state::Stamps`), so a
        // mutator runs before `AssetFlushSystems`.
        app.init_assets_tracked::<GdMaterial>(anvil_scene::assets::Tracking::All)
            .init_assets_tracked::<terrain::GdTerrainMaterial>(anvil_scene::assets::Tracking::All)
            .init_assets_tracked::<envmap::EnvmapMaterial>(anvil_scene::assets::Tracking::All)
            .init_assets::<post::GlowComposite>()
            .init_assets_tracked::<distort::DistortMaterial>(anvil_scene::assets::Tracking::Removed)
            .init_assets_tracked::<crate::decal::DecalMaterial>(anvil_scene::assets::Tracking::All)
            .init_assets::<crate::water::WaterMaterial>()
            .init_assets::<crate::water::RippleMaterial>()
            .init_assets::<crate::fx::render::ParticleMaterial>()
            .init_assets::<crate::gfx::weather_ribbon::RibbonMaterial>()
            .init_assets::<ShaderBuffer>()
            .add_plugins((
                post::PostPlugin,
                post::GlowPlugin,
                env::EnvPlugin,
                light_rig::LightRigPlugin,
                shadow::SunShadowPlugin,
                anvil_gfx::ui::UiPlugin,
            ))
            .init_default::<material::MaterialCache>()
            .init_default::<grass::GrassQuality>()
            .add_systems(PreStartup, setup_defaults)
            .add_systems(First, material::evict_variants)
            .add_observer(grass::release_field)
            .add_systems(
                PostUpdate,
                (
                    grass::grass_wind,
                    grass::character_disturbances
                        .run_if(resource_exists::<gd_game_core::data::GameData>)
                        .before(grass::grass_offsets),
                    grass::line_disturbances.before(grass::grass_offsets),
                    grass::grass_offsets,
                    terrain::sync_terrain_quality
                        .before(anvil_scene::assets::AssetFlushSystems)
                        .run_if(resource_exists_and_changed::<gd_game_core::options::GameOptions>),
                ),
            );
    }
}

/// Shared GPU resources: fallback textures and the environment buffer every
/// Grim Dawn material reads (sun, ambient, point lights).
#[derive(Clone)]
pub struct GdDefaults {
    pub white: Handle<Image>,
    pub black: Handle<Image>,
    /// Flat tangent-space normal with zero specular mask (alpha 0).
    pub flat_normal: Handle<Image>,
    /// Black cube map (a missing `envmapTexture`).
    pub black_cube: Handle<Image>,
    /// 1×1 depth 0 (reverse Z: infinitely far): the terrain's `depthTexture` below quality 3.
    pub depth: Handle<Image>,
    pub env: Handle<ShaderBuffer>,
    pub grass: Handle<ShaderBuffer>,
}
anvil_ecs::resources!(GdDefaults);

fn solid(images: &mut Assets<Image>, c: [u8; 4]) -> Handle<Image> {
    images.add(Image::fill(1, 1, 1, TextureFormat::Rgba8Unorm, &c))
}

fn setup_defaults(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
) {
    let env = buffers.add(ShaderBuffer::new(
        env::EnvGpu::default().to_vec4s().to_vec(),
    ));
    let grass = grass::GrassOffsets::new(&mut buffers);
    let d = GdDefaults {
        white: solid(&mut images, [255, 255, 255, 255]),
        black: solid(&mut images, [0, 0, 0, 255]),
        flat_normal: solid(&mut images, [128, 128, 255, 0]),
        black_cube: {
            let mut cube = Image::fill(1, 1, 6, TextureFormat::Rgba8Unorm, &[0, 0, 0, 255]);
            cube.view = TextureViewDimension::Cube;
            images.add(cube)
        },
        // Not uploaded (depth formats take no writes): its contents are undefined.
        depth: images.add(Image::uninit(1, 1, TextureFormat::Depth32Float)),
        env,
        grass: grass.buffer.clone(),
    };
    commands.insert_resource(d);
    commands.insert_resource(grass);
}
