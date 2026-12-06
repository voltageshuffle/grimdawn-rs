//! The scene glow on the gfx layer (the engine reference in `crate::render::post`'s glow
//! section): the glow view (layer 6, half the window size, exposure-marked —
//! `gd_world`'s emissive-only branch), its separable 8-tap blur into the composite's
//! half-size target (`sync_glow_blur`'s `GlowComposite::blurred` image), and the composite
//! fullscreen triangle added One / One over the finished scene (`RenderSceneGlow`, after
//! the transparent passes, before the distortion).
//!
//! The CPU side spawns the glow camera + composite (`render::post::setup_glow`, gated by `gate_glow`); this module
//! collects them from the main world like `gfx::offscreen` does the dolls, reusing the world / decal / FX drawers.
//! The portrait glow (layer 25) runs through `gfx::offscreen` + this module's blur/composite.
//!
//! PORT: the scene glow view draws only the models that glow (`sync_glow_layers`), so the
//! blur's vertical pass drops each glow texel the main view's depth covers (`shown_glow`
//! in `gd_glow_blur.slang`); it reads the driver's scene-depth copy (the opaque passes'
//! depth — the engine's G-buffer depth). The outline mask rides the glow target's alpha.

use alloc::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_gfx::gpu;
use anvil_gfx::material::MeshMaterial3d;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::camera::{Camera, Exposure, RenderTarget};
use anvil_scene::image::Image;
use anvil_scene::math::Vec4;
use anvil_scene::transform::GlobalTransform;
use anvil_scene::visibility::RenderLayers;

use super::decal::{DecalDraw, DecalFrame, DecalPipelines};
use super::fx::{FxDraw, FxFrame, FxPipelines};
use super::palette::palette_of;
use super::world::{DrawPalette, WorldDraw, WorldFrame, WorldPipelines};
use crate::fx::render::ParticleMaterial;
use crate::model::SkinPalette;
use crate::render::material::GdMaterial;
use crate::render::post::{GLOW_LAYER, GlowComposite};
use anvil_gfx::device::GfxDevice;
use anvil_gfx::mesh::GpuMeshes;
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{ColorGradingUniform, GfxView, Globals, ViewAddrs};

/// The glow camera's exposure marker (`Exposure { ev100: 0 }`: exp2(0)/1.2 ≈ 0.83): the
/// shaders' emissive-only branch keys on `view.exposure > 0.1`.
pub const GLOW_EXPOSURE: f32 = 1.0 / 1.2;

pub struct SceneGlow<'a> {
    pub target: AssetId<Image>,
    pub view: GfxView,
    pub draws: Vec<WorldDraw>,
    pub skins: Vec<DrawPalette<'a>>,
    pub decals: Vec<DecalDraw>,
    pub fx: Vec<FxDraw>,
}

