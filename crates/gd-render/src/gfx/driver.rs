//! The gfx frame-graph driver: collects the game's meshes, materials, camera and env and renders a frame.
//!
//! Runs as a main-world system in `Last` (after `PostUpdate`); pass order is in the [`super`] module doc.

use core::ffi::CStr;

use anvil_platform::slice::SliceExt;
use anvil_platform::slice::SliceSort as _;
use anvil_platform::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::{Affine3A, Mat4, Vec3A};
use anvil_scene::mesh::{Mesh, Mesh3d, MeshTag};
use anvil_scene::primitives::{Aabb, Frustum};
use anvil_scene::skin::{SkinnedMesh, SkinnedMeshInverseBindposes};
use anvil_scene::transform::GlobalTransform;
use anvil_scene::visibility::{InheritedVisibility, NoFrustumCulling, RenderLayers, Visibility};
use anvil_tasks::{ComputeTaskPool, TaskPool};

use super::glow::{CompositeDraw, SceneGlow};
use super::palette::SkinGroups;
use super::shadow_cast::{DynamicRows, StaticRows};
use super::state::MaterialStamps;
use super::world::{
    SkinDraw, SkinFrame, SkinPose, VIS_MAIN, VIS_REFLECTED, VIS_TESTED, WorldDraw, WorldFrame,
    WorldPipelines,
};
use crate::render::material::GdMaterial;
use anvil_gfx::buffer::ShaderBufferFrame;
use anvil_gfx::gpu;
use anvil_gfx::material::MeshMaterial3d;
use anvil_gfx::mesh::GpuMeshes;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{GfxView, Globals, ViewAddrs};

/// GPU timestamp marks a sub-drawer writes between its passes (dev `GD_GPU_TIMES`); nothing without `dev`.
#[cfg(feature = "dev")]
pub type GpuMarks<'a> = Option<&'a mut anvil_gfx::gputime::GpuTimes>;
#[cfg(not(feature = "dev"))]
pub type GpuMarks<'a> = core::marker::PhantomData<&'a ()>;

/// [`gpu_section`] inside a render pass, nested in the section that began it.
#[inline]
pub fn gpu_section_pass(_marks: &mut GpuMarks<'_>, pass: &mut gpu::RenderPass<'_>, name: &'static CStr) {
    pass.section(name);
    #[cfg(feature = "dev")]
    if let Some(t) = _marks.as_deref_mut() {
        t.mark_pass(pass, name);
    }
}

/// Starts the frame section `name`, which runs until the next one: a GPU profiler label in dev builds
/// ([`gpu::CommandEncoder::section`]) and, with GPU times on, its timestamp.
#[inline]
pub fn gpu_section(_marks: &mut GpuMarks<'_>, encoder: &mut gpu::CommandEncoder, name: &'static CStr) {
    encoder.section(name);
    #[cfg(feature = "dev")]
    if let Some(t) = _marks.as_deref_mut() {
        t.mark(encoder, name);
    }
}

pub struct GfxRenderer {
    pub gfx: gpu::Device,
    pub surface: gpu::Surface,
    pub world_pipelines: WorldPipelines,
    pub world_frame: WorldFrame,
    #[cfg(feature = "dev")]
    gpu_times: Option<anvil_gfx::gputime::GpuTimes>,
    present_mode: Option<gpu::PresentMode>,
    pub terrain_pipelines: super::terrain::TerrainPipelines,
    pub terrain_frame: super::terrain::TerrainFrame,
    pub decal_pipelines: super::decal::DecalPipelines,
    pub decal_frame: super::decal::DecalFrame,
    pub envmap_pipelines: super::envmap::EnvmapPipelines,
    pub envmap_frame: super::envmap::EnvmapFrame,
    pub water_pipelines: super::water::WaterPipelines,
    pub water_frame: super::water::WaterFrame,
    pub fx_pipelines: super::fx::FxPipelines,
    pub fx_frame: super::fx::FxFrame,
    /// The textures the overlay pass samples (reused each frame).
    overlay_reads: Vec<gpu::Texture>,
    /// The main view's per-tile point-light masks (`lights-tiled`).
    #[cfg(feature = "lights-tiled")]
    light_tiles: super::light_tiles::LightTiles,
    pub lava_pipelines: super::lava::LavaPipelines,
    pub lava_frame: super::lava::LavaFrame,
    pub water_noise: super::water_noise::WaterNoisePass,
    noise_targets: anvil_platform::collections::HashSet<AssetId<anvil_scene::image::Image>>,
    pub weather_pipelines: super::weather_ribbon::Pipelines,
    pub weather_frame: super::weather_ribbon::Frame,
    pub ripple_pipelines: super::ripple::RipplePipelines,
    pub ripple_frame: super::ripple::RippleFrame,
    pub reflection_target: super::reflection::ReflectionTarget,
    pub reflection_frame: WorldFrame,
    pub reflection_terrain_frame: super::terrain::TerrainFrame,
    reflection_plane: Option<(f32, u32)>,
    rendered_frames: u32,
    pub ui_pipelines: anvil_gfx::ui_draw::UiPipelines,
    pub ui_frame: anvil_gfx::ui_draw::UiFrame,
    pub meshes: GpuMeshes,
    pub textures: GpuTextures,
    pub stamps: MaterialStamps,
    pub shader_buffers: ShaderBufferFrame,
    grass_buffer: gpu::Buffer,
    grass_asset: Option<anvil_scene::assets::AssetId<anvil_gfx::buffer::ShaderBuffer>>,
    /// The shared 1×1 null maps: reused whenever no shadow maps exist, so the view identity
    /// stays stable and the material records keyed on it are not rewritten.
    null_shadow_views: super::shadow::ShadowViews,
    pub shadow_caster: super::shadow_cast::ShadowCaster,
    pub cast_scratch: super::shadow_cast::CastScratch,
    pub offscreen: super::offscreen::OffscreenViews,
    pub default_bones: gpu::Buffer,
    pub depth: gpu::Texture,
    pub depth_view: gpu::TextureView,
    pub glow: super::glow::GlowPass,
    pub distort: super::distort::DistortPass,
    pub hdr: gpu::Texture,
    pub hdr_view: gpu::TextureView,
    pub tonemap: super::tonemap::TonemapPass,
    pub post: super::post::PostChain,
    pub receiver_depth: super::receiver_depth::ReceiverDepth,
    pub width: u32,
    pub height: u32,
}
anvil_ecs::resources!(GfxRenderer);

