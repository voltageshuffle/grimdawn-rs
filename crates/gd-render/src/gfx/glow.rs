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
//! in `gd_glow_blur.slang`); it reads the main view's depth (the opaque passes'
//! depth — the engine's G-buffer depth). The outline mask rides the glow target's alpha.
//! A frame with nothing outlined blurs the glow into one target and skips the outline's blur; the glow view's first
//! pass clears its target and depth. When the fog also runs, the scene composite is added in the fog's pass
//! ([`super::post::PostChain::record_fog`], [`GlowPass::source`]) instead of its own.
//!
//! Feature `glow-blur-kawase`: the glow blur is a 5-tap down pass into the composite's half-size target and a 4-tap
//! pass over it (two passes, the vertical temporary only for an outline), the occlusion tested once per tap.

use alloc::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_gfx::gpu;
use anvil_gfx::material::MeshMaterial3d;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::camera::RenderTarget;
use anvil_scene::image::Image;
use anvil_scene::math::Vec4;
use anvil_scene::transform::GlobalTransform;
use anvil_scene::visibility::RenderLayers;

use super::decal::{DecalDraw, DecalFrame, DecalPipelines};
use super::fx::{FxDraw, FxFrame, FxPipelines};
use super::offscreen::{CameraQuery, DecalMeshQuery, FxMeshQuery, MeshQuery, visible};
use super::palette::palette_of;
use super::state;
use super::world::{WorldDraw, WorldFrame, WorldPipelines};
use crate::fx::render::ParticleMaterial;
use crate::model::SkinPalette;
use crate::render::material::GdMaterial;
use crate::render::post::{GLOW_LAYER, GlowComposite};
use anvil_gfx::mesh::GpuMeshes;
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{Bone, DollRig, GfxView, Globals, ViewAddrs};

/// The glow camera's exposure marker (`Exposure { ev100: 0 }`: exp2(0)/1.2 ≈ 0.83): the
/// shaders' emissive-only branch keys on `view.exposure > 0.1`.
pub const GLOW_EXPOSURE: f32 = 1.0 / 1.2;

pub struct SceneGlow {
    pub target: AssetId<Image>,
    pub view: GfxView,
    pub draws: Vec<WorldDraw>,
    /// Per skinned draw: its index in `draws` and its palette's `(start, len)` in `bones`.
    pub skins: Vec<(usize, u32, u32)>,
    pub bones: Vec<Bone>,
    pub decals: Vec<DecalDraw>,
    pub fx: Vec<FxDraw>,
}