/// Collect the scene glow view (the layer-6 camera spawned by `setup_glow`); `None` when no glow camera is active.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn collect<'a>(
    cams: &Query<(
        Entity,
        &Camera,
        &RenderTarget,
        &GlobalTransform,
        &anvil_scene::camera::Projection,
        Option<&anvil_gfx::grading::ColorGrading>,
        Option<&RenderLayers>,
        Option<&Exposure>,
    )>,
    meshes: &Query<(
        Entity,
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &MeshMaterial3d<GdMaterial>,
        Option<&anvil_scene::mesh::MeshTag>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&RenderLayers>,
        Option<&anvil_scene::skin::SkinnedMesh>,
    )>,
    decal_meshes: &Query<(
        Entity,
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &MeshMaterial3d<crate::decal::DecalMaterial>,
        Option<&anvil_scene::mesh::MeshTag>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&RenderLayers>,
    )>,
    fx_meshes: &Query<(
        Entity,
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &MeshMaterial3d<ParticleMaterial>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&RenderLayers>,
    )>,
    joints: &Query<&GlobalTransform>,
    palettes: &'a Query<&SkinPalette>,
    bindposes: &Assets<anvil_scene::skin::SkinnedMeshInverseBindposes>,
    fx_materials: &Assets<ParticleMaterial>,
    decal_materials: &Assets<crate::decal::DecalMaterial>,
    images: &Assets<Image>,
    frame_count: u32,
) -> Option<SceneGlow<'a>> {
    let layer = RenderLayers::layer(GLOW_LAYER);
    let mut found = None;
    for item in cams.iter() {
        let (_, cam, _, _, _, _, layers, exposure) = &item;
        if cam.is_active
            && layers.is_some_and(|l| l.intersects(&layer))
            && exposure.is_some_and(|e| e.exposure() > 0.1)
        {
            found = Some(item);
            break;
        }
    }
    let (_, _, rt, gt, proj, _, _, _) = found?;
    let RenderTarget::Image(target) = rt else {
        return None;
    };
    let img = images.get(target)?;
    let size = img.size();
    if size.x == 0 || size.y == 0 {
        return None;
    }
    let view = GfxView::new(
        gt.to_matrix(),
        proj.get_clip_from_view(),
        Vec4::new(0.0, 0.0, size.x as f32, size.y as f32),
        GLOW_EXPOSURE,
        ColorGradingUniform::default(),
        frame_count,
    );
    let mut out = SceneGlow {
        target: target.id(),
        view,
        draws: Vec::new(),
        skins: Vec::new(),
        decals: Vec::new(),
        fx: Vec::new(),
    };
    let visible = |vis: Option<&crate::prelude::Visibility>,
                   ivis: Option<&anvil_scene::visibility::InheritedVisibility>| {
        !matches!(vis, Some(crate::prelude::Visibility::Hidden)) && ivis.is_none_or(|v| v.get())
    };
    for (entity, mesh3d, gt, mat, tag, vis, ivis, layers, skin) in meshes.iter() {
        if !visible(vis, ivis) || !layers.is_some_and(|l| l.intersects(&layer)) {
            continue;
        }
        let palette = skin.and_then(|s| palette_of(s, palettes, joints, bindposes));
        if skin.is_some() && palette.is_none() {
            continue;
        }
        let idx = out.draws.len();
        out.draws.push(WorldDraw {
            mesh: mesh3d.0.id(),
            material: mat.0.id(),
            world_from_local: gt.to_matrix(),
            tag: tag.map(|t| t.value).unwrap_or(u32::MAX),
            skinned: skin.is_some(),
            bounds: None,
            no_frustum_culling: true,
            bones: None,
        });
        if let Some(p) = palette {
            out.skins.push((idx, entity, p));
        }
    }
    for (_e, mesh3d, gt, mat, tag, vis, ivis, layers) in decal_meshes.iter() {
        if !visible(vis, ivis) || !layers.is_some_and(|l| l.intersects(&layer)) {
            continue;
        }
        out.decals.push(DecalDraw {
            mesh: mesh3d.0.id(),
            material: mat.0.id(),
            world_from_local: gt.to_matrix(),
            tag: tag.map(|t| t.value).unwrap_or(0),
            late: decal_materials
                .get(mat.0.id())
                .is_some_and(|m| m.params.glow > 0.0 || m.params.unlit > 0.5),
        });
    }
    out.decals.sort_by_key(|d| d.late);
    for (_e, mesh3d, gt, mat, vis, ivis, layers) in fx_meshes.iter() {
        if !visible(vis, ivis) || !layers.is_some_and(|l| l.intersects(&layer)) {
            continue;
        }
        out.fx.push(FxDraw {
            mesh: mesh3d.0.id(),
            material: mat.0.id(),
            world_from_local: gt.to_matrix(),
            particles: fx_materials.get(mat.0.id()).map(|m| m.particles.id()),
            soft: false,
            scroll: (0.0, 0.0),
            soft_distance: 0.0,
            bounds: None,
            queue: fx_queue(fx_materials, mat.0.id()),
        });
    }
    out.fx.sort_by_key(|d| d.queue);
    Some(out)
}

pub(super) fn fx_queue(
    materials: &Assets<ParticleMaterial>,
    id: AssetId<ParticleMaterial>,
) -> (u32, u32) {
    materials
        .get(id)
        .map_or((u32::MAX, u32::MAX), |m| (m.sort, m.order))
}