impl GfxRenderer {
    pub fn new(
        gfx: gpu::Device,
        surface: gpu::Surface,
        width: u32,
        height: u32,
    ) -> Result<Self, anvil_platform::string::String> {
        #[cfg(feature = "world-gpu-driven")]
        let world_pipelines = WorldPipelines::with_cull(&gfx)?;
        #[cfg(not(feature = "world-gpu-driven"))]
        let world_pipelines = WorldPipelines::default();
        let terrain_pipelines = super::terrain::TerrainPipelines::default();
        let decal_pipelines = super::decal::DecalPipelines::new(
            &gfx,
            super::tonemap::HDR_FORMAT,
            gpu::TextureFormat::Depth32Float,
        )?;
        let envmap_pipelines = super::envmap::EnvmapPipelines::new(
            &gfx,
            super::tonemap::HDR_FORMAT,
            gpu::TextureFormat::Depth32Float,
        )?;
        let water_pipelines = super::water::WaterPipelines::new(
            &gfx,
            super::tonemap::HDR_FORMAT,
            gpu::TextureFormat::Depth32Float,
        )?;
        let fx_pipelines = super::fx::FxPipelines::new(
            &gfx,
            super::tonemap::HDR_FORMAT,
            gpu::TextureFormat::Depth32Float,
        )?;
        let weather_pipelines = super::weather_ribbon::Pipelines::new(
            &gfx,
            super::tonemap::HDR_FORMAT,
            gpu::TextureFormat::Depth32Float,
        )?;
        let ripple_pipelines = super::ripple::RipplePipelines::new(
            &gfx,
            super::tonemap::HDR_FORMAT,
            gpu::TextureFormat::Depth32Float,
        )?;
        let reflection_target = super::reflection::ReflectionTarget::new(
            &gfx,
            width,
            height,
            super::tonemap::HDR_FORMAT,
            gpu::TextureFormat::Depth32Float,
        );
        let mut reflection_frame = WorldFrame::default();
        reflection_frame.reverse_culling = true;
        reflection_frame.cull_frustum = true;
        let mut world_frame = WorldFrame::default();
        world_frame.cull_frustum = true;
        #[cfg(feature = "world-gpu-driven")]
        {
            world_frame.gpu_driven = true;
        }
        #[cfg(feature = "world-zprepass")]
        {
            world_frame.prepass = true;
        }
        let lava_pipelines = super::lava::LavaPipelines::new(
            &gfx,
            super::tonemap::HDR_FORMAT,
            gpu::TextureFormat::Depth32Float,
        )?;
        let water_noise = super::water_noise::WaterNoisePass::new(&gfx)?;
        // The UI draws gamma-space over the finished (tonemapped) frame, through a raw UNORM view
        // of the swapchain (not the HDR target) so the blend runs on gamma bytes like the engine's.
        let ui_shader = anvil_gfx::shader::get("ui", &[])?;
        let ui_pipelines = anvil_gfx::ui_draw::UiPipelines::new(&gfx, ui_shader, surface.format());
        let grass_buffer = gfx.create_buffer(&gpu::BufferDescriptor {
            label: Some("anvil_gfx_grass_offsets"),
            size: 16,
            usage: gpu::BufferUsages::COPY_DST,
        });
        let null_shadow_views = super::shadow::ShadowViews::null(&gfx);
        let default_bones = gfx.create_buffer_init(&gpu::BufferInitDescriptor {
            label: Some("anvil_gfx_default_bones"),
            contents: anvil_platform::pod::bytes_of(&anvil_gfx::view::bone_of(Mat4::IDENTITY)),
            usage: gpu::BufferUsages::COPY_DST,
        });
        let (depth, depth_view) = depth_target(&gfx, width, height);
        let tonemap = super::tonemap::TonemapPass::new(&gfx, surface.format())?;
        let post = super::post::PostChain::new(&gfx, super::tonemap::HDR_FORMAT, surface.format())?;
        let receiver_depth = super::receiver_depth::ReceiverDepth::new(&gfx)?;
        let (hdr, hdr_view) = super::tonemap::hdr_target(&gfx, width, height);
        Ok(Self {
            gfx,
            surface,
            world_pipelines,
            world_frame,
            #[cfg(feature = "dev")]
            gpu_times: None,
            present_mode: None,
            terrain_pipelines,
            terrain_frame: super::terrain::TerrainFrame::default(),
            decal_pipelines,
            envmap_pipelines,
            envmap_frame: super::envmap::EnvmapFrame::default(),
            stamps: MaterialStamps::default(),
            decal_frame: super::decal::DecalFrame::default(),
            water_pipelines,
            water_frame: super::water::WaterFrame::default(),
            fx_pipelines,
            fx_frame: super::fx::FxFrame::default(),
            overlay_reads: Vec::new(),
            #[cfg(feature = "lights-tiled")]
            light_tiles: Default::default(),
            weather_pipelines,
            weather_frame: Default::default(),
            ripple_pipelines,
            ripple_frame: Default::default(),
            reflection_target,
            reflection_frame,
            reflection_terrain_frame: super::terrain::TerrainFrame::default(),
            lava_pipelines,
            lava_frame: Default::default(),
            water_noise,
            noise_targets: Default::default(),
            reflection_plane: None,
            rendered_frames: 0,
            ui_pipelines,
            ui_frame: anvil_gfx::ui_draw::UiFrame::default(),
            meshes: GpuMeshes::new(),
            textures: GpuTextures::new(),
            shader_buffers: ShaderBufferFrame::default(),
            grass_buffer,
            grass_asset: None,
            null_shadow_views,
            shadow_caster: Default::default(),
            cast_scratch: Default::default(),
            offscreen: super::offscreen::OffscreenViews::default(),
            default_bones,
            depth,
            depth_view,
            hdr,
            glow: super::glow::GlowPass::default(),
            distort: super::distort::DistortPass::default(),
            hdr_view,
            tonemap,
            post,
            receiver_depth,
            width,
            height,
        })
    }

    /// `GD_GPU_TIMES`: starts logging per-stage GPU times.
    #[cfg(feature = "dev")]
    pub fn enable_gpu_times(&mut self) {
        self.gpu_times = anvil_gfx::gputime::GpuTimes::new(&self.gfx, &mut self.surface);
    }

    /// Dev frame timing (`GD_BENCH`): the latest whole-frame GPU time read back (ms, a frame or two behind;
    /// `None` without `GD_GPU_TIMES` or before the first readback) and the CPU time spent blocked on the GPU
    /// or presentation since the last call.
    #[cfg(feature = "dev")]
    pub fn frame_timing(&mut self) -> (Option<f32>, anvil_platform::time::Duration) {
        (
            self.gpu_times.as_ref().and_then(|t| t.last_total_ms),
            self.surface.take_blocked(),
        )
    }

    #[inline]
    fn gpu_begin(&mut self, _frame: &mut gpu::Frame) {
        #[cfg(feature = "dev")]
        if let Some(t) = self.gpu_times.as_mut() {
            t.collect(_frame);
            t.begin(_frame);
        }
        self.gpu_section(&mut _frame.encoder, c"start");
    }

    /// [`gpu_section`] with the renderer's GPU times.
    #[inline]
    fn gpu_section(&mut self, encoder: &mut gpu::CommandEncoder, name: &'static CStr) {
        #[cfg(feature = "dev")]
        let mut marks: GpuMarks<'_> = self.gpu_times.as_mut();
        #[cfg(not(feature = "dev"))]
        let mut marks = GpuMarks::default();
        gpu_section(&mut marks, encoder, name);
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == self.width && height == self.height {
            return;
        }
        self.surface.resize(width, height);
        let gfx = self.gfx;
        gfx.destroy_texture(self.depth);
        gfx.destroy_texture(self.hdr);
        self.reflection_target.destroy(&gfx);
        (self.depth, self.depth_view) = depth_target(&gfx, width, height);
        (self.hdr, self.hdr_view) = super::tonemap::hdr_target(&gfx, width, height);
        self.width = width;
        self.reflection_target = super::reflection::ReflectionTarget::new(
            &gfx,
            width,
            height,
            super::tonemap::HDR_FORMAT,
            gpu::TextureFormat::Depth32Float,
        );
        self.reflection_plane = None;
        self.height = height;
    }

    pub fn set_present_mode(&mut self, mode: gpu::PresentMode) {
        if self.present_mode != Some(mode) {
            self.surface.set_present_mode(mode);
            self.present_mode = Some(mode);
        }
    }

    /// Upload the sparse grass field updates, retaining unchanged ranges between frames.
    pub fn upload_grass(
        &mut self,
        offsets: Option<&crate::render::grass::GrassOffsets>,
        assets: &Assets<anvil_gfx::buffer::ShaderBuffer>,
        fields: &Query<&crate::render::grass::GrassField>,
    ) {
        let Some(offsets) = offsets else { return };
        let Some(asset) = assets.get(&offsets.buffer) else {
            return;
        };
        let size = asset.buffer_size().max(16);
        if self.gfx.buffer_size(self.grass_buffer) != size
            || self.grass_asset != Some(offsets.buffer.id())
        {
            self.gfx.destroy_buffer(self.grass_buffer);
            self.grass_buffer = self.gfx.create_buffer(&gpu::BufferDescriptor {
                label: Some("anvil_gfx_grass_offsets"),
                size,
                usage: gpu::BufferUsages::COPY_DST,
            });
            self.grass_asset = Some(offsets.buffer.id());
            let mut values = Vec::new();
            for field in fields.iter() {
                if let Some((base, points)) = field.offsets() {
                    values.clear();
                    values.extend(points);
                    if !values.is_empty() {
                        self.gfx.write_buffer(
                            self.grass_buffer,
                            u64::from(base) * 16,
                            anvil_platform::pod::cast_slice(&values),
                        );
                    }
                }
            }
        }
        let mut start = 0;
        for &(point, count) in &offsets.writes.ranges {
            let end = start + count as usize;
            self.gfx.write_buffer(
                self.grass_buffer,
                u64::from(point) * 16,
                anvil_platform::pod::cast_slice(&offsets.writes.values[start..end]),
            );
            start = end;
        }
    }

    fn record_water_noise(
        &mut self,
        water_draws: &[super::water::WaterDraw],
        water_material_assets: &Assets<crate::water::WaterMaterial>,
        buffer_assets: &Assets<anvil_gfx::buffer::ShaderBuffer>,
        encoder: &mut gpu::CommandEncoder,
        arena: &mut gpu::FrameArena,
    ) {
        self.noise_targets.clear();
        for draw in water_draws {
            let Some(mat) = water_material_assets.get(draw.material) else {
                continue;
            };
            if !self.noise_targets.insert(mat.noise.id()) {
                continue;
            }
            let (Some(bank), Some(target), Some(state)) = (
                self.textures.get(mat.noise_bank.id()),
                self.textures.get(mat.noise.id()),
                buffer_assets
                    .get(mat.noise_state.id())
                    .and_then(|b| b.cast_slice::<[f32; 4]>()),
            ) else {
                continue;
            };
            self.water_noise.record(encoder, arena, bank, target, state);
        }
    }

