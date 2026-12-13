//! The gfx frame-graph driver: collects the game's meshes, materials, camera and env and renders a frame.
//!
//! Runs as a main-world system in `Last` (after `PostUpdate`); pass order is in the [`super`] module doc.

use alloc::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::{Affine3A, Mat4};
use anvil_scene::mesh::Mesh;
use anvil_scene::skin::{SkinnedMesh, SkinnedMeshInverseBindposes};
use anvil_scene::transform::GlobalTransform;

use super::glow::{CompositeDraw, SceneGlow};
use super::palette::SkinGroups;
use super::state::MaterialStamps;
use super::world::{
    SkinDraw, SkinFrame, SkinPose, VIS_MAIN, VIS_REFLECTED, VIS_TESTED, WorldDraw, WorldFrame,
    WorldPipelines,
};
use crate::model::SkinPalette;
use crate::render::material::GdMaterial;
use anvil_gfx::buffer::ShaderBufferFrame;
use anvil_gfx::gpu;
use anvil_gfx::mesh::GpuMeshes;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{GfxView, Globals, ViewAddrs};

/// GPU timestamp marks a sub-drawer writes between its passes (dev `GD_GPU_TIMES`); nothing without `dev`.
#[cfg(feature = "dev")]
pub type GpuMarks<'a> = Option<&'a mut anvil_gfx::gputime::GpuTimes>;
#[cfg(not(feature = "dev"))]
pub type GpuMarks<'a> = core::marker::PhantomData<&'a ()>;

/// [`gpu_mark`] inside a render pass.
#[inline]
fn gpu_mark_pass(_marks: &mut GpuMarks<'_>, _pass: &mut gpu::RenderPass<'_>, _label: &'static str) {
    #[cfg(feature = "dev")]
    if let Some(t) = _marks.as_deref_mut() {
        t.mark_pass(_pass, _label);
    }
}

/// Writes the `label` mark when GPU times are on.
#[inline]
pub fn gpu_mark(
    _marks: &mut GpuMarks<'_>,
    _encoder: &mut gpu::CommandEncoder,
    _label: &'static str,
) {
    #[cfg(feature = "dev")]
    if let Some(t) = _marks.as_deref_mut() {
        t.mark(_encoder, _label);
    }
}

#[derive(Resource)]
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