/// One visible composite (`GlowComposite` entity): its glow target, half-size blur target
/// and parameters, plus the view that draws it — `scene` marks the main window's composite
/// (the driver draws it after the FX; the portrait's runs inside its offscreen view).
pub struct CompositeDraw {
    pub params: crate::render::post::GlowParams,
    pub glow: AssetId<Image>,
    pub blurred: AssetId<Image>,
    pub scene: bool,
}

/// Collect the visible composites (`extract_composite`): every `GlowComposite` mesh whose
/// inherited visibility is set and whose blur target exists (`sync_glow_blur`).
pub fn collect_composites(
    meshes: &Query<(
        &MeshMaterial3d<GlowComposite>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&RenderLayers>,
    )>,
    materials: &Assets<GlowComposite>,
    out: &mut Vec<CompositeDraw>,
) {
    let scene_layer = RenderLayers::layer(crate::render::post::COMPOSITE_LAYER);
    out.clear();
    for (mat, vis, ivis, layers) in meshes.iter() {
        if matches!(vis, Some(crate::prelude::Visibility::Hidden)) || ivis.is_some_and(|v| !v.get())
        {
            continue;
        }
        let Some(mat) = materials.get(&mat.0) else {
            continue;
        };
        let Some(blurred) = &mat.blurred else {
            continue;
        };
        out.push(CompositeDraw {
            params: mat.params,
            glow: mat.glow.id(),
            blurred: blurred.id(),
            scene: layers.is_some_and(|l| l.intersects(&scene_layer)),
        });
    }
}

/// The blur's parameters (`gd_glow_blur.slang`'s BlurParams; `render::post::GlowParams`
/// is plain data, not Pod — repacked as four vec4 rows).
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct BlurParams {
    pub(super) gains: Vec4,
    pub(super) outline: Vec4,
    pub(super) outline2: Vec4,
    pub(super) outline3: Vec4,
}