    /// Render a frame. `None` when no surface texture was acquired. In dev builds `readback` also
    /// reads the frame back as tightly-packed rows (a GPU wait: screenshot frames only): the result
    /// is the swapchain image's width, height and pixels, or `None` without a readback.
    pub fn render(
        &mut self,
        draws: &mut [WorldDraw],
        skins: &SkinFrame,
        terrain_draws: &[super::terrain::TerrainDraw],
        decal_draws: &[super::decal::DecalDraw],
        water_draws: &[super::water::WaterDraw],
        fx_draws: &[super::fx::FxDraw],
        envmap_draws: &[super::envmap::EnvmapDraw],
        weather_ribbon_draws: &[super::weather_ribbon::Draw],
        ripple_draws: &[anvil_scene::assets::AssetId<crate::water::RippleMaterial>],
        reflection: Option<(f32, u32)>,
        ui_quads: &anvil_gfx::ui::pass::ExtractedUi,
        view: &GfxView,
        env: &[[f32; 4]],
        time: f32,
        mesh_assets: &Assets<Mesh>,
        mesh_bounds: &anvil_scene::mesh::MeshAabbs,
        mesh_events: &[anvil_scene::assets::AssetEvent<Mesh>],
        material_assets: &Assets<GdMaterial>,
        terrain_material_assets: &Assets<crate::render::terrain::GdTerrainMaterial>,
        decal_material_assets: &Assets<crate::decal::DecalMaterial>,
        water_material_assets: &Assets<crate::water::WaterMaterial>,
        fx_material_assets: &Assets<crate::fx::render::ParticleMaterial>,
        envmap_material_assets: &Assets<crate::render::envmap::EnvmapMaterial>,
        ripple_material_assets: &Assets<crate::water::RippleMaterial>,
        buffer_assets: &Assets<anvil_gfx::buffer::ShaderBuffer>,
        image_assets: &Assets<anvil_scene::image::Image>,
        image_events: &[anvil_scene::assets::AssetEvent<anvil_scene::image::Image>],
        scene: &super::shadow_cast::CastScene<'_>,
        offscreen: &mut [super::offscreen::OffscreenView],
        scene_glow: Option<&mut SceneGlow>,
        composites: &[CompositeDraw],
        distort: &super::distort::DistortFrame,
        distort_materials: &Assets<crate::render::distort::DistortMaterial>,
        defaults: &crate::render::GdDefaults,
        post_settings: &super::post::PostSettings,
        scene_effects: &super::post::SceneEffects,
        hdr_lighting: bool,
        fxaa: bool,
        #[cfg(feature = "dev")] readback: bool,
    ) -> Option<FrameDone> {
        let mut frame = self.surface.begin_frame()?;
        self.gpu_begin(&mut frame);
        self.shader_buffers.clear();
        let scene_addr = super::post::PostChain::push_scene(&mut frame.arena, scene_effects);
        let globals = Globals::new(time);
        let main_addrs = ViewAddrs::push(&mut frame.arena, &view.uniform, &globals);
        self.meshes
            .update(&self.gfx, mesh_assets, mesh_bounds, mesh_events.iter());
        self.textures
            .update(&self.gfx, image_assets, image_events.iter());
        self.stamps.sync_textures(self.textures.generation());
        self.glow
            .retain(&self.gfx, |id| composites.iter().any(|c| c.glow == id));
        #[cfg(not(feature = "lights-tiled"))]
        let env_addr = frame.arena.push_slice(env).address;
        #[cfg(feature = "lights-tiled")]
        let env_addr = self.light_tiles.push_env(
            &mut frame.arena,
            env,
            &view.uniform,
            self.width,
            self.height,
        );
        let reflection_changed = self.reflection_plane != reflection;
        let reflection_due = reflection.is_some_and(|(_, quality)| {
            reflection_changed
                || !super::reflection::throttled(quality)
                || self
                    .rendered_frames
                    .is_multiple_of(super::reflection::INTERVAL)
        });
        self.world_frame.upload_skins(
            &mut frame.arena,
            draws,
            skins,
            &view.uniform,
            reflection_due,
        );
        let shadow_inputs = self.shadow_caster.prepare(
            &self.gfx,
            &mut frame.arena,
            main_addrs.globals,
            &self.meshes,
            &self.textures,
            material_assets,
            &self.stamps.world,
            scene,
            &self.world_frame.skin_palettes,
        );
        let shadow_addr = shadow_inputs.upload(&mut frame.arena, env);
        let shadow_views = match self.shadow_caster.views() {
            Some(v) if shadow_inputs.maps => v,
            _ => &self.null_shadow_views,
        };
        let shadow_reads = shadow_views.reads();
        let format = super::tonemap::HDR_FORMAT;
        self.world_frame.prepare(
            &self.gfx,
            &mut self.world_pipelines,
            &mut frame.arena,
            main_addrs,
            format,
            gpu::TextureFormat::Depth32Float,
            &view.uniform,
            &*draws,
            &self.meshes,
            &self.textures,
            material_assets,
            &self.stamps.world,
            env_addr,
            env,
            self.default_bones,
            shadow_addr,
            shadow_views,
            self.grass_buffer,
        );
        let reflection_view = reflection.and_then(|(height, _)| {
            if reflection_due {
                super::reflection::reflected_view(
                    &view.uniform,
                    height,
                    self.reflection_target.height,
                )
            } else {
                None
            }
        });
        if let (Some(reflected), Some((_, quality))) = (&reflection_view, reflection) {
            let reflected_addrs = ViewAddrs::push(&mut frame.arena, &reflected.uniform, &globals);
            let max_distance_sq = if quality >= 4 {
                f32::INFINITY
            } else {
                64.0 * 64.0
            };
            let reflected_draws = draws.iter().filter(|draw| {
                let Some(mat) = material_assets.get(draw.material) else {
                    return false;
                };
                let grass = (mat.params.wind.w as u32 & 4) != 0;
                (!grass || quality >= 2)
                    && draw
                        .world_from_local
                        .w_axis
                        .truncate()
                        .distance_squared(view.uniform.world_position.truncate())
                        <= max_distance_sq
            });
            self.reflection_frame.prepare(
                &self.gfx,
                &mut self.world_pipelines,
                &mut frame.arena,
                reflected_addrs,
                format,
                gpu::TextureFormat::Depth32Float,
                &reflected.uniform,
                reflected_draws,
                &self.meshes,
                &self.textures,
                material_assets,
                &self.stamps.world,
                env_addr,
                // The reflected shading returns before the point lights: no masks to build.
                &[],
                self.default_bones,
                shadow_addr,
                shadow_views,
                self.grass_buffer,
            );
            #[cfg(not(feature = "reflection-no-terrain"))]
            self.reflection_terrain_frame.prepare(
                &self.gfx,
                &mut self.terrain_pipelines,
                &mut frame.arena,
                reflected_addrs,
                format,
                gpu::TextureFormat::Depth32Float,
                &reflected.uniform,
                terrain_draws,
                &self.meshes,
                &self.textures,
                terrain_material_assets,
                &self.stamps.terrain,
                env_addr,
                &[],
                self.default_bones,
                shadow_addr,
                shadow_views,
            );
        }
        self.terrain_frame.prepare(
            &self.gfx,
            &mut self.terrain_pipelines,
            &mut frame.arena,
            main_addrs,
            format,
            gpu::TextureFormat::Depth32Float,
            &view.uniform,
            terrain_draws,
            &self.meshes,
            &self.textures,
            terrain_material_assets,
            &self.stamps.terrain,
            env_addr,
            env,
            self.default_bones,
            shadow_addr,
            shadow_views,
        );
        self.decal_frame.prepare(
            &self.gfx,
            &mut frame.arena,
            main_addrs,
            &view.uniform,
            decal_draws,
            &self.meshes,
            &self.textures,
            decal_material_assets,
            &self.stamps.decal,
            env_addr,
            env,
            self.default_bones,
        );
        self.water_frame.prepare(
            &self.gfx,
            &mut frame.arena,
            main_addrs,
            &view.uniform,
            water_draws,
            &self.meshes,
            &self.textures,
            water_material_assets,
            env_addr,
            &self.reflection_target,
            self.default_bones,
        );
        self.envmap_frame.prepare(
            &self.gfx,
            &mut frame.arena,
            main_addrs,
            envmap_draws,
            &self.meshes,
            &self.textures,
            envmap_material_assets,
            &self.stamps.envmap,
            self.default_bones,
        );
        self.lava_frame.prepare(
            &self.gfx,
            &mut frame.arena,
            main_addrs,
            &view.uniform,
            water_draws,
            &self.meshes,
            &self.textures,
            water_material_assets,
            env_addr,
            self.default_bones,
        );
        self.fx_frame.prepare(
            &self.gfx,
            &mut self.fx_pipelines,
            format,
            gpu::TextureFormat::Depth32Float,
            main_addrs,
            &view.uniform,
            fx_draws,
            &self.meshes,
            &self.textures,
            fx_material_assets,
            buffer_assets,
            &mut self.shader_buffers,
            &mut frame.arena,
            Some(self.depth_view),
        );
        self.weather_frame.prepare(
            &self.gfx,
            main_addrs,
            &view.uniform,
            weather_ribbon_draws,
            &self.meshes,
            &mut self.textures,
            buffer_assets,
            &mut self.shader_buffers,
            &mut frame.arena,
            self.depth_view,
        );
        self.ripple_frame.prepare(
            main_addrs,
            ripple_draws,
            ripple_material_assets,
            buffer_assets,
            &mut self.shader_buffers,
            &mut frame.arena,
            &self.textures,
        );
        self.gpu_section(&mut frame.encoder, c"noise");
        self.record_water_noise(
            water_draws,
            water_material_assets,
            buffer_assets,
            &mut frame.encoder,
            &mut frame.arena,
        );
        // The shadow maps first: the receivers below sample the textures this pass fills.
        self.gpu_section(&mut frame.encoder, c"shadow");
        self.shadow_caster.draw(&mut frame.encoder, &self.meshes);
        self.gpu_section(&mut frame.encoder, c"reflect");
        if reflection_view.is_none() && (reflection.is_none() || reflection_due) {
            self.reflection_target.clear(&mut frame.encoder);
        }
        if reflection_view.is_some() {
            // The terrain pass clears the target and depth; without it the world pass does (reverse Z: 0).
            #[cfg(not(feature = "reflection-no-terrain"))]
            let loads = {
                self.reflection_terrain_frame.draw(
                    &mut frame.encoder,
                    self.reflection_target.view,
                    self.reflection_target.depth_view,
                    gpu::Load::Clear([0.0; 4]),
                    true,
                );
                (gpu::Load::Load, gpu::Load::Load)
            };
            #[cfg(feature = "reflection-no-terrain")]
            let loads = (gpu::Load::Clear([0.0; 4]), gpu::Load::Clear(0.0));
            self.reflection_frame.draw(
                &mut frame.encoder,
                self.reflection_target.view,
                self.reflection_target.depth_view,
                &self.world_pipelines,
                &self.meshes,
                loads.0,
                loads.1,
                super::world::WorldPart::All,
                &mut GpuMarks::default(),
            );
        }
        self.reflection_plane = if reflection_due && reflection_view.is_none() {
            None
        } else {
            reflection
        };
        self.rendered_frames = self.rendered_frames.wrapping_add(1);
        // The offscreen views (dolls, portraits) first: the UI pass samples their targets.
        self.gpu_section(&mut frame.encoder, c"offscreen");
        self.offscreen.render(
            &self.gfx,
            &self.meshes,
            &self.textures,
            env_addr,
            self.default_bones,
            self.grass_buffer,
            shadow_addr,
            offscreen,
            time,
            material_assets,
            &self.stamps,
            fx_material_assets,
            buffer_assets,
            &mut frame.arena,
            &mut self.shader_buffers,
            &mut frame.encoder,
        );
        self.gpu_section(&mut frame.encoder, c"glow_portrait");
        for c in composites.iter().filter(|c| !c.scene) {
            let Some(off) = offscreen.iter().find(|v| v.draws_composite(c.glow)) else {
                continue;
            };
            let Some(target) = self.textures.get(off.target) else {
                continue;
            };
            let (format, view) = (target.format, target.view);
            self.glow
                .blur(&self.gfx, &self.textures, c, None, &mut frame.encoder);
            self.glow.composite(
                &self.gfx,
                &self.textures,
                c,
                view,
                format,
                &mut frame.encoder,
            );
        }
        // The portrait view's distortion (`RenderFinalScene` → `RenderPostObjects`), after its glow composite.
        self.offscreen.distort(
            &self.gfx,
            &self.meshes,
            &self.textures,
            defaults,
            offscreen,
            time,
            distort_materials,
            fx_material_assets,
            buffer_assets,
            &mut frame.arena,
            &mut self.shader_buffers,
            self.default_bones,
            &mut frame.encoder,
        );
        self.gpu_section(&mut frame.encoder, c"glow_scene");
        // The offscreen, portrait-glow and water-noise targets are sampled below (UI, water) by drawers that do
        // not list them in their `reads`: move them all to the sampled layout once.
        frame.encoder.read_barrier(self.textures.targets());
        if let Some(glow) = scene_glow {
            self.glow.render_view(
                &self.gfx,
                &self.meshes,
                &self.textures,
                env_addr,
                self.default_bones,
                self.grass_buffer,
                shadow_addr,
                glow,
                time,
                material_assets,
                decal_material_assets,
                &self.stamps,
                fx_material_assets,
                buffer_assets,
                &mut frame.arena,
                &mut self.shader_buffers,
                &mut frame.encoder,
            );
        }
        // The window frame's opaque draws are culled and batched on the GPU before the pass that draws them.
        #[cfg(feature = "world-gpu-driven")]
        {
            self.gpu_section(&mut frame.encoder, c"cull");
            self.world_frame
                .cull(&mut frame.encoder, &self.world_pipelines);
        }
        // One pass over the float HDR frame (lit values exceed 1; the UNORM swapchain would clamp them to white)
        // and its depth, which nothing reads between the parts: the world's opaque meshes first (nearest first, so
        // the terrain's early depth test rejects what they cover), then the terrain, then the rest of the world.
        {
            #[cfg(feature = "dev")]
            let mut marks: GpuMarks<'_> = self.gpu_times.as_mut();
            #[cfg(not(feature = "dev"))]
            let mut marks = GpuMarks::default();
            gpu_section(&mut marks, &mut frame.encoder, c"scene");
            let mut pass = super::state::begin_scene(
                &mut frame.encoder,
                &shadow_reads,
                self.hdr_view,
                gpu::Load::Clear([0.0, 0.0, 0.0, 1.0]),
                self.depth_view,
                gpu::Load::Clear(self.terrain_frame.depth_clear()),
            );
            gpu_section_pass(&mut marks, &mut pass, c"world");
            self.world_frame.record(
                &mut pass,
                &self.world_pipelines,
                &self.meshes,
                super::world::WorldPart::Opaque,
                &mut marks,
            );
            gpu_section_pass(&mut marks, &mut pass, c"terrain");
            self.terrain_frame.record(&mut pass);
            gpu_section_pass(&mut marks, &mut pass, c"world_rest");
            self.world_frame.record(
                &mut pass,
                &self.world_pipelines,
                &self.meshes,
                super::world::WorldPart::Rest,
                &mut marks,
            );
        }
        // The passes after the opaques never write depth (they hold it as a read-only attachment), so the opaque
        // depth is sampled in place: the receiver reduction, SSAO, soft edges, fog and the glow blur read it.
        self.gpu_section(&mut frame.encoder, c"receiver");
        if scene.sun.is_some() {
            self.receiver_depth.record(
                &self.gfx,
                &mut frame.encoder,
                self.depth_view,
                self.width,
                self.height,
                view.uniform.world_position.truncate(),
            );
        } else {
            self.receiver_depth.invalidate();
        }
        self.post.record_ao(
            &self.gfx,
            &mut frame.encoder,
            self.depth_view,
            self.hdr_view,
            self.width,
            self.height,
            scene_effects,
            scene_addr,
            #[cfg(feature = "dev")]
            &mut self.gpu_times.as_mut(),
            #[cfg(not(feature = "dev"))]
            &mut GpuMarks::default(),
        );
        // The engine's RenderSceneGlow: blur the scene glow (the main view's depth hides covered texels). The blur
        // reads only the glow view and the opaque depth, so it runs before the overlay pass.
        self.gpu_section(&mut frame.encoder, c"glow_blur");
        for c in composites.iter().filter(|c| c.scene) {
            self.glow.blur(
                &self.gfx,
                &self.textures,
                c,
                Some(self.depth_view),
                &mut frame.encoder,
            );
        }
        // The blended drawers over the opaques, then fog and the scene glow's composite, in one pass over the HDR
        // frame, in draw order: depth loaded, tested, never written (a read-only attachment, so the soft draws and
        // the fog sample it in place); the water samples the reflection target. Fog blends over the scene first;
        // its draw also adds the first composite (the same result as two draws: the glow adds to the fogged
        // scene). Nothing here samples the HDR frame.
        let fog_on = scene_effects.fog_on();
        let overlay_any = fog_on
            || composites.iter().any(|c| c.scene)
            || !(self.decal_frame.is_empty()
                && self.water_frame.is_empty()
                && self.lava_frame.is_empty()
                && self.ripple_frame.is_empty()
                && self.envmap_frame.is_empty()
                && self.weather_frame.is_empty()
                && self.fx_frame.is_empty());
        if overlay_any {
            #[cfg(feature = "dev")]
            let mut marks: GpuMarks<'_> = self.gpu_times.as_mut();
            #[cfg(not(feature = "dev"))]
            let mut marks = GpuMarks::default();
            let reads = &mut self.overlay_reads;
            reads.clear();
            if !self.water_frame.is_empty() {
                reads.push(self.reflection_target.color);
            }
            if fog_on
                || self.fx_frame.depth_read().is_some()
                || self.weather_frame.depth_read().is_some()
            {
                reads.push(self.gfx.view_texture(self.depth_view));
            }
            for c in composites.iter().filter(|c| c.scene) {
                if let Some(source) = self.glow.source(&self.textures, c) {
                    reads.push(source.glow);
                    reads.push(source.blur);
                }
            }
            gpu_section(&mut marks, &mut frame.encoder, c"overlay");
            let mut pass = super::state::begin_overlay(
                &mut frame.encoder,
                reads,
                self.hdr_view,
                gpu::Load::Load,
                self.depth_view,
            );
            gpu_section_pass(&mut marks, &mut pass, c"decal");
            self.decal_frame
                .record(&mut pass, &self.decal_pipelines, &self.meshes);
            gpu_section_pass(&mut marks, &mut pass, c"water");
            self.water_frame.record(&mut pass, &self.water_pipelines);
            gpu_section_pass(&mut marks, &mut pass, c"lava");
            self.lava_frame
                .record(&mut pass, &self.lava_pipelines, &self.meshes);
            gpu_section_pass(&mut marks, &mut pass, c"ripple");
            self.ripple_frame.record(&mut pass, &self.ripple_pipelines);
            gpu_section_pass(&mut marks, &mut pass, c"envmap");
            self.envmap_frame
                .record(&mut pass, &self.envmap_pipelines, &self.meshes);
            gpu_section_pass(&mut marks, &mut pass, c"weather");
            self.weather_frame
                .record(&mut pass, &self.weather_pipelines, &self.meshes);
            gpu_section_pass(&mut marks, &mut pass, c"fx");
            self.fx_frame
                .record(&mut pass, &self.fx_pipelines, &self.meshes);
            gpu_section_pass(&mut marks, &mut pass, c"fog_glow");
            let mut fog_due = fog_on;
            for c in composites.iter().filter(|c| c.scene) {
                if fog_due && let Some(source) = self.glow.source(&self.textures, c) {
                    self.post.record_fog(
                        &self.gfx,
                        &mut pass,
                        self.depth_view,
                        scene_addr,
                        Some(&source),
                    );
                    fog_due = false;
                    continue;
                }
                self.glow
                    .record_composite(&self.gfx, &self.textures, c, &mut pass);
            }
            if fog_due {
                self.post
                    .record_fog(&self.gfx, &mut pass, self.depth_view, scene_addr, None);
            }
        }
        // The engine's pre-tonemap distortion (RenderPostObjects): the two style groups
        // refract frame copies and draw into the HDR frame before the tonemap.
        self.gpu_section(&mut frame.encoder, c"distort");
        self.distort.record(
            &self.gfx,
            &self.meshes,
            &self.textures,
            defaults,
            &view.uniform,
            main_addrs,
            &distort.draws,
            &distort.bones,
            distort_materials,
            fx_material_assets,
            buffer_assets,
            &mut frame.arena,
            &mut self.shader_buffers,
            self.default_bones,
            self.hdr,
            self.hdr_view,
            self.depth_view,
            &mut frame.encoder,
        );
        // The engine's post chain on the finished 8-bit frame (bloom → enhance → DoF → FXAA), before the UI: the
        // extractHot threshold and FXAA's gamma luma need it. The tonemap writes the chain's frame copy when the
        // chain runs.
        let post_frame = super::post::PostFrame {
            width: self.width,
            height: self.height,
            out_view: frame.view,
            depth_view: Some(self.depth_view),
            settings: post_settings,
            fxaa,
            hdr_view: self.hdr_view,
            hdr_lighting,
        };
        self.gpu_section(&mut frame.encoder, c"tonemap");
        self.post
            .record_tonemap(&self.gfx, &self.tonemap, &mut frame.encoder, &post_frame);
        self.post.record(
            &self.gfx,
            &mut frame.encoder,
            &mut frame.arena,
            &post_frame,
            #[cfg(feature = "dev")]
            &mut self.gpu_times.as_mut(),
            #[cfg(not(feature = "dev"))]
            &mut GpuMarks::default(),
        );
        self.gpu_section(&mut frame.encoder, c"ui");
        self.ui_frame
            .prepare(&mut frame.arena, ui_quads, &self.textures);
        self.ui_frame.draw(
            &mut frame.encoder,
            frame.view,
            &self.ui_pipelines,
            &self.textures,
        );
        #[cfg(feature = "dev")]
        if let Some(t) = self.gpu_times.as_mut() {
            t.end(&mut frame.encoder);
        }
        #[cfg(not(feature = "dev"))]
        {
            self.surface.end_frame(frame);
            Some(())
        }
        #[cfg(feature = "dev")]
        {
            let size = self.gfx.texture_size(frame.texture);
            let (w, h) = (size.width, size.height);
            let bytes_per_row = w * 4;
            let buf = if !readback {
                None
            } else if !self
                .gfx
                .texture_usage(frame.texture)
                .contains(gpu::TextureUsages::COPY_SRC)
            {
                anvil_platform::error!(
                    "gfx screenshot: the swapchain image cannot be copied (no COPY_SRC)"
                );
                None
            } else {
                let buf = self.gfx.create_buffer(&gpu::BufferDescriptor {
                    label: Some("anvil_gfx_readback"),
                    size: u64::from(bytes_per_row) * u64::from(h),
                    usage: gpu::BufferUsages::COPY_DST | gpu::BufferUsages::MAP_READ,
                });
                frame
                    .encoder
                    .copy_texture_to_buffer(frame.texture, buf, bytes_per_row);
                Some(buf)
            };
            self.surface.end_frame(frame);
            let Some(buf) = buf else {
                return Some(None);
            };
            self.surface.wait_last_frame();
            let mut packed = Vec::with_capacity((w * h * 4) as usize);
            if let Some(mapped) = self.gfx.buffer_mapped(buf) {
                for row in mapped.chunks_exact(bytes_per_row as usize) {
                    packed.extend_from_slice(&row[..(w * 4) as usize]);
                }
            }
            self.gfx.destroy_buffer(buf);
            Some(Some((w, h, packed)))
        }
    }
}