impl GfxRenderer {
    pub fn new(
        gfx: gpu::Device,
        surface: gpu::Surface,
        width: u32,
        height: u32,
    ) -> Result<Self, alloc::string::String> {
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
            contents: bytemuck::bytes_of(&anvil_gfx::view::bone_of(Mat4::IDENTITY)),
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
    pub fn frame_timing(&mut self) -> (Option<f32>, core::time::Duration) {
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
    }

    #[inline]
    fn gpu_mark(&mut self, _encoder: &mut gpu::CommandEncoder, _label: &'static str) {
        #[cfg(feature = "dev")]
        if let Some(t) = self.gpu_times.as_mut() {
            t.mark(_encoder, _label);
        }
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
                            bytemuck::cast_slice(&values),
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
                bytemuck::cast_slice(&offsets.writes.values[start..end]),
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
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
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
            scene,
            &self.world_frame.palettes,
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
        self.record_water_noise(
            water_draws,
            water_material_assets,
            buffer_assets,
            &mut frame.encoder,
            &mut frame.arena,
        );
        self.gpu_mark(&mut frame.encoder, "noise");
        // The shadow maps first: the receivers below sample the textures this pass fills.
        self.shadow_caster.draw(&mut frame.encoder, &self.meshes);
        self.gpu_mark(&mut frame.encoder, "shadow");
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
                    &self.meshes,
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
        self.gpu_mark(&mut frame.encoder, "reflect");
        self.reflection_plane = if reflection_due && reflection_view.is_none() {
            None
        } else {
            reflection
        };
        self.rendered_frames = self.rendered_frames.wrapping_add(1);
        // The offscreen views (dolls, portraits) first: the UI pass samples their targets.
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
        self.gpu_mark(&mut frame.encoder, "offscreen");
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
        self.gpu_mark(&mut frame.encoder, "glow_portrait");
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
        self.gpu_mark(&mut frame.encoder, "glow_scene");
        // The window frame's opaque draws are culled and batched on the GPU before the pass that draws them.
        #[cfg(feature = "world-gpu-driven")]
        {
            self.world_frame
                .cull(&mut frame.encoder, &self.world_pipelines);
            self.gpu_mark(&mut frame.encoder, "cull");
        }
        // One pass over the float HDR frame (lit values exceed 1; the UNORM swapchain would clamp them to white)
        // and its depth, which nothing reads between the parts: the world's opaque meshes first (nearest first, so
        // the terrain's early depth test rejects what they cover), then the terrain, then the rest of the world.
        {
            #[cfg(feature = "dev")]
            let mut marks: GpuMarks<'_> = self.gpu_times.as_mut();
            #[cfg(not(feature = "dev"))]
            let mut marks = GpuMarks::default();
            let mut pass = super::state::begin_scene(
                &mut frame.encoder,
                &shadow_reads,
                self.hdr_view,
                gpu::Load::Clear([0.0, 0.0, 0.0, 1.0]),
                self.depth_view,
                gpu::Load::Clear(self.terrain_frame.depth_clear()),
            );
            self.world_frame.record(
                &mut pass,
                &self.world_pipelines,
                &self.meshes,
                super::world::WorldPart::Opaque,
                &mut marks,
            );
            gpu_mark_pass(&mut marks, &mut pass, "world");
            self.terrain_frame.record(&mut pass, &self.meshes);
            gpu_mark_pass(&mut marks, &mut pass, "terrain");
            self.world_frame.record(
                &mut pass,
                &self.world_pipelines,
                &self.meshes,
                super::world::WorldPart::Rest,
                &mut marks,
            );
            gpu_mark_pass(&mut marks, &mut pass, "world_rest");
        }
        // The passes after the opaques never write depth (they hold it as a read-only attachment), so the opaque
        // depth is sampled in place: the receiver reduction, SSAO, soft edges, fog and the glow blur read it.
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
        self.gpu_mark(&mut frame.encoder, "receiver");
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
        self.gpu_mark(&mut frame.encoder, "ao");
        // The engine's RenderSceneGlow: blur the scene glow (the main view's depth hides covered texels). The blur
        // reads only the glow view and the opaque depth, so it runs before the overlay pass.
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
            let mut pass = super::state::begin_overlay(
                &mut frame.encoder,
                reads,
                self.hdr_view,
                gpu::Load::Load,
                self.depth_view,
            );
            self.decal_frame
                .record(&mut pass, &self.decal_pipelines, &self.meshes);
            gpu_mark_pass(&mut marks, &mut pass, "decal");
            self.water_frame
                .record(&mut pass, &self.water_pipelines, &self.meshes);
            gpu_mark_pass(&mut marks, &mut pass, "water");
            self.lava_frame
                .record(&mut pass, &self.lava_pipelines, &self.meshes);
            gpu_mark_pass(&mut marks, &mut pass, "lava");
            self.ripple_frame.record(&mut pass, &self.ripple_pipelines);
            gpu_mark_pass(&mut marks, &mut pass, "ripple");
            self.envmap_frame
                .record(&mut pass, &self.envmap_pipelines, &self.meshes);
            gpu_mark_pass(&mut marks, &mut pass, "envmap");
            self.weather_frame
                .record(&mut pass, &self.weather_pipelines, &self.meshes);
            gpu_mark_pass(&mut marks, &mut pass, "weather");
            self.fx_frame
                .record(&mut pass, &self.fx_pipelines, &self.meshes);
            gpu_mark_pass(&mut marks, &mut pass, "fx");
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
            gpu_mark_pass(&mut marks, &mut pass, "fog_glow");
        }
        // The engine's pre-tonemap distortion (RenderPostObjects): the two style groups
        // refract frame copies and draw into the HDR frame before the tonemap.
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
        self.gpu_mark(&mut frame.encoder, "distort");
        // The engine's post chain on the finished 8-bit frame (bloom → enhance → DoF → FXAA), before the UI: the
        // extractHot threshold and FXAA's gamma luma need it. The tonemap writes the chain's frame copy when the
        // chain runs.
        let post_frame = super::post::PostFrame {
            out_texture: frame.texture,
            out_view: frame.view,
            depth_view: Some(self.depth_view),
            settings: post_settings,
            fxaa,
            hdr_view: self.hdr_view,
            hdr_lighting,
        };
        self.post
            .record_tonemap(&self.gfx, &self.tonemap, &mut frame.encoder, &post_frame);
        self.gpu_mark(&mut frame.encoder, "tonemap");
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
        self.gpu_mark(&mut frame.encoder, "post");
        self.ui_frame
            .prepare(&mut frame.arena, ui_quads, &self.textures);
        self.ui_frame.draw(
            &mut frame.encoder,
            frame.view,
            &self.ui_pipelines,
            &self.textures,
        );
        self.gpu_mark(&mut frame.encoder, "ui");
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
                log::error!("gfx screenshot: the swapchain image cannot be copied (no COPY_SRC)");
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

/// Collect the scene's mesh draws + bone palettes. Runs after `PostUpdate`: palette[j] = joint_world ×
/// inverse_bindpose[j] maps a bind-space vertex straight to world; a skinned mesh without a complete palette is skipped.
///
/// The draws, and the `SkinFrame` skin draws with them, are in ascending entity order
/// (`shadow_cast::collect` binary-searches them). Skinned meshes of one skeleton (the parts of a
/// model) share one palette, owned by the first part's entity.
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // engine system params / bundled query tuples
#[cfg_attr(feature = "world-gpu-driven", allow(unused_variables))] // the static draws' tests are the GPU's
pub fn collect_draws<'a>(
    out: &mut Vec<WorldDraw>,
    scratch: &mut WorldCollect,
    meshes: &Query<(
        Entity,
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &anvil_gfx::material::MeshMaterial3d<GdMaterial>,
        Option<&anvil_scene::mesh::MeshTag>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&SkinnedMesh>,
        Option<&anvil_scene::visibility::RenderLayers>,
        Has<anvil_scene::visibility::NoFrustumCulling>,
        Option<&anvil_scene::primitives::Aabb>,
    )>,
    joints: &Query<&GlobalTransform>,
    palettes: &'a Query<&SkinPalette>,
    bindposes: &Assets<SkinnedMeshInverseBindposes>,
    gpu_meshes: &GpuMeshes,
    mesh_events: &[anvil_scene::assets::AssetEvent<Mesh>],
    main_frustum: Option<&anvil_scene::primitives::Frustum>,
    reflection_frustum: Option<&anvil_scene::primitives::Frustum>,
    keep_all_skins: bool,
) -> SkinFrame<'a> {
    #[cfg(not(feature = "world-gpu-driven"))]
    let mut changed_meshes = anvil_platform::collections::HashSet::default();
    #[cfg(not(feature = "world-gpu-driven"))]
    for event in mesh_events {
        changed_meshes.insert(event.id());
    }
    // Visibility and frustum culling are independent per entity: run them across the task pool,
    // then restore a stable order (entity index) so equal-distance transparent draws never flicker.
    let WorldCollect {
        found,
        candidates,
        order,
        resolved,
        groups,
    } = scratch;
    candidates.clear();
    order.clear();
    out.clear();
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
                bounds.half_extents += anvil_scene::math::Vec3A::splat(1.0);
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
                bounds.half_extents += anvil_scene::math::Vec3A::splat(1.0);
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
            found.scope(|out| {
                out.push(Candidate {
                    entity,
                    mesh: mesh3d.0.id(),
                    material: mat.0.id(),
                    world_from_local: gt.affine(),
                    tag: tag.map(|t| t.value).unwrap_or(u32::MAX),
                    skinned: skin.is_some(),
                    group: NO_GROUP,
                    bounds: bounds.copied(),
                    no_frustum_culling,
                    vis: carried,
                })
            });
        },
    );
    for v in found.iter_mut() {
        candidates.append(v);
    }
    // Sort packed (entity index, candidate) keys (a live entity's index is unique); the candidates stay put.
    order.extend(
        candidates
            .iter()
            .enumerate()
            .map(|(i, c)| (u64::from(c.entity.index_u32()) << 32) | i as u64),
    );
    order.sort_unstable();
    // One palette per skeleton.
    groups.clear();
    for &key in order.iter() {
        let c = &mut candidates[key as u32 as usize];
        if c.skinned
            && let Ok(item) = meshes.get(c.entity)
            && let Some(skin) = item.7
        {
            c.group = groups.group(c.entity, skin) as u32;
        }
    }
    let mut built = groups.palettes(
        |e| meshes.get(e).unwrap().7.unwrap(),
        palettes,
        joints,
        bindposes,
    );
    resolved.clear();
    resolved.resize(groups.len(), None);
    let mut skins = SkinFrame::default();
    skins.palettes.reserve(groups.len());
    out.reserve(order.len());
    for &key in order.iter() {
        let c = &candidates[key as u32 as usize];
        let palette = match c.group {
            NO_GROUP => None,
            g => match resolved[g as usize] {
                Some(palette) => Some(palette),
                None => {
                    let Some(matrices) = built[g as usize].take() else {
                        continue;
                    };
                    let palette = skins.palettes.len();
                    skins.palettes.push(SkinPose {
                        owner: c.entity,
                        matrices,
                    });
                    resolved[g as usize] = Some(palette);
                    Some(palette)
                }
            },
        };
        let draw = out.len();
        out.push(WorldDraw {
            mesh: c.mesh,
            material: c.material,
            world_from_local: Mat4::from(c.world_from_local),
            tag: c.tag,
            skinned: c.skinned,
            bounds: c.bounds,
            no_frustum_culling: c.no_frustum_culling,
            bones: None,
            vis: c.vis,
        });
        if let Some(palette) = palette {
            skins.draws.push(SkinDraw {
                draw,
                entity: c.entity,
                palette,
            });
        }
    }
    skins
}