/// The push constants of `gd_glow_blur.slang`: the parameters inline, then the bindless
/// indices (`src_a` / `src_b` the sources, `glow_depth` / `scene_depth` for the occluded pass).
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct BlurPush {
    pub(super) params: BlurParams,
    pub(super) src_a: u32,
    pub(super) src_b: u32,
    pub(super) glow_depth: u32,
    pub(super) scene_depth: u32,
    pub(super) smp: u32,
    pub(super) _pad: [u32; 3],
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct CompositePush {
    pub(super) glow: u32,
    pub(super) blur: u32,
    pub(super) smp: u32,
    pub(super) _pad: u32,
}

impl From<crate::render::post::GlowParams> for BlurParams {
    fn from(p: crate::render::post::GlowParams) -> Self {
        Self {
            gains: p.gains,
            outline: p.outline,
            outline2: p.outline2,
            outline3: p.outline3,
        }
    }
}

#[derive(Default)]
pub struct GlowPass {
    world_pipelines: Option<WorldPipelines>,
    world_frame: WorldFrame,
    decal_pipelines: Option<DecalPipelines>,
    decal_frame: DecalFrame,
    fx_pipelines: Option<FxPipelines>,
    fx_frame: FxFrame,
    /// The world shader's shadow views, unused by the emissive-only branch: a null 1×1 depth array, for its
    /// bindless index.
    shadow_views: Option<super::shadow::ShadowViews>,
    glow_depth: Option<GlowDepth>,
    blurs: HashMap<AssetId<Image>, BlurTargets>,
    blur_pipelines: Option<BlurPipelines>,
    composites: HashMap<gpu::TextureFormat, gpu::RenderPipeline>,
}

struct GlowDepth {
    width: u32,
    height: u32,
    view: gpu::TextureView,
}
/// The blur's two w × h/2 vertical temporaries (scene glow, decoded outline).
struct BlurTargets {
    width: u32,
    height: u32,
    glow_v: gpu::TextureView,
    outline_v: gpu::TextureView,
}

struct BlurPipelines {
    blur_v: gpu::RenderPipeline,
    blur_v_occluded: gpu::RenderPipeline,
    blur_h: gpu::RenderPipeline,
}

impl GlowPass {
    /// Render the scene glow view into its target (before the window passes). The target
    /// starts transparent (the outline mask empty), depth cleared as the view's projection.
    #[allow(clippy::too_many_arguments)]
    pub fn render_view(
        &mut self,
        gfx: &GfxDevice,
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        env: u64,
        default_bones: &gpu::Buffer,
        grass_buffer: &gpu::Buffer,
        shadow: u64,
        glow: &mut SceneGlow,
        time: f32,
        frame_count: u32,
        material_assets: &Assets<GdMaterial>,
        decal_material_assets: &Assets<crate::decal::DecalMaterial>,
        fx_material_assets: &Assets<ParticleMaterial>,
        buffer_assets: &Assets<anvil_gfx::buffer::ShaderBuffer>,
        arena: &mut gpu::FrameArena,
        shader_buffers: &mut anvil_gfx::buffer::ShaderBufferFrame,
        encoder: &mut gpu::CommandEncoder,
    ) {
        let Some(target) = textures.get(glow.target) else {
            return;
        };
        let format = target.format;
        let (w, h) = (target.size.width.max(1), target.size.height.max(1));
        if self.world_pipelines.is_none() {
            self.world_pipelines = Some(WorldPipelines::default());
            self.decal_pipelines =
                DecalPipelines::new(gfx, format, gpu::TextureFormat::Depth32Float).ok();
            self.fx_pipelines =
                FxPipelines::new(gfx, format, gpu::TextureFormat::Depth32Float).ok();
            self.shadow_views = Some(super::shadow::ShadowViews::null(gfx));
        }
        if self
            .glow_depth
            .as_ref()
            .is_none_or(|d| d.width != w || d.height != h)
        {
            let depth = gfx.device.create_texture(&gpu::TextureDescriptor {
                label: Some("anvil_gfx_glow_depth"),
                size: gpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                format: gpu::TextureFormat::Depth32Float,
                usage: gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING,
            });
            let view = depth.create_view(&gpu::TextureViewDescriptor::default());
            self.glow_depth = Some(GlowDepth {
                width: w,
                height: h,
                view,
            });
        }
        let depth_view = &self.glow_depth.as_ref().expect("just built").view;
        super::world::upload_draw_palettes(arena, &mut glow.draws, &glow.skins);
        let addrs = ViewAddrs::push(arena, &glow.view.uniform, &Globals::new(time, frame_count));
        let world_pipelines = self.world_pipelines.as_mut().expect("just built");
        let shadow_views = self.shadow_views.as_ref().expect("just built");
        self.world_frame.prepare(
            gfx,
            world_pipelines,
            arena,
            addrs,
            format,
            gpu::TextureFormat::Depth32Float,
            &glow.view.uniform,
            &glow.draws,
            meshes,
            textures,
            material_assets,
            env,
            default_bones,
            shadow,
            shadow_views,
            grass_buffer,
        );
        if self.decal_pipelines.is_some() {
            self.decal_frame.prepare(
                gfx,
                arena,
                addrs,
                &glow.view.uniform,
                &glow.decals,
                meshes,
                textures,
                decal_material_assets,
                env,
                default_bones,
            );
        }
        let fx_ready = !glow.fx.is_empty() && self.fx_pipelines.is_some();
        if fx_ready {
            self.fx_frame.prepare(
                gfx,
                self.fx_pipelines.as_mut().expect("checked"),
                format,
                gpu::TextureFormat::Depth32Float,
                addrs,
                &glow.view.uniform,
                &glow.fx,
                meshes,
                textures,
                fx_material_assets,
                buffer_assets,
                shader_buffers,
                arena,
                None,
            );
        }
        let depth_clear = if glow.view.uniform.clip_from_view.z_axis.z == 0.0 {
            0.0
        } else {
            1.0
        };
        {
            let _ = encoder.begin_rendering(&gpu::Rendering {
                reads: &[],
                colors: &[gpu::Attachment {
                    view: &target.view,
                    load: gpu::Load::Clear([0.0; 4]),
                    store: true,
                }],
                depth: Some(gpu::DepthAttachment {
                    view: depth_view,
                    load: gpu::Load::Clear(depth_clear),
                    store: true,
                    read_only: false,
                }),
            });
        }
        self.world_frame.draw(
            encoder,
            &target.view,
            depth_view,
            world_pipelines,
            meshes,
            gpu::Load::Load,
            gpu::Load::Load,
            super::world::WorldPart::All,
        );
        if let Some(p) = &self.decal_pipelines {
            self.decal_frame.draw(
                encoder,
                &target.view,
                depth_view,
                p,
                meshes,
                gpu::Load::Load,
            );
        }
        if fx_ready {
            self.fx_frame.draw(
                encoder,
                &target.view,
                depth_view,
                self.fx_pipelines.as_ref().expect("checked"),
                meshes,
                gpu::Load::Load,
            );
        }
    }

    /// Blur one composite's glow target into its half-size result. `scene_depth` (the scene glow): it and the
    /// glow view's own depth drop the texels the scene hides; `None` (a portrait) blurs everything.
    #[allow(clippy::too_many_arguments)]
    pub fn blur(
        &mut self,
        gfx: &GfxDevice,
        textures: &GpuTextures,
        composite: &CompositeDraw,
        scene_depth: Option<&gpu::TextureView>,
        encoder: &mut gpu::CommandEncoder,
    ) {
        let (Some(src), Some(out)) = (
            textures.get(composite.glow),
            textures.get(composite.blurred),
        ) else {
            return;
        };
        if self.blur_pipelines.is_none() {
            let Ok(p) = BlurPipelines::new(gfx, out.format) else {
                return;
            };
            self.blur_pipelines = Some(p);
        }
        let p = self.blur_pipelines.as_ref().expect("just built");
        let (w, h) = (src.size.width.max(1), src.size.height.max(1));
        let vh = h.div_ceil(2);
        let targets = match self.blurs.get_mut(&composite.glow) {
            Some(t) if t.width == w && t.height == h => t,
            slot => {
                let make = || {
                    let tex = gfx.device.create_texture(&gpu::TextureDescriptor {
                        label: Some("anvil_gfx_glow_blur_v"),
                        size: gpu::Extent3d {
                            width: w,
                            height: vh,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        format: out.format,
                        usage: gpu::TextureUsages::RENDER_ATTACHMENT
                            | gpu::TextureUsages::TEXTURE_BINDING,
                    });
                    tex.create_view(&gpu::TextureViewDescriptor::default())
                };
                let t = BlurTargets {
                    width: w,
                    height: h,
                    glow_v: make(),
                    outline_v: make(),
                };
                match slot {
                    Some(old) => *old = t,
                    None => {
                        self.blurs.insert(composite.glow, t);
                    }
                }
                self.blurs.get_mut(&composite.glow).expect("just inserted")
            }
        };
        let params = BlurParams::from(composite.params);
        let mut push = BlurPush {
            params,
            src_a: src.view.index(),
            src_b: src.view.index(),
            glow_depth: 0,
            scene_depth: 0,
            smp: gpu::SAMPLER_LINEAR_CLAMP,
            _pad: [0; 3],
        };
        let (pipeline, reads_v): (_, &[&gpu::Texture]) =
            match self.glow_depth.as_ref().zip(scene_depth) {
                Some((own, scene_depth)) => {
                    let own = &own.view;
                    push.glow_depth = own.index();
                    push.scene_depth = scene_depth.index();
                    (
                        &p.blur_v_occluded,
                        &[&src.texture, own.texture(), scene_depth.texture()],
                    )
                }
                None => (&p.blur_v, &[&src.texture]),
            };
        // Every texel is written without blending: the old contents are not needed.
        fn overwrite(view: &gpu::TextureView) -> gpu::Attachment<'_> {
            gpu::Attachment {
                view,
                load: gpu::Load::DontCare,
                store: true,
            }
        }
        {
            let mut pass = encoder.begin_rendering(&gpu::Rendering {
                reads: reads_v,
                colors: &[overwrite(&targets.glow_v), overwrite(&targets.outline_v)],
                depth: None,
            });
            pass.set_pipeline(pipeline);
            pass.push(0, &push);
            pass.draw(0..3, 0..1);
        }
        push.src_a = targets.glow_v.index();
        push.src_b = targets.outline_v.index();
        {
            let mut pass = encoder.begin_rendering(&gpu::Rendering {
                reads: &[targets.glow_v.texture(), targets.outline_v.texture()],
                colors: &[overwrite(&out.view)],
                depth: None,
            });
            pass.set_pipeline(&p.blur_h);
            pass.push(0, &push);
            pass.draw(0..3, 0..1);
        }
    }

    /// The composite triangle over `target` (One / One, no depth): the half-size blur
    /// bilinearly upsampled, nothing over the outlined object's own pixels.
    pub fn composite(
        &mut self,
        gfx: &GfxDevice,
        textures: &GpuTextures,
        composite: &CompositeDraw,
        target: &gpu::TextureView,
        format: gpu::TextureFormat,
        encoder: &mut gpu::CommandEncoder,
    ) {
        let (Some(src), Some(blur)) = (
            textures.get(composite.glow),
            textures.get(composite.blurred),
        ) else {
            return;
        };
        if !self.composites.contains_key(&format) {
            let Ok(pipe) = composite_pipeline(gfx, format) else {
                return;
            };
            self.composites.insert(format, pipe);
        }
        let pipe = self.composites.get(&format).expect("just built");
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[&src.texture, &blur.texture],
            colors: &[gpu::Attachment {
                view: target,
                load: gpu::Load::Load,
                store: true,
            }],
            depth: None,
        });
        pass.set_pipeline(pipe);
        pass.push(
            0,
            &CompositePush {
                glow: src.view.index(),
                blur: blur.view.index(),
                smp: gpu::SAMPLER_LINEAR_CLAMP,
                _pad: 0,
            },
        );
        pass.draw(0..3, 0..1);
    }

    pub fn retain(&mut self, live: impl Fn(AssetId<Image>) -> bool) {
        self.blurs.retain(|id, _| live(*id));
    }
}