#[cfg(feature = "dev")]
type FrameDone = Option<(u32, u32, Vec<u8>)>;
#[cfg(not(feature = "dev"))]
type FrameDone = ();

fn depth_target(gfx: &gpu::Device, width: u32, height: u32) -> (gpu::Texture, gpu::TextureView) {
    // The first world pass clears depth before any read. TEXTURE_BINDING: the receiver reduction, SSAO, DoF, the
    // soft FX / weather edges, fog and the glow blur sample it (the passes after the opaques hold it read-only).
    super::state::texture_undefined(
        gfx,
        "anvil_gfx_depth",
        width,
        height,
        gpu::TextureFormat::Depth32Float,
        gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING,
    )
}

/// The mesh rows [`collect_draws`] scans every frame: the [`DynamicRows`] (what moves or is skinned).
pub type WorldRow = (
    Entity,
    &'static Mesh3d,
    &'static GlobalTransform,
    &'static MeshMaterial3d<GdMaterial>,
    Option<&'static MeshTag>,
    Option<&'static Visibility>,
    Option<&'static InheritedVisibility>,
    Option<&'static SkinnedMesh>,
    Option<&'static RenderLayers>,
    Has<NoFrustumCulling>,
    Option<&'static Aabb>,
);
/// The rows [`WorldCollect`] caches: the [`StaticRows`] (never skinned).
pub type StaticWorldRow = (
    Entity,
    &'static Mesh3d,
    &'static GlobalTransform,
    &'static MeshMaterial3d<GdMaterial>,
    Option<&'static MeshTag>,
    Option<&'static Visibility>,
    Option<&'static InheritedVisibility>,
    Option<&'static RenderLayers>,
    Has<NoFrustumCulling>,
    Option<&'static Aabb>,
);
/// A [`StaticWorldRow`] as a query yields it.
type StaticRowItem<'a> = (
    Entity,
    &'a Mesh3d,
    &'a GlobalTransform,
    &'a MeshMaterial3d<GdMaterial>,
    Option<&'a MeshTag>,
    Option<&'a Visibility>,
    Option<&'a InheritedVisibility>,
    Option<&'a RenderLayers>,
    bool,
    Option<&'a Aabb>,
);
/// A cached static row whose draw may have changed: every [`StaticWorldRow`] component. A spawn shows here (an
/// inserted component is a changed one), a despawn in the row count. Invariant: the optional components are never
/// removed from a static row (a removal is no change).
/// Every component in the `Or` has the engine's summary tick (`HAS_SUMMARY_TICK`), so a table
/// without a change is skipped whole; one without it would have every static row tested every frame.
pub type StaticDrawChanges = (
    StaticRows,
    Or<(
        Changed<Mesh3d>,
        Changed<MeshMaterial3d<GdMaterial>>,
        Changed<GlobalTransform>,
        Changed<MeshTag>,
        Changed<Visibility>,
        Changed<InheritedVisibility>,
        Changed<RenderLayers>,
        Changed<Aabb>,
        Added<NoFrustumCulling>,
    )>,
);

