//! The main-window render path. [`GfxPlugin`] creates the [`GfxDevice`] (adapter by name) and `GfxSurface` once the
//! primary window's `WindowHandles` exists, then removes the resource so nothing else surfaces the window.
//! [`drive_main_window`] runs in `Last` (after `PostUpdate`: transforms propagated, UI laid out), collects through
//! the `driver::collect_*` functions and renders + presents via [`GfxRenderer`].
//!
//! Dev builds only, screenshots: set [`GfxScreenshot::path`]; the next rendered frame reads the swapchain back into
//! [`GfxScreenshot::taken`] (packed RGBA) and clears the request. The binary encodes and writes the file: this
//! crate does no file I/O.

use alloc::string::String;
use alloc::vec::Vec;

use anvil_app::time::Time;
use anvil_app::window_handles::WindowHandles;
use anvil_appcore::{App, Last, Plugin, Update};
use anvil_ecs::prelude::*;
use anvil_scene::assets::{AssetEvent, Assets};
use anvil_scene::camera::{Camera, Exposure, Projection, RenderTarget};
use anvil_scene::image::Image;
use anvil_scene::math::{Vec2, Vec4};
use anvil_scene::mesh::{Mesh, Mesh3d, MeshTag};
use anvil_scene::skin::{SkinnedMesh, SkinnedMeshInverseBindposes};
use anvil_scene::transform::GlobalTransform;
use anvil_scene::visibility::{InheritedVisibility, RenderLayers, Visibility};
use anvil_scene::window::{PresentMode, Window};

use super::decal::DecalDraw;
use super::driver::{
    GfxRenderer, WorldCollect, collect_decal_draws, collect_draws, collect_fx_draws,
    collect_terrain_draws, collect_water_draws, visible_on_main_layer as visible,
};
use super::envmap::EnvmapDraw;
use super::fx::FxDraw;
use super::glow::CompositeDraw;
use super::terrain::TerrainDraw;
use super::water::WaterDraw;
use super::weather_ribbon::RibbonMaterial;
use super::weather_ribbon::{Draw as WeatherRibbonDraw, Ribbon, Weather, WeatherMaterial};
use super::world::WorldDraw;
use crate::decal::DecalMaterial;
use crate::fx::render::ParticleMaterial;
use crate::model::SkinPalette;
use crate::render::GdDefaults;
use crate::render::distort::{DistortMaterial, PostObjectStyle};
use crate::render::material::GdMaterial;
use crate::render::post::{Fxaa, GammaOut, GlowComposite};
use crate::render::terrain::GdTerrainMaterial;
use crate::water::{RippleMaterial, WaterMaterial};
use anvil_gfx::buffer::ShaderBuffer;
use anvil_gfx::device::GfxDevice;
use anvil_gfx::gpu;
use anvil_gfx::material::MeshMaterial3d;
use anvil_scene::assets::AssetId;

/// Registers the port's renderer on the primary window. `adapter_name` comes from the `device`
/// option (`None` = the best adapter by type). The material asset types are registered by
/// [`crate::render::GdRenderPlugin`]; add this plugin alongside it.
pub struct GfxPlugin {
    pub adapter_name: Option<String>,
}

impl Plugin for GfxPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(GfxAdapterName(self.adapter_name.clone()))
            .add_systems(Update, setup_main_window.run_if(setup_pending))
            .add_systems(
                Last,
                drive_main_window.run_if(resource_exists::<GfxRenderer>),
            );
        #[cfg(feature = "dev")]
        app.insert_resource(GfxScreenshot::default());
    }
}

#[derive(Resource)]
struct GfxAdapterName(Option<String>);

/// Set when device/surface/renderer creation failed: the setup system does not retry (a failed
/// adapter or surface will not fix itself; the error is logged once).
#[derive(Resource)]
struct GfxSetupFailed;

/// A screenshot request on the main window: set `path`, the drive system renders the next frame with readback,
/// clears `path` and leaves the pixels in `taken` for the caller to save.
#[cfg(feature = "dev")]
#[derive(Resource, Default)]
pub struct GfxScreenshot {
    pub path: Option<String>,
    pub taken: Option<TakenShot>,
}