/// Collect the scene glow view (the layer-6 camera spawned by `setup_glow`) into `slot` (buffers reused); `None` when no glow camera is active.
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // engine system params / bundled query tuples
pub fn collect(
    cams: &CameraQuery,
    meshes: &MeshQuery,
    decal_meshes: &DecalMeshQuery,
    fx_meshes: &FxMeshQuery,
    joints: &Query<&GlobalTransform>,
    palettes: &Query<&SkinPalette>,
    bindposes: &Assets<anvil_scene::skin::SkinnedMeshInverseBindposes>,
    fx_materials: &Assets<ParticleMaterial>,
    decal_materials: &Assets<crate::decal::DecalMaterial>,
    images: &Assets<Image>,
    slot: &mut Option<SceneGlow>,
) {
    let layer = RenderLayers::layer(GLOW_LAYER);
    let found = cams.iter().find(|(cam, _, _, _, _, layers, exposure)| {
        cam.is_active
            && layers.is_some_and(|l| l.intersects(&layer))
            && exposure.is_some_and(|e| e.exposure() > 0.1)
    });
    let target = found.and_then(|(_, rt, gt, proj, _, _, _)| {
        let RenderTarget::Image(target) = rt else {
            return None;
        };
        let size = images.get(target)?.size();
        if size.x == 0 || size.y == 0 {
            return None;
        }
        let view = GfxView::new(
            gt.to_matrix(),
            proj.get_clip_from_view(),
            Vec4::new(0.0, 0.0, size.x as f32, size.y as f32),
            GLOW_EXPOSURE,
            DollRig::default(),
        );
        Some((target.id(), view))
    });
    let Some((target, view)) = target else {
        *slot = None;
        return;
    };
    let mut out = match slot.take() {
        Some(mut g) => {
            g.target = target;
            g.view = view;
            g.draws.clear();
            g.skins.clear();
            g.bones.clear();
            g.decals.clear();
            g.fx.clear();
            g
        }
        None => SceneGlow {
            target,
            view,
            draws: Vec::new(),
            skins: Vec::new(),
            bones: Vec::new(),
            decals: Vec::new(),
            fx: Vec::new(),
        },
    };
    for (_, mesh3d, gt, mat, tag, vis, ivis, layers, skin) in meshes.iter() {
        if !visible(vis, ivis) || !layers.is_some_and(|l| l.intersects(&layer)) {
            continue;
        }
        let palette = skin.and_then(|s| palette_of(s, palettes, joints, bindposes));
        if skin.is_some() && palette.is_none() {
            continue;
        }
        let idx = out.draws.len();
        out.draws.push(WorldDraw::offscreen(
            mesh3d.0.id(),
            mat.0.id(),
            gt.to_matrix(),
            tag,
            skin.is_some(),
        ));
        if let Some(p) = palette {
            out.skins
                .push((idx, out.bones.len() as u32, p.len() as u32));
            out.bones.extend_from_slice(&p);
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
        out.fx.push(FxDraw::offscreen(
            mesh3d.0.id(),
            mat.0.id(),
            gt.to_matrix(),
            fx_materials,
        ));
    }
    out.fx.sort_by_key(|d| d.queue);
    *slot = Some(out);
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
    /// The composite for the overlay pass (a depth attachment, neither tested nor written).
    scene_composite: Option<gpu::RenderPipeline>,
}

struct GlowDepth {
    width: u32,
    height: u32,
    texture: gpu::Texture,
    view: gpu::TextureView,
}

/// The blur's two w × h/2 vertical temporaries (scene glow, decoded outline).
struct BlurTargets {
    width: u32,
    height: u32,
    glow_v: gpu::TextureView,
    outline_v: gpu::TextureView,
    textures: [gpu::Texture; 2],
}

/// The vertical passes with both targets (an outline is shown) and with the glow alone, plain and occluded.
#[cfg(not(feature = "glow-blur-kawase"))]
struct BlurPipelines {
    blur_v: gpu::RenderPipeline,
    blur_v_occluded: gpu::RenderPipeline,
    blur_v_glow: gpu::RenderPipeline,
    blur_v_occluded_glow: gpu::RenderPipeline,
    blur_h: gpu::RenderPipeline,
}

#[cfg(feature = "glow-blur-kawase")]
struct BlurPipelines {
    down: gpu::RenderPipeline,
    down_occluded: gpu::RenderPipeline,
    outline_v: gpu::RenderPipeline,
    fin: gpu::RenderPipeline,
}

impl GlowPass {
    /// Render the scene glow view into its target (before the window passes). The target
    /// starts transparent (the outline mask empty), depth cleared as the view's projection.
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn render_view(
        &mut self,
        gfx: &gpu::Device,
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        env: u64,
        default_bones: gpu::Buffer,
        grass_buffer: gpu::Buffer,
        shadow: u64,
        glow: &mut SceneGlow,
        time: f32,
        material_assets: &Assets<GdMaterial>,
        decal_material_assets: &Assets<crate::decal::DecalMaterial>,
        stamps: &state::MaterialStamps,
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
            let (depth, view) = state::texture(
                gfx,
                "anvil_gfx_glow_depth",
                w,
                h,
                gpu::TextureFormat::Depth32Float,
                gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING,
            );
            if let Some(old) = self.glow_depth.take() {
                gfx.destroy_texture(old.texture);
            }
            self.glow_depth = Some(GlowDepth {
                width: w,
                height: h,
                texture: depth,
                view,
            });
        }
        let depth_view = self.glow_depth.as_ref().expect("just built").view;
        super::world::upload_draw_bones(arena, &mut glow.draws, &glow.skins, &glow.bones);
        let addrs = ViewAddrs::push(arena, &glow.view.uniform, &Globals::new(time));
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
            &stamps.world,
            env,
            &[],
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
                &stamps.decal,
                env,
                // The glow view's decals return before any point light.
                &[],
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
        // The world pass clears the target and depth even with nothing to draw.
        self.world_frame.draw(
            encoder,
            target.view,
            depth_view,
            world_pipelines,
            meshes,
            gpu::Load::Clear([0.0; 4]),
            gpu::Load::Clear(depth_clear),
            super::world::WorldPart::All,
            &mut super::driver::GpuMarks::default(),
        );
        if let Some(p) = &self.decal_pipelines {
            self.decal_frame
                .draw(encoder, target.view, depth_view, p, meshes, gpu::Load::Load);
        }
        if fx_ready {
            self.fx_frame.draw(
                encoder,
                target.view,
                depth_view,
                self.fx_pipelines.as_ref().expect("checked"),
                meshes,
                gpu::Load::Load,
            );
        }
    }

    /// What the composite of `composite` samples, for a pass that adds it ([`super::post::PostChain::record_fog`]);
    /// `None` when its targets are missing.
    pub fn source(
        &self,
        textures: &GpuTextures,
        composite: &CompositeDraw,
    ) -> Option<super::post::GlowSource> {
        let (src, blur) = (
            textures.get(composite.glow)?,
            textures.get(composite.blurred)?,
        );
        Some(super::post::GlowSource {
            glow: src.texture,
            glow_index: src.view_index,
            blur: blur.texture,
            blur_index: blur.view_index,
        })
    }

    /// Blur one composite's glow target into its half-size result. `scene_depth` (the scene glow): it and the
    /// glow view's own depth drop the texels the scene hides; `None` (a portrait) blurs everything.
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn blur(
        &mut self,
        gfx: &gpu::Device,
        textures: &GpuTextures,
        composite: &CompositeDraw,
        scene_depth: Option<gpu::TextureView>,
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
                let make = |tw: u32, th: u32| {
                    state::texture(
                        gfx,
                        "anvil_gfx_glow_blur_v",
                        tw,
                        th,
                        out.format,
                        gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING,
                    )
                };
                // Kawase: the glow temporary is the result's size.
                #[cfg(feature = "glow-blur-kawase")]
                let (glow_tex, glow_v) = make(out.size.width.max(1), out.size.height.max(1));
                #[cfg(not(feature = "glow-blur-kawase"))]
                let (glow_tex, glow_v) = make(w, vh);
                let (outline_tex, outline_v) = make(w, vh);
                let t = BlurTargets {
                    width: w,
                    height: h,
                    glow_v,
                    outline_v,
                    textures: [glow_tex, outline_tex],
                };
                match slot {
                    Some(old) => {
                        for tex in old.textures {
                            gfx.destroy_texture(tex);
                        }
                        *old = t;
                    }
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
            src_a: src.view_index,
            src_b: src.view_index,
            glow_depth: 0,
            scene_depth: 0,
            smp: gpu::SAMPLER_LINEAR_CLAMP,
            _pad: [0; 3],
        };
        // Nothing outlined: the outline target would be zero, so it is neither written nor read.
        let outline = composite.params.outline.w > 0.5;
        let occluded = self.glow_depth.as_ref().zip(scene_depth);
        let reads_v: &[gpu::Texture] = match occluded {
            Some((own, scene_depth)) => {
                push.glow_depth = gfx.view_index(own.view);
                push.scene_depth = gfx.view_index(scene_depth);
                &[src.texture, own.texture, gfx.view_texture(scene_depth)]
            }
            None => &[src.texture],
        };
        // Every texel is written without blending: the old contents are not needed.
        fn overwrite(view: gpu::TextureView) -> gpu::Attachment {
            gpu::Attachment {
                view,
                load: gpu::Load::DontCare,
                store: true,
            }
        }
        #[cfg(not(feature = "glow-blur-kawase"))]
        {
            let pipeline = match (occluded.is_some(), outline) {
                (true, true) => p.blur_v_occluded,
                (true, false) => p.blur_v_occluded_glow,
                (false, true) => p.blur_v,
                (false, false) => p.blur_v_glow,
            };
            let colors = [overwrite(targets.glow_v), overwrite(targets.outline_v)];
            let mut pass = encoder.begin_rendering(&gpu::Rendering {
                reads: reads_v,
                colors: &colors[..1 + usize::from(outline)],
                depth: None,
            });
            pass.set_pipeline(pipeline);
            pass.push(0, &push);
            pass.draw(0..3, 0..1);
        }
        #[cfg(feature = "glow-blur-kawase")]
        {
            let mut pass = encoder.begin_rendering(&gpu::Rendering {
                reads: reads_v,
                colors: &[overwrite(targets.glow_v)],
                depth: None,
            });
            pass.set_pipeline(if occluded.is_some() {
                p.down_occluded
            } else {
                p.down
            });
            pass.push(0, &push);
            pass.draw(0..3, 0..1);
            drop(pass);
            if outline {
                let mut pass = encoder.begin_rendering(&gpu::Rendering {
                    reads: &[src.texture],
                    colors: &[overwrite(targets.outline_v)],
                    depth: None,
                });
                pass.set_pipeline(p.outline_v);
                pass.push(0, &push);
                pass.draw(0..3, 0..1);
            }
        }
        push.src_a = gfx.view_index(targets.glow_v);
        push.src_b = gfx.view_index(targets.outline_v);
        {
            let mut pass = encoder.begin_rendering(&gpu::Rendering {
                reads: &targets.textures[..1 + usize::from(outline)],
                colors: &[overwrite(out.view)],
                depth: None,
            });
            #[cfg(not(feature = "glow-blur-kawase"))]
            pass.set_pipeline(p.blur_h);
            #[cfg(feature = "glow-blur-kawase")]
            pass.set_pipeline(p.fin);
            pass.push(0, &push);
            pass.draw(0..3, 0..1);
        }
    }

    /// The composite triangle over `target` (One / One, no depth): the half-size blur
    /// bilinearly upsampled, nothing over the outlined object's own pixels.
    pub fn composite(
        &mut self,
        gfx: &gpu::Device,
        textures: &GpuTextures,
        composite: &CompositeDraw,
        target: gpu::TextureView,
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
            let Ok(pipe) = composite_pipeline(gfx, format, None) else {
                return;
            };
            self.composites.insert(format, pipe);
        }
        let pipe = *self.composites.get(&format).expect("just built");
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[src.texture, blur.texture],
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
                glow: src.view_index,
                blur: blur.view_index,
                smp: gpu::SAMPLER_LINEAR_CLAMP,
                _pad: 0,
            },
        );
        pass.draw(0..3, 0..1);
    }

    /// [`Self::composite`] as a draw of the overlay pass over the HDR frame (`pass`'s reads must list the glow and
    /// blur textures, [`Self::source`]).
    pub fn record_composite(
        &mut self,
        gfx: &gpu::Device,
        textures: &GpuTextures,
        composite: &CompositeDraw,
        pass: &mut gpu::RenderPass<'_>,
    ) {
        let (Some(src), Some(blur)) = (
            textures.get(composite.glow),
            textures.get(composite.blurred),
        ) else {
            return;
        };
        if self.scene_composite.is_none() {
            let depth = state::depth(
                gpu::TextureFormat::Depth32Float,
                gpu::vk::CompareOp::ALWAYS,
                false,
            );
            let Ok(pipe) = composite_pipeline(gfx, super::tonemap::HDR_FORMAT, Some(depth)) else {
                return;
            };
            self.scene_composite = Some(pipe);
        }
        pass.set_pipeline(self.scene_composite.expect("just built"));
        pass.push(
            0,
            &CompositePush {
                glow: src.view_index,
                blur: blur.view_index,
                smp: gpu::SAMPLER_LINEAR_CLAMP,
                _pad: 0,
            },
        );
        pass.draw(0..3, 0..1);
    }

    pub fn retain(&mut self, gfx: &gpu::Device, live: impl Fn(AssetId<Image>) -> bool) {
        self.blurs.retain(|id, t| {
            let keep = live(*id);
            if !keep {
                for tex in t.textures {
                    gfx.destroy_texture(tex);
                }
            }
            keep
        });
    }
}