/// Collect the scene's mesh draws + bone palettes. Runs after `PostUpdate`: `palette[j] = joint_world ×
/// inverse_bindpose[j]` maps a bind-space vertex straight to world; a skinned mesh without a complete palette is skipped.
///
/// The draws, and the `SkinFrame` skin draws with them, are in ascending entity order
/// (`shadow_cast::collect` binary-searches them). Skinned meshes of one skeleton (the parts of a
/// model) share one palette, owned by the first part's entity.
///
/// Only the [`DynamicRows`] are scanned (`meshes`). The static draws come from `scratch`'s cache, brought up to date
/// by [`WorldCollect::sync_statics`] this frame: their records are tested across the pool without ECS access and
/// merged with the dynamic draws by entity index.
#[cfg_attr(feature = "world-gpu-driven", allow(unused_variables))] // the static draws' tests are the GPU's
pub fn collect_draws<'a>(
    out: &mut Vec<WorldDraw>,
    scratch: &mut WorldCollect,
    meshes: &Query<WorldRow, DynamicRows>,
    skeletons: &'a super::palette::Skeletons,
    bindposes: &Assets<SkinnedMeshInverseBindposes>,
    gpu_meshes: &GpuMeshes,
    mesh_events: &[anvil_scene::assets::AssetEvent<Mesh>],
    main_frustum: Option<&Frustum>,
    reflection_frustum: Option<&Frustum>,
    keep_all_skins: bool,
) -> SkinFrame<'a> {
    let WorldCollect {
        found,
        order,
        merged,
        resolved,
        groups,
        #[cfg(not(feature = "world-gpu-driven"))]
        changed_meshes,
        statics,
    } = scratch;
    #[cfg(not(feature = "world-gpu-driven"))]
    let changed_meshes = {
        changed_meshes.clear();
        changed_meshes.extend(mesh_events.iter().map(|event| event.id()));
        statics.resolve_bounds(changed_meshes, gpu_meshes);
        &*changed_meshes
    };
    for list in found.iter_mut() {
        list.clear();
    }
    order.clear();
    merged.clear();
    out.clear();
    let pool = ComputeTaskPool::get_or_init(TaskPool::default);
    // The static draws' frustum tests: dense records, no ECS access.
    let StaticDraws {
        entities,
        draws: static_draws,
        cull,
        vis: static_vis,
        ..
    } = statics;
    let cull = &*cull;
    pool.par_chunks_mut(
        static_vis.as_mut_slice(),
        MIN_STATICS_PER_TASK,
        |start, part| {
            for (vis, c) in part.iter_mut().zip(&cull[start..]) {
                *vis = c.vis(main_frustum, reflection_frustum);
            }
        },
    );
    let (entities, static_draws, static_vis) = (&*entities, &*static_draws, &*static_vis);
    // Visibility and frustum culling are independent per entity: run them across the task pool,
    // then restore a stable order (entity index) so equal-distance transparent draws never flicker.
    meshes.par_iter().for_each(
        |(entity, mesh3d, gt, mat, tag, vis, ivis, skin, layers, no_frustum_culling, bounds)| {
            if !visible_on_main_layer(vis, ivis, layers) {
                return;
            }
            // The frustum results the drawers reuse (`WorldDraw::vis`); 0 where a drawer must test.
            let mut carried = 0;
            if skin.is_some()
                && !no_frustum_culling
                && let (Some(frustum), Some(bounds)) = (main_frustum, bounds)
            {
                let mut bounds = *bounds;
                bounds.half_extents += Vec3A::splat(1.0);
                let in_main = frustum.intersects_obb(&bounds, &gt.affine(), true, true);
                if !in_main && !keep_all_skins {
                    return;
                }
                // The reflected pass draws every skinned mesh.
                carried = VIS_TESTED | VIS_REFLECTED | if in_main { VIS_MAIN } else { 0 };
            }
            // With `world-gpu-driven` the window frame culls its opaque static draws on the GPU and the other
            // drawers test them in `WorldFrame::prepare`: nothing is carried for them.
            #[cfg(not(feature = "world-gpu-driven"))]
            if skin.is_none()
                && !no_frustum_culling
                && let Some(main) = main_frustum
                && (changed_meshes.is_empty() || !changed_meshes.contains(&mesh3d.0.id()))
                && let Some(mut bounds) = gpu_meshes.get(mesh3d.0.id()).and_then(|mesh| mesh.bounds)
            {
                bounds.half_extents += Vec3A::splat(1.0);
                let affine = gt.affine();
                let in_main = main.intersects_obb(&bounds, &affine, true, true);
                let in_reflected =
                    reflection_frustum.map(|f| f.intersects_obb(&bounds, &affine, true, true));
                if !in_main && in_reflected != Some(true) {
                    return;
                }
                // Without a reflected frustum the reflected pass (never drawn then) counts it visible.
                carried = VIS_TESTED
                    | if in_main { VIS_MAIN } else { 0 }
                    | if in_reflected != Some(false) {
                        VIS_REFLECTED
                    } else {
                        0
                    };
            }
            found.scope(|list| {
                list.push(Candidate {
                    entity,
                    mesh: mesh3d.0.id(),
                    material: mat.0.id(),
                    world_from_local: gt.affine(),
                    tag: tag.map(|t| t.value).unwrap_or(u32::MAX),
                    skin: skin.map_or(core::ptr::null(), core::ptr::from_ref),
                    group: NO_GROUP,
                    bounds: bounds.copied(),
                    no_frustum_culling,
                    vis: carried,
                })
            });
        },
    );
    // The candidates stay in their threads' lists; one palette per skeleton. Sorted are packed keys: entity index
    // << 32 (a live entity's is unique) | list << 24 | index in the list << 1 | skinned.
    groups.clear();
    let mut lists: [&[Candidate]; anvil_platform::thread::MAX_THREADS] =
        [&[]; anvil_platform::thread::MAX_THREADS];
    for (l, list) in found.iter_mut().enumerate() {
        debug_assert!(list.len() < 1 << 23);
        for (i, c) in list.iter_mut().enumerate() {
            // SAFETY: a row of `meshes`, set by this call's scan.
            if let Some(skin) = unsafe { c.skin.as_ref() } {
                c.group = groups.group(skin) as u32;
            }
            order.push(
                (u64::from(c.entity.index_u32()) << 32)
                    | ((l as u64) << 24)
                    | ((i as u64) << 1)
                    | u64::from(c.group != NO_GROUP),
            );
        }
        lists[l] = list;
    }
    let lists = &lists;
    let candidate =
        |key: u64| &lists[(key >> 24) as u8 as usize][(key as u32 as usize & 0xff_ffff) >> 1];
    order.unstable_sort();
    let mut built = Vec::new();
    // SAFETY: the skins grouped above are rows of `meshes`.
    unsafe { groups.palettes(skeletons, bindposes, &mut built) };
    resolved.clear();
    resolved.resize(groups.len(), None);
    let mut skins = SkinFrame::default();
    skins.palettes.reserve(groups.len());
    // The drawn static rows and the dynamic candidates, merged by entity index (a live entity is in one of the two).
    // The skinned draws take their skeleton's palette, in order; the parts of a skeleton without one go.
    merged.reserve(entities.len() + order.len());
    let mut s = 0;
    for &key in order.iter() {
        let index = (key >> 32) as u32;
        while let Some(e) = entities.get(s)
            && e.index_u32() < index
        {
            if static_vis[s] != DROPPED {
                merged.push(STATIC_KEY | s as u64);
            }
            s += 1;
        }
        if key & 1 != 0 {
            let c = candidate(key);
            let palette = match resolved[c.group as usize] {
                Some(palette) => palette,
                None => {
                    let Some(matrices) = built[c.group as usize].take() else {
                        continue;
                    };
                    let palette = skins.palettes.len();
                    skins.palettes.push(SkinPose { matrices });
                    resolved[c.group as usize] = Some(palette);
                    palette
                }
            };
            skins.draws.push(SkinDraw {
                draw: merged.len(),
                entity: c.entity,
                palette,
            });
        }
        merged.push(key & u64::from(u32::MAX));
    }
    for (i, &vis) in static_vis.iter().enumerate().skip(s) {
        if vis != DROPPED {
            merged.push(STATIC_KEY | i as u64);
        }
    }
    // The draws, gathered across the pool.
    let n = merged.len();
    out.reserve(n);
    let merged = &*merged;
    pool.par_chunks_mut(
        &mut out.spare_capacity_mut()[..n],
        MIN_DRAWS_PER_TASK,
        |start, part| {
            for (slot, &key) in part.iter_mut().zip(&merged[start..]) {
                slot.write(if key & STATIC_KEY != 0 {
                    let i = key as u32 as usize;
                    WorldDraw {
                        vis: static_vis[i],
                        ..static_draws[i].clone()
                    }
                } else {
                    let c = candidate(key);
                    WorldDraw {
                        mesh: c.mesh,
                        material: c.material,
                        world_from_local: Mat4::from(c.world_from_local),
                        tag: c.tag,
                        skinned: !c.skin.is_null(),
                        bounds: c.bounds,
                        no_frustum_culling: c.no_frustum_culling,
                        bones: None,
                        vis: c.vis,
                    }
                });
            }
        },
    );
    // SAFETY: the tasks wrote the first `n` slots of the cleared vector.
    unsafe { out.set_len(n) };
    skins
}