/// The scratch of [`collect_draws`], kept across frames.
#[derive(Default)]
pub struct WorldCollect {
    found: anvil_platform::sync::PerThread<Vec<Candidate>>,
    candidates: Vec<Candidate>,
    /// The candidates' sort keys: entity index << 32 | candidate index.
    order: Vec<u64>,
    /// Per skin group: its palette's index in the frame's `SkinFrame`, once resolved.
    resolved: Vec<Option<usize>>,
    groups: SkinGroups,
}

const NO_GROUP: u32 = u32::MAX;

struct Candidate {
    entity: Entity,
    mesh: AssetId<Mesh>,
    material: AssetId<GdMaterial>,
    world_from_local: Affine3A,
    tag: u32,
    skinned: bool,
    group: u32,
    bounds: Option<anvil_scene::primitives::Aabb>,
    no_frustum_culling: bool,
    /// [`WorldDraw::vis`].
    vis: u8,
}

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
/// entity's `MeshTag` (`decal::alpha_tag`); base layers first, additive glow/selfillum last.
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
) {
    out.clear();
    // Two walks of the query (the base layers, then the late ones) keep each group in query order without a sort.
    for late_pass in [false, true] {
        for (_e, mesh3d, gt, mat, tag, vis, inherited, layers) in meshes.iter() {
            let late = materials
                .get(mat.0.id())
                .is_some_and(|m| m.params.glow > 0.0 || m.params.unlit > 0.5);
            if late != late_pass || !visible_on_main_layer(vis, inherited, layers) {
                continue;
            }
            out.push(super::decal::DecalDraw {
                mesh: mesh3d.0.id(),
                material: mat.0.id(),
                world_from_local: gt.to_matrix(),
                tag: tag.map(|t| t.value).unwrap_or(0),
                late,
            });
        }
    }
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
    out.sort_by_key(|d| d.queue);
}