impl BlurPipelines {
    fn new(gfx: &gpu::Device, format: gpu::TextureFormat) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_glow_blur", &[])?;
        let target = |n: usize| -> Vec<Option<gpu::ColorTargetState>> {
            (0..n).map(|_| state::target(format, None)[0]).collect()
        };
        let prim = gpu::PrimitiveState::default();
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
        #[cfg(not(feature = "glow-blur-kawase"))]
        return Ok(Self {
            blur_v: make("anvil_gfx_glow_blur_v", "blur_v", 2),
            blur_v_occluded: make("anvil_gfx_glow_blur_v_occluded", "blur_v_occluded", 2),
            blur_v_glow: make("anvil_gfx_glow_blur_v_glow", "blur_v_glow", 1),
            blur_v_occluded_glow: make(
                "anvil_gfx_glow_blur_v_occluded_glow",
                "blur_v_occluded_glow",
                1,
            ),
            blur_h: make("anvil_gfx_glow_blur_h", "blur_h", 1),
        });
        #[cfg(feature = "glow-blur-kawase")]
        Ok(Self {
            down: make("anvil_gfx_glow_kawase_down", "kawase_down", 1),
            down_occluded: make(
                "anvil_gfx_glow_kawase_down_occluded",
                "kawase_down_occluded",
                1,
            ),
            outline_v: make("anvil_gfx_glow_outline_v", "outline_v_only", 1),
            fin: make("anvil_gfx_glow_kawase_final", "kawase_final", 1),
        })
    }
}

fn composite_pipeline(
    gfx: &gpu::Device,
    format: gpu::TextureFormat,
    depth: Option<gpu::DepthStencilState>,
) -> Result<gpu::RenderPipeline, alloc::string::String> {
    let shader = super::shader::get("gd_glow", &[])?;
    let add = gpu::BlendComponent {
        src_factor: gpu::vk::BlendFactor::ONE,
        dst_factor: gpu::vk::BlendFactor::ONE,
        operation: gpu::vk::BlendOp::ADD,
    };
    let target = state::target(
        format,
        Some(gpu::BlendState {
            color: add,
            alpha: add,
        }),
    );
    Ok(pipeline::create(
        gfx,
        "anvil_gfx_glow_composite",
        shader,
        "vertex",
        Some("fragment"),
        &[],
        &target,
        depth,
        gpu::PrimitiveState::default(),
    ))
}