impl BlurPipelines {
    fn new(gfx: &GfxDevice, format: gpu::TextureFormat) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_glow_blur", &[])?;
        let target = |n: usize| -> Vec<Option<gpu::ColorTargetState>> {
            (0..n)
                .map(|_| {
                    Some(gpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: gpu::ColorWrites::ALL,
                    })
                })
                .collect()
        };
        let prim = gpu::PrimitiveState {
            topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
            cull_mode: gpu::vk::CullModeFlags::NONE,
            ..Default::default()
        };
        let make = |label: &str, fragment: &str, n: usize| {
            pipeline::create(
                gfx,
                label,
                shader,
                "vertex",
                Some(fragment),
                &[],
                &target(n),
                None,
                prim,
            )
        };
        Ok(Self {
            blur_v: make("anvil_gfx_glow_blur_v", "blur_v", 2),
            blur_v_occluded: make("anvil_gfx_glow_blur_v_occluded", "blur_v_occluded", 2),
            blur_h: make("anvil_gfx_glow_blur_h", "blur_h", 1),
        })
    }
}

fn composite_pipeline(
    gfx: &GfxDevice,
    format: gpu::TextureFormat,
) -> Result<gpu::RenderPipeline, alloc::string::String> {
    let shader = super::shader::get("gd_glow", &[])?;
    let add = gpu::BlendComponent {
        src_factor: gpu::vk::BlendFactor::ONE,
        dst_factor: gpu::vk::BlendFactor::ONE,
        operation: gpu::vk::BlendOp::ADD,
    };
    let target = [Some(gpu::ColorTargetState {
        format,
        blend: Some(gpu::BlendState {
            color: add,
            alpha: add,
        }),
        write_mask: gpu::ColorWrites::ALL,
    })];
    Ok(pipeline::create(
        gfx,
        "anvil_gfx_glow_composite",
        shader,
        "vertex",
        Some("fragment"),
        &[],
        &target,
        None,
        gpu::PrimitiveState {
            topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
            cull_mode: gpu::vk::CullModeFlags::NONE,
            ..Default::default()
        },
    ))
}