/// The fewest draws one task gathers.
const MIN_DRAWS_PER_TASK: usize = 512;
/// The fewest static rows one task tests.
const MIN_STATICS_PER_TASK: usize = 1024;

/// The scratch of [`collect_draws`] and its cache of the static draws, kept across frames.
///
/// The [`StaticRows`] (`shadow_cast`'s static scenery: `StaticTransform`, unskinned) are not scanned per frame:
/// their draws are kept ready in entity order with their culling inputs, and [`collect_draws`] only tests them.
/// [`Self::sync_statics`] patches each row the [`StaticDrawChanges`] filter reports (every component a draw reads)
/// in place, and rebuilds the cache when it is new, a session began, the row count changed (a spawn or despawn) or
/// a changed row is not cached (a spawn hidden by a despawn). A row's mesh's GPU bounds (its carried test's box)
/// are dropped while its mesh has a pending event and read again once the GPU mesh is in place: the GPU mesh table
/// changes only for a mesh in `collect_draws`' `mesh_events` (or from empty, at its first upload).
#[derive(Default)]
pub struct WorldCollect {
    found: anvil_platform::sync::PerThread<Vec<Candidate>>,
    /// The dynamic candidates' sort keys: entity index << 32 | list << 24 | index in the list << 1 | skinned.
    order: Vec<u64>,
    /// The frame's draws in output order: [`STATIC_KEY`] | a static row, else the low half of a key of `order`.
    merged: Vec<u64>,
    /// Per skin group: its palette's index in the frame's `SkinFrame`, once resolved.
    resolved: Vec<Option<usize>>,
    groups: SkinGroups,
    /// The meshes with a pending event (`collect_draws`' `mesh_events`).
    #[cfg(not(feature = "world-gpu-driven"))]
    changed_meshes: anvil_platform::collections::HashSet<AssetId<Mesh>>,
    statics: StaticDraws,
}