#[cfg(feature = "dev")]
pub struct TakenShot {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Neither the renderer nor a failed attempt exists yet.
fn setup_pending(renderer: Option<Res<GfxRenderer>>, failed: Option<Res<GfxSetupFailed>>) -> bool {
    renderer.is_none() && failed.is_none()
}

/// Create the device + surface once the primary window's raw handle exists.
fn setup_main_window(world: &mut World) {
    let Some((width, height, present_mode)) = world
        .get_resource::<Window>()
        .map(|w| (w.physical_size().x, w.physical_size().y, w.present_mode))
    else {
        return;
    };
    let Some(raw_window) = world.get_resource::<WindowHandles>().map(|h| h.0) else {
        return; // the window's raw handles are not inserted yet
    };
    let adapter_name = world.resource::<GfxAdapterName>().0.clone();
    #[cfg(feature = "dev")]
    let validation = world
        .get_resource::<gd_game_core::hooks::Hooks>()
        .is_some_and(|h| h.render.vk_validation);
    #[cfg(not(feature = "dev"))]
    let validation = false;
    let (gfx, mut surface) = match GfxDevice::new(adapter_name.as_deref(), raw_window, validation) {
        Ok(created) => created,
        Err(e) => {
            log::error!("gfx device: {e}");
            world.insert_resource(GfxSetupFailed);
            return;
        }
    };
    surface.resize(width, height);
    surface.set_present_mode(present_mode_of(present_mode));
    match GfxRenderer::new(gfx, surface, width, height) {
        #[cfg_attr(not(feature = "dev"), allow(unused_mut))]
        Ok(mut renderer) => {
            #[cfg(feature = "dev")]
            if world
                .get_resource::<gd_game_core::hooks::Hooks>()
                .is_some_and(|h| h.render.gpu_times)
            {
                renderer.enable_gpu_times();
            }
            // The port owns the window's surface exclusively: hide the handle from any other
            // consumer only once the renderer exists.
            world.remove_resource::<WindowHandles>();
            log::info!("gfx: main window renderer ready ({width}x{height})");
            world.insert_resource(renderer);
        }
        Err(e) => {
            log::error!("gfx renderer: {e}");
            world.insert_resource(GfxSetupFailed);
        }
    }
}

fn present_mode_of(mode: PresentMode) -> gpu::PresentMode {
    match mode {
        PresentMode::AutoVsync => gpu::PresentMode::AutoVsync,
        PresentMode::AutoNoVsync => gpu::PresentMode::AutoNoVsync,
    }
}

/// The frame's draw lists, rebuilt in place every frame.
#[derive(Default)]
struct FrameDraws {
    world: Vec<WorldDraw>,
    terrain: Vec<TerrainDraw>,
    decal: Vec<DecalDraw>,
    water: Vec<WaterDraw>,
    fx: Vec<FxDraw>,
    envmap: Vec<EnvmapDraw>,
    ordered_effects: Vec<(f32, u32, WeatherRibbonDraw)>,
    weather_ribbon: Vec<WeatherRibbonDraw>,
    ripple: Vec<AssetId<RippleMaterial>>,
    composite: Vec<CompositeDraw>,
    distort: super::distort::DistortFrame,
    collect: WorldCollect,
    ui: anvil_gfx::ui::pass::ExtractedUi,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn drive_main_window(
    mut renderer: ResMut<GfxRenderer>,
    #[cfg(feature = "dev")] mut shot: ResMut<GfxScreenshot>,
    window: Res<Window>,
    (meshes, terrain_meshes): (
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<GdMaterial>,
            Option<&MeshTag>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&SkinnedMesh>,
            Option<&RenderLayers>,
            Has<anvil_scene::visibility::NoFrustumCulling>,
            Option<&anvil_scene::primitives::Aabb>,
        )>,
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<GdTerrainMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
    ),
    (decal_meshes, water_meshes, fx_meshes, envmap_meshes): (
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<DecalMaterial>,
            Option<&MeshTag>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<WaterMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
            Has<anvil_scene::visibility::NoFrustumCulling>,
        )>,
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<ParticleMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
            Option<&anvil_scene::primitives::Aabb>,
        )>,
        Query<(
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<crate::render::envmap::EnvmapMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
    ),
    cams: Query<(&GlobalTransform, &Projection), With<gd_game_core::camera::GameCamera>>,
    ui_nodes: Query<(
        &anvil_gfx::ui::ComputedNode,
        Option<&anvil_gfx::ui::ImageNode>,
        Option<&anvil_gfx::ui::BackgroundColor>,
        Option<&anvil_gfx::ui::BackgroundGradient>,
        Option<&anvil_gfx::ui::BorderColor>,
        Option<&anvil_gfx::ui::pass::UiMaterialQuad>,
    )>,
    (mesh_assets, mesh_bounds, material_assets, terrain_material_assets): (
        Res<Assets<Mesh>>,
        Res<anvil_scene::mesh::MeshAabbs>,
        Res<Assets<GdMaterial>>,
        Res<Assets<GdTerrainMaterial>>,
    ),
    (decal_material_assets, water_material_assets, fx_material_assets, envmap_material_assets): (
        Res<Assets<DecalMaterial>>,
        Res<Assets<WaterMaterial>>,
        Res<Assets<ParticleMaterial>>,
        Res<Assets<crate::render::envmap::EnvmapMaterial>>,
    ),
    (image_assets, buffers, defaults): (
        Res<Assets<Image>>,
        Res<Assets<ShaderBuffer>>,
        Res<GdDefaults>,
    ),
    (off_cams, off_meshes, off_fx_meshes, joints, skin_palettes, bindposes): (
        Query<(
            Entity,
            &Camera,
            &RenderTarget,
            &GlobalTransform,
            &Projection,
            Option<&anvil_gfx::grading::ColorGrading>,
            Option<&RenderLayers>,
            Option<&Exposure>,
        )>,
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<GdMaterial>,
            Option<&MeshTag>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
            Option<&SkinnedMesh>,
        )>,
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<ParticleMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
        Query<&GlobalTransform>,
        Query<&SkinPalette>,
        Res<Assets<SkinnedMeshInverseBindposes>>,
    ),
    (
        glow_decals,
        glow_fx,
        composites,
        composite_assets,
        distort_meshes,
        distort_fx,
        distort_material_assets,
    ): (
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<DecalMaterial>,
            Option<&MeshTag>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<ParticleMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
        Query<(
            &MeshMaterial3d<GlowComposite>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
        Res<Assets<GlowComposite>>,
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<DistortMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
            Option<&SkinnedMesh>,
            Has<PostObjectStyle>,
        )>,
        Query<(
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<ParticleMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
        )>,
        Res<Assets<DistortMaterial>>,
    ),
    post_cams: Query<(&GammaOut, Option<&Fxaa>)>,
    (cast_meshes, cast_blocks, cast_lights, reflection_cameras, reflection_water): (
        Query<(
            Entity,
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<GdMaterial>,
            Option<&anvil_scene::primitives::Aabb>,
            Option<&ChildOf>,
            Option<&RenderLayers>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&SkinnedMesh>,
            Has<anvil_scene::light::NotShadowCaster>,
        )>,
        Query<(
            &GlobalTransform,
            &crate::render::shadow::SceneBlocks,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
        )>,
        Query<(
            &GlobalTransform,
            &anvil_scene::light::PointLight,
            &crate::render::point_shadow::ShadowPriority,
            Option<&RenderLayers>,
        )>,
        Query<
            (&GlobalTransform, &anvil_scene::primitives::Frustum),
            With<gd_game_core::camera::GameCamera>,
        >,
        Query<(
            &crate::water::WaterPoints,
            &crate::render::shadow::SceneBlocks,
            &GlobalTransform,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
    ),
    (sun_settings, options, grass_offsets, grass_fields): (
        Option<Res<crate::render::shadow::SunShadowSettings>>,
        Option<Res<gd_game_core::options::GameOptions>>,
        Option<Res<crate::render::grass::GrassOffsets>>,
        Query<&crate::render::grass::GrassField>,
    ),
    (
        time,
        mut pending_image_events,
        mut pending_mesh_events,
        mut lists,
        weather_meshes,
        ribbon_meshes,
        ripple_meshes,
        weather_material_assets,
        ribbon_material_assets,
        ripple_material_assets,
    ): (
        Res<Time>,
        Local<Vec<AssetEvent<Image>>>,
        Local<Vec<AssetEvent<Mesh>>>,
        Local<FrameDraws>,
        Query<(
            &Mesh3d,
            &GlobalTransform,
            &MeshMaterial3d<WeatherMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
        Query<
            (
                &Mesh3d,
                &GlobalTransform,
                &MeshMaterial3d<RibbonMaterial>,
                Option<&Visibility>,
                Option<&InheritedVisibility>,
                Option<&RenderLayers>,
            ),
            With<Ribbon>,
        >,
        Query<(
            &MeshMaterial3d<RippleMaterial>,
            Option<&Visibility>,
            Option<&InheritedVisibility>,
            Option<&RenderLayers>,
        )>,
        Option<Res<Assets<WeatherMaterial>>>,
        Res<Assets<RibbonMaterial>>,
        Res<Assets<RippleMaterial>>,
    ),
) {
    pending_image_events.extend_from_slice(image_assets.events());
    pending_mesh_events.extend_from_slice(mesh_assets.events());
    let win = &*window;
    renderer.resize(win.physical_size().x, win.physical_size().y);
    renderer.set_present_mode(present_mode_of(win.present_mode));
    let (w, h) = (renderer.width, renderer.height);
    let FrameDraws {
        world: draws,
        terrain: terrain_draws,
        decal: decal_draws,
        water: water_draws,
        fx: fx_draws,
        envmap: envmap_draws,
        ordered_effects,
        weather_ribbon: weather_ribbon_draws,
        ripple: ripple_draws,
        composite: composite_draws,
        distort: distort_draws,
        collect,
        ui: ui_quads,
    } = &mut *lists;
    collect_terrain_draws(&terrain_meshes, terrain_draws);
    collect_decal_draws(&decal_meshes, &decal_material_assets, decal_draws);
    collect_water_draws(&water_meshes, water_draws);
    collect_fx_draws(
        &fx_meshes,
        &fx_material_assets,
        options.as_deref().is_none_or(|o| o.flag("softParticles")),
        fx_draws,
    );
    // Weather's engine pass sorts at 6200; ribbons sort first.
    ordered_effects.clear();
    if let Some(materials) = weather_material_assets.as_deref() {
        for (mesh, transform, handle, vis, inherited, layers) in &weather_meshes {
            if !visible(vis, inherited, layers) {
                continue;
            }
            let Some(material) = materials.get(&handle.0) else {
                continue;
            };
            ordered_effects.push((
                6200.0_f32,
                material.order,
                WeatherRibbonDraw {
                    mesh: mesh.0.id(),
                    texture: material.texture.id(),
                    world_from_local: transform.to_matrix(),
                    tint: Vec4::ONE,
                    additive: material.additive,
                    weather: Some(Weather {
                        particles: material.particles.id(),
                        directional: material.params.x != 0.0,
                        soft: material.params.y != 0.0,
                    }),
                },
            ));
        }
    }
    for (mesh, transform, handle, vis, inherited, layers) in &ribbon_meshes {
        if !visible(vis, inherited, layers) {
            continue;
        }
        let Some(material) = ribbon_material_assets.get(&handle.0) else {
            continue;
        };
        let Some(texture) = &material.texture else {
            continue;
        };
        ordered_effects.push((
            0.0,
            0,
            WeatherRibbonDraw {
                mesh: mesh.0.id(),
                texture: texture.id(),
                world_from_local: transform.to_matrix(),
                tint: material.tint,
                additive: material.additive,
                weather: None,
            },
        ));
    }
    ordered_effects.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    weather_ribbon_draws.clear();
    weather_ribbon_draws.extend(ordered_effects.drain(..).map(|(_, _, draw)| draw));
    ripple_draws.clear();
    ripple_draws.extend(
        ripple_meshes
            .iter()
            .filter(|(_, vis, inherited, layers)| visible(*vis, *inherited, *layers))
            .map(|(material, _, _, _)| material.0.id()),
    );
    let quality = options
        .as_deref()
        .map_or(0, super::reflection::option_quality);
    let reflection = (quality != 0)
        .then(|| {
            let (camera, frustum) = reflection_cameras.single()?;
            reflection_water
                .iter()
                .filter(|(water, _, _, vis, inherited, layers)| {
                    water.reflection_blend() > 0.0 && visible(*vis, *inherited, *layers)
                })
                .filter_map(|(water, blocks, transform, _, _, _)| {
                    let affine = transform.affine();
                    blocks
                        .0
                        .iter()
                        .filter(|(lo, hi)| {
                            frustum.intersects_obb(
                                &anvil_scene::primitives::Aabb::from_min_max(*lo, *hi),
                                &affine,
                                true,
                                true,
                            )
                        })
                        .map(|(lo, hi)| {
                            affine
                                .transform_point3((*lo + *hi) * 0.5)
                                .distance_squared(camera.translation())
                        })
                        .min_by(f32::total_cmp)
                        .map(|distance| (distance, water.height()))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, height)| (height, quality))
        })
        .flatten();
    let Some((camera_transform, projection)) = cams.single() else {
        return;
    };
    let mut projection = *projection;
    projection.update(w as f32, h.max(1) as f32);
    let view = anvil_gfx::view::GfxView::new(
        camera_transform.to_matrix(),
        projection.get_clip_from_view(),
        Vec4::new(0.0, 0.0, w as f32, h as f32),
        0.0,
        Default::default(),
        time.elapsed_secs() as u32,
    );
    super::envmap::collect(&envmap_meshes, camera_transform.translation(), envmap_draws);
    let frustum = super::world::view_frustum(&view.uniform);
    let reflected_frustum = reflection
        .and_then(|(height, _)| {
            super::reflection::reflected_view(
                &view.uniform,
                height,
                renderer.reflection_target.height,
            )
        })
        .map(|reflected| super::world::view_frustum(&reflected.uniform));
    // Keep off-camera skin palettes for shadow casters whenever a reflection is active.
    let skins = collect_draws(
        draws,
        collect,
        &meshes,
        &joints,
        &skin_palettes,
        &bindposes,
        &renderer.meshes,
        &pending_mesh_events,
        Some(&frustum),
        reflected_frustum.as_ref(),
        reflection.is_some(),
    );
    let mut offscreen = super::offscreen::collect(
        &off_cams,
        &off_meshes,
        &off_fx_meshes,
        &distort_meshes,
        &composites,
        &joints,
        &skin_palettes,
        &bindposes,
        &fx_material_assets,
        &composite_assets,
        &image_assets,
        time.elapsed_secs() as u32,
    );
    let mut scene_glow = super::glow::collect(
        &off_cams,
        &off_meshes,
        &glow_decals,
        &glow_fx,
        &joints,
        &skin_palettes,
        &bindposes,
        &fx_material_assets,
        &decal_material_assets,
        &image_assets,
        time.elapsed_secs() as u32,
    );
    super::glow::collect_composites(&composites, &composite_assets, composite_draws);
    super::distort::collect(
        &distort_meshes,
        &distort_fx,
        &fx_material_assets,
        &skin_palettes,
        &joints,
        &bindposes,
        distort_draws,
    );
    let size = Vec2::new(w as f32, h as f32);
    anvil_gfx::ui::pass::collect_ui(&ui_nodes, size, size, ui_quads);
    let default_env = [[0.0; 4]; 5];
    let env: &[[f32; 4]] = buffers
        .get(&defaults.env)
        .and_then(|b| b.cast_slice::<[f32; 4]>())
        .unwrap_or(&default_env);
    let receiver_far = renderer.receiver_depth.far(
        view.uniform.world_position.truncate(),
        crate::camera::world_projection().near,
    );
    let scene = super::shadow_cast::collect(
        &cast_meshes,
        &cast_blocks,
        &cast_lights,
        &joints,
        &skin_palettes,
        &bindposes,
        &mesh_assets,
        &pending_mesh_events,
        &material_assets,
        options.as_deref(),
        sun_settings.as_deref(),
        &view,
        env,
        &skins,
        &mut renderer.cast_scratch,
        receiver_far,
    );
    let gamma = post_cams.iter().next();
    let post_settings = gamma.map_or(Default::default(), |(g, _)| {
        super::post::PostSettings::from_gamma_out(g, view.uniform.clip_from_view)
    });
    let scene_effects = gamma.map_or(Default::default(), |(g, _)| {
        super::post::SceneEffects::from_gamma_out(
            g,
            view.uniform.world_from_clip,
            view.uniform.clip_from_view,
        )
    });
    let fxaa = gamma.is_none_or(|(_, f)| f.is_none_or(|f| f.0));
    renderer.upload_grass(grass_offsets.as_deref(), &buffers, &grass_fields);
    #[cfg(feature = "dev")]
    let shot_path = shot.path.take();
    if let Some(_pixels) = renderer.render(
        draws,
        &skins,
        terrain_draws,
        decal_draws,
        water_draws,
        fx_draws,
        envmap_draws,
        weather_ribbon_draws,
        ripple_draws,
        reflection,
        ui_quads,
        &view,
        env,
        time.elapsed_secs(),
        time.elapsed_secs() as u32,
        &mesh_assets,
        &mesh_bounds,
        &pending_mesh_events,
        &material_assets,
        &terrain_material_assets,
        &decal_material_assets,
        &water_material_assets,
        &fx_material_assets,
        &envmap_material_assets,
        &ripple_material_assets,
        &buffers,
        &image_assets,
        &pending_image_events,
        &scene,
        &mut offscreen,
        scene_glow.as_mut(),
        composite_draws,
        distort_draws,
        &distort_material_assets,
        &defaults,
        &post_settings,
        &scene_effects,
        gamma.is_some_and(|(g, _)| g.hdr.x > 0.5),
        fxaa,
        #[cfg(feature = "dev")]
        shot_path.is_some(),
    ) {
        pending_image_events.clear();
        pending_mesh_events.clear();
        #[cfg(feature = "dev")]
        if let Some(path) = shot_path
            && let Some((width, height, mut rgba)) = _pixels
        {
            // The swapchain is BGRA or RGBA.
            if renderer.surface.format() == gpu::TextureFormat::Bgra8Unorm {
                for px in rgba.as_chunks_mut::<4>().0 {
                    px.swap(0, 2);
                }
            }
            shot.taken = Some(TakenShot {
                path,
                width,
                height,
                rgba,
            });
        }
    }
}