impl WorldCollect {
    /// Brings the cached static draws in line with their rows ([`WorldCollect`]). Runs every frame before any
    /// early-out, so no change tick is missed.
    pub fn sync_statics(
        &mut self,
        rows: &Query<StaticWorldRow, StaticRows>,
        changes: &Query<StaticWorldRow, StaticDrawChanges>,
        new_session: bool,
    ) {
        let statics = &mut self.statics;
        if !statics.built
            || new_session
            || rows.iter().len() != statics.entities.len()
            || !changes.iter().all(|row| statics.patch(row))
        {
            statics.rebuild(rows);
        }
    }
}

const NO_GROUP: u32 = u32::MAX;
/// A key of [`WorldCollect::merged`] naming a static row (its index in the low half).
const STATIC_KEY: u64 = 1 << 32;
/// A static row's frame `vis` when it is not drawn.
const DROPPED: u8 = u8::MAX;
/// [`StaticCull::flags`]: visible on the main layer.
const SHOWN: u8 = 1;
/// Frustum culling applies (no `NoFrustumCulling`).
const CULLED: u8 = 2;
/// The GPU bounds were read since the mesh's last event.
const RESOLVED: u8 = 4;
/// With [`RESOLVED`]: the GPU mesh has bounds, in [`StaticCull::bounds`].
const BOUNDED: u8 = 8;

/// The cached draws of the [`StaticRows`], every row (hidden ones too), in ascending entity order.
#[derive(Default)]
struct StaticDraws {
    built: bool,
    entities: Vec<Entity>,
    /// Each row's draw, ready but for `vis`.
    draws: Vec<WorldDraw>,
    cull: Vec<StaticCull>,
    /// The frame's `vis` per row ([`DROPPED`]: not drawn).
    vis: Vec<u8>,
    /// The rows without [`RESOLVED`]: a row is listed iff its flag is clear.
    unresolved: Vec<u32>,
    /// Rebuild scratch: the rows per thread and their sort keys (entity index << 32 | list << 24 | index in it).
    scans: anvil_platform::sync::PerThread<Vec<(Entity, WorldDraw, StaticCull)>>,
    keys: Vec<u64>,
}

/// A static row's culling inputs.
#[derive(Clone, Copy)]
#[cfg_attr(feature = "world-gpu-driven", allow(dead_code))] // the GPU tests the static draws
struct StaticCull {
    world_from_local: Affine3A,
    /// The mesh's GPU bounds grown by 1 m, as the dynamic draws' test ([`BOUNDED`]).
    bounds: Aabb,
    mesh: AssetId<Mesh>,
    flags: u8,
}

impl StaticCull {
    /// The row's frame `vis` ([`WorldDraw::vis`], [`DROPPED`]): `collect_draws`' test of an unskinned draw.
    #[inline]
    #[cfg_attr(feature = "world-gpu-driven", allow(unused_variables))] // the GPU tests the static draws
    fn vis(&self, main: Option<&Frustum>, reflection: Option<&Frustum>) -> u8 {
        if self.flags & SHOWN == 0 {
            return DROPPED;
        }
        #[cfg(not(feature = "world-gpu-driven"))]
        if self.flags & (CULLED | BOUNDED) == CULLED | BOUNDED
            && let Some(main) = main
        {
            let in_main = main.intersects_obb(&self.bounds, &self.world_from_local, true, true);
            let in_reflected = reflection
                .map(|f| f.intersects_obb(&self.bounds, &self.world_from_local, true, true));
            if !in_main && in_reflected != Some(true) {
                return DROPPED;
            }
            // Without a reflected frustum the reflected pass (never drawn then) counts it visible.
            return VIS_TESTED
                | if in_main { VIS_MAIN } else { 0 }
                | if in_reflected != Some(false) {
                    VIS_REFLECTED
                } else {
                    0
                };
        }
        0
    }
}

/// A static row's cached draw and culling inputs (bounds unresolved).
fn static_record(
    (entity, mesh3d, gt, mat, tag, vis, ivis, layers, no_frustum_culling, bounds): StaticRowItem<
        '_,
    >,
) -> (Entity, WorldDraw, StaticCull) {
    let world_from_local = gt.affine();
    let draw = WorldDraw {
        mesh: mesh3d.0.id(),
        material: mat.0.id(),
        world_from_local: Mat4::from(world_from_local),
        tag: tag.map(|t| t.value).unwrap_or(u32::MAX),
        skinned: false,
        bounds: bounds.copied(),
        no_frustum_culling,
        bones: None,
        vis: 0,
    };
    let flags = if visible_on_main_layer(vis, ivis, layers) {
        SHOWN
    } else {
        0
    } | if no_frustum_culling { 0 } else { CULLED };
    let cull = StaticCull {
        world_from_local,
        bounds: Aabb::default(),
        mesh: mesh3d.0.id(),
        flags,
    };
    (entity, draw, cull)
}

impl StaticDraws {
    #[cold]
    fn rebuild(&mut self, rows: &Query<StaticWorldRow, StaticRows>) {
        self.built = true;
        for list in self.scans.iter_mut() {
            list.clear();
        }
        let scans = &self.scans;
        rows.par_iter()
            .for_each(|row| scans.scope(|list| list.push(static_record(row))));
        let mut lists: [&[(Entity, WorldDraw, StaticCull)]; anvil_platform::thread::MAX_THREADS] =
            [&[]; anvil_platform::thread::MAX_THREADS];
        self.keys.clear();
        for (l, list) in self.scans.iter_mut().enumerate() {
            debug_assert!(list.len() < 1 << 24);
            for (i, (e, ..)) in list.iter().enumerate() {
                self.keys
                    .push((u64::from(e.index_u32()) << 32) | ((l as u64) << 24) | i as u64);
            }
            lists[l] = list;
        }
        self.keys.unstable_sort();
        self.entities.clear();
        self.draws.clear();
        self.cull.clear();
        for &key in &self.keys {
            let (e, draw, cull) = &lists[(key >> 24) as u8 as usize][key as usize & 0xff_ffff];
            self.entities.push(*e);
            self.draws.push(draw.clone());
            self.cull.push(*cull);
        }
        self.unresolved.clear();
        self.unresolved.extend(0..self.entities.len() as u32);
        self.vis.clear();
        self.vis.resize(self.entities.len(), 0);
        anvil_platform::debug!("world statics rebuilt: ", self.entities.len(), " rows");
    }

    /// Rewrites the cached row of `row` in place; false when the cache holds no such row.
    fn patch(&mut self, row: StaticRowItem<'_>) -> bool {
        let entity = row.0;
        let Ok(i) = self
            .entities
            .search_by_key(&entity.index_u32(), |e| e.index_u32())
        else {
            return false;
        };
        if self.entities[i] != entity {
            return false;
        }
        let (_, draw, mut cull) = static_record(row);
        let old = self.cull[i];
        if old.flags & RESOLVED != 0 {
            if old.mesh == cull.mesh {
                cull.flags |= old.flags & (RESOLVED | BOUNDED);
                cull.bounds = old.bounds;
            } else {
                self.unresolved.push(i as u32);
            }
        }
        self.draws[i] = draw;
        self.cull[i] = cull;
        true
    }

    /// Drops the GPU bounds of the rows whose mesh has a pending event (`changed`) and reads them for the unresolved
    /// rows whose GPU mesh is in place.
    #[cfg(not(feature = "world-gpu-driven"))]
    fn resolve_bounds(
        &mut self,
        changed: &anvil_platform::collections::HashSet<AssetId<Mesh>>,
        gpu_meshes: &GpuMeshes,
    ) {
        let Self {
            cull, unresolved, ..
        } = self;
        if !changed.is_empty() {
            for (i, c) in cull.iter_mut().enumerate() {
                if c.flags & RESOLVED != 0 && changed.contains(&c.mesh) {
                    c.flags &= !(RESOLVED | BOUNDED);
                    unresolved.push(i as u32);
                }
            }
        }
        unresolved.retain(|&i| {
            let c = &mut cull[i as usize];
            if !changed.is_empty() && changed.contains(&c.mesh) {
                return true;
            }
            let Some(gpu) = gpu_meshes.get(c.mesh) else {
                return true;
            };
            c.flags |= RESOLVED;
            if let Some(mut bounds) = gpu.bounds {
                bounds.half_extents += Vec3A::splat(1.0);
                c.bounds = bounds;
                c.flags |= BOUNDED;
            }
            false
        });
    }
}

struct Candidate {
    entity: Entity,
    mesh: AssetId<Mesh>,
    material: AssetId<GdMaterial>,
    world_from_local: Affine3A,
    tag: u32,
    /// The row's skin (null: a rigid mesh): valid during the [`collect_draws`] call that set it, read by it only.
    skin: *const SkinnedMesh,
    group: u32,
    bounds: Option<Aabb>,
    no_frustum_culling: bool,
    /// [`WorldDraw::vis`].
    vis: u8,
}
// SAFETY: `skin` is a shared reference's pointer, only read.
unsafe impl Send for Candidate {}
// SAFETY: as above.
unsafe impl Sync for Candidate {}

pub(super) fn visible_on_main_layer(
    vis: Option<&crate::prelude::Visibility>,
    inherited: Option<&anvil_scene::visibility::InheritedVisibility>,
    layers: Option<&anvil_scene::visibility::RenderLayers>,
) -> bool {
    !matches!(vis, Some(crate::prelude::Visibility::Hidden))
        && inherited.is_none_or(|v| v.get())
        && layers.is_none_or(|l| l.intersects(&anvil_scene::visibility::RenderLayers::default()))
}

pub fn collect_terrain_draws(
    meshes: &Query<(
        Entity,
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &anvil_gfx::material::MeshMaterial3d<crate::render::terrain::GdTerrainMaterial>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&anvil_scene::visibility::RenderLayers>,
    )>,
    out: &mut Vec<super::terrain::TerrainDraw>,
) {
    out.clear();
    for (_e, mesh3d, gt, mat, vis, inherited, layers) in meshes.iter() {
        if !visible_on_main_layer(vis, inherited, layers) {
            continue;
        }
        out.push(super::terrain::TerrainDraw {
            mesh: mesh3d.0.id(),
            material: mat.0.id(),
            world_from_local: gt.to_matrix(),
            blended: false,
        });
    }
}

/// Collect the scene's decal draws (DecalMaterial layer entities). The opacity rides in the
/// entity's `MeshTag` (`decal::alpha_tag`); base layers first, additive glow/selfillum last, each group in query
/// order. `late_draws` is scratch (the late layers until they are appended).
pub fn collect_decal_draws(
    meshes: &Query<(
        Entity,
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &anvil_gfx::material::MeshMaterial3d<crate::decal::DecalMaterial>,
        Option<&anvil_scene::mesh::MeshTag>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&anvil_scene::visibility::RenderLayers>,
    )>,
    materials: &Assets<crate::decal::DecalMaterial>,
    out: &mut Vec<super::decal::DecalDraw>,
    late_draws: &mut Vec<super::decal::DecalDraw>,
) {
    out.clear();
    late_draws.clear();
    for (_e, mesh3d, gt, mat, tag, vis, inherited, layers) in meshes.iter() {
        if !visible_on_main_layer(vis, inherited, layers) {
            continue;
        }
        let late = materials
            .get(mat.0.id())
            .is_some_and(|m| m.params.glow > 0.0 || m.params.unlit > 0.5);
        let draw = super::decal::DecalDraw {
            mesh: mesh3d.0.id(),
            material: mat.0.id(),
            world_from_local: gt.to_matrix(),
            tag: tag.map(|t| t.value).unwrap_or(0),
            late,
        };
        if late {
            late_draws.push(draw);
        } else {
            out.push(draw);
        }
    }
    out.append(late_draws);
}

pub fn collect_water_draws(
    meshes: &Query<(
        Entity,
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &anvil_gfx::material::MeshMaterial3d<crate::water::WaterMaterial>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&anvil_scene::visibility::RenderLayers>,
        Has<anvil_scene::visibility::NoFrustumCulling>,
    )>,
    out: &mut Vec<super::water::WaterDraw>,
) {
    out.clear();
    for (_e, mesh3d, gt, mat, vis, inherited, layers, no_frustum_culling) in meshes.iter() {
        if !visible_on_main_layer(vis, inherited, layers) {
            continue;
        }
        out.push(super::water::WaterDraw {
            mesh: mesh3d.0.id(),
            material: mat.0.id(),
            world_from_local: gt.to_matrix(),
            no_frustum_culling,
        });
    }
}

/// Collect the scene's FX draws (ParticleMaterial emitters), sorted by shader queue order then `ParticleMaterial::sort` /
/// `order`. Beams, lightning and trails are collected by the ribbon drawer. Soft effects sample the scene depth when
/// soft particles are enabled.
pub fn collect_fx_draws(
    meshes: &Query<(
        Entity,
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &anvil_gfx::material::MeshMaterial3d<crate::fx::render::ParticleMaterial>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&anvil_scene::visibility::RenderLayers>,
        Option<&anvil_scene::primitives::Aabb>,
    )>,
    materials: &Assets<crate::fx::render::ParticleMaterial>,
    soft_particles: bool,
    out: &mut Vec<super::fx::FxDraw>,
    scratch: &mut Vec<super::fx::FxDraw>,
) {
    out.clear();
    for (_e, mesh3d, gt, mat, vis, inherited, layers, aabb) in meshes.iter() {
        if !visible_on_main_layer(vis, inherited, layers) {
            continue;
        }
        let material = materials.get(mat.0.id());
        let particles = material.map(|m| m.particles.id());
        out.push(super::fx::FxDraw {
            mesh: mesh3d.0.id(),
            material: mat.0.id(),
            world_from_local: gt.to_matrix(),
            particles,
            soft: soft_particles && material.is_some_and(|m| m.soft),
            scroll: (0.0, 0.0),
            soft_distance: 1.0,
            bounds: aabb.filter(|_| particles.is_some()).copied(),
            queue: material.map_or((u32::MAX, u32::MAX), |m| (m.sort, m.order)),
        });
    }
    // (u32, u32) queue packed in a u64, hundreds of emitters a frame.
    out.radix_sort_by_key(scratch, |d| {
        (u64::from(d.queue.0) << 32) | u64::from(d.queue.1)
    });
}
