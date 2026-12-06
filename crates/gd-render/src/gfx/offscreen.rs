//! The offscreen views on the gfx layer: the paper dolls (Character / Illusionist) and the
//! conversation portrait base view, rendered into their `Assets<Image>` targets through the
//! world + FX drawers.
//!
//! The CPU side spawns the cameras (`grimdawn::doll`, `gd_ui::dialog`); this module collects the active image-target
//! cameras on the doll/portrait layers, buckets the layer-filtered meshes per view, builds the bone palettes for
//! skinned parts and records each view into the frame's shared encoder before the window passes.
//!
//! Design notes:
//! - The doll light rig rides in the camera's `ColorGrading` (exposure 1 marks the view;
//!   `gd_world.slang::shade_doll` reads gain = light colour, lift = sky, gamma = ground,
//!   contrast = view-space light direction). The three grading sections carry the per-channel
//!   values (shadows → x, midtones → y, highlights → z), packed into the uniform's vec3s.
//! - One pipeline family per target format: `WorldVariant`/`FxVariant` keys carry no format, so
//!   the UNORM doll/portrait targets get their own `WorldPipelines`/`FxPipelines` instead of
//!   colliding with the window's HDR family.
//! - Each view owns a `Depth32Float` texture sized to its target (recreated on resize). The
//!   target is cleared by an explicit pass first (a doll with no draws still clears to
//!   transparent); the world pass then loads colour and re-clears depth, the FX pass loads both.
//! - Distortion (`distort*.ssh` meshes, `particledistort*` emitters) is drawn after the view's glow
//!   composite, as the engine's `RenderFinalScene` → `RenderPostObjects`: the view's frame is copied,
//!   refracted into a second copy, and copied back into the target.
//! - The portrait glow view (layer 25) renders here too: the emissive-only branch keys
//!   on the camera's `Exposure` (ev100 0 → 0.83, `gd_world.slang`), and the glow composite
//!   (a `GlowComposite` triangle on layer 26) is held out of the draw list — the host
//!   blurs the target and draws the composite through `gfx::glow` after this view.

use alloc::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_gfx::buffer::{ShaderBuffer, ShaderBufferFrame};
use anvil_gfx::grading::{ColorGrading, ColorGradingSection};
use anvil_gfx::material::MeshMaterial3d;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::camera::{Camera, Projection, RenderTarget};
use anvil_scene::image::Image;
use anvil_scene::math::{Vec2, Vec3, Vec4};
use anvil_scene::mesh::Mesh3d;
use anvil_scene::skin::{SkinnedMesh, SkinnedMeshInverseBindposes};
use anvil_scene::transform::GlobalTransform;
use anvil_scene::visibility::{InheritedVisibility, RenderLayers};

use super::distort::{DistortDraw, DistortKind};
use super::fx::{FxDraw, FxFrame, FxPipelines};
use super::palette::{Palette, palette_of};
use super::world::{DrawPalette, WorldDraw, WorldFrame, WorldPipelines};
use crate::fx::render::ParticleMaterial;
use crate::model::SkinPalette;
use crate::prelude::Visibility;
use crate::render::distort::{DistortMaterial, PostObjectStyle};
use crate::render::material::GdMaterial;
use anvil_gfx::device::GfxDevice;
use anvil_gfx::gpu;
use anvil_gfx::mesh::GpuMeshes;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{ColorGradingUniform, GfxView, Globals, ViewAddrs};
use anvil_scene::math::Mat4;
use gd_formats::pfx::Blend;

/// The layers whose image-target cameras render offscreen: the dolls (gd-game-core
/// `DollView::layer`) and the portrait base + glow + composite (gd-ui `PORTRAIT_LAYER`
/// 24 / glow 25 / composite 26 — gd-ui sits above gd-render, so the census values repeat
/// here). Reflection (0) and scene glow (6) never match.
fn offscreen_layers() -> RenderLayers {
    use gd_game_core::character::DollView;
    RenderLayers::layer(DollView::Character.layer())
        .with(DollView::Illusionist.layer())
        .with(DollView::Menu.layer())
        .with(24)
        .with(25)
        .with(26)
}

pub struct OffscreenView<'a> {
    pub camera: Entity,
    pub order: isize,
    pub target: AssetId<Image>,
    pub clear: [f32; 4],
    pub view: GfxView,
    pub draws: Vec<WorldDraw>,
    /// Per skinned draw: its index in `draws`, the mesh entity (two dolls share mesh assets but
    /// pose different joints) and the frame's palette.
    pub skins: Vec<DrawPalette<'a>>,
    pub fx: Vec<FxDraw>,
    /// The glow target whose `GlowComposite` this view draws (layer 26): the host blurs
    /// it and adds the composite over this view's finished target (`gfx::glow`).
    pub composite_glow: Option<AssetId<Image>>,
    /// The distortion drawn after the view's glow composite (`RenderFinalScene` → `RenderPostObjects`):
    /// the distort meshes (post-object style first) then the `particledistort*` emitters, with the
    /// skinned meshes' palettes in `distort_bones`.
    pub distort: Vec<DistortDraw>,
    pub distort_bones: Vec<Mat4>,
}

/// Collect the offscreen views + their draws; runs after `PostUpdate` (`pose_bodies` has written the palettes).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn collect<'a>(
    cams: &Query<(
        Entity,
        &Camera,
        &RenderTarget,
        &GlobalTransform,
        &Projection,
        Option<&ColorGrading>,
        Option<&RenderLayers>,
        Option<&anvil_scene::camera::Exposure>,
    )>,
    meshes: &Query<(
        Entity,
        &Mesh3d,
        &GlobalTransform,
        &MeshMaterial3d<GdMaterial>,
        Option<&anvil_scene::mesh::MeshTag>,
        Option<&Visibility>,
        Option<&InheritedVisibility>,
        Option<&RenderLayers>,
        Option<&SkinnedMesh>,
    )>,
    fx_meshes: &Query<(
        Entity,
        &Mesh3d,
        &GlobalTransform,
        &MeshMaterial3d<ParticleMaterial>,
        Option<&Visibility>,
        Option<&InheritedVisibility>,
        Option<&RenderLayers>,
    )>,
    distort_meshes: &Query<(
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
    composites: &Query<(
        &MeshMaterial3d<crate::render::post::GlowComposite>,
        Option<&Visibility>,
        Option<&InheritedVisibility>,
        Option<&RenderLayers>,
    )>,
    joints: &Query<&GlobalTransform>,
    palettes: &'a Query<&SkinPalette>,
    bindposes: &Assets<SkinnedMeshInverseBindposes>,
    fx_materials: &Assets<ParticleMaterial>,
    composite_materials: &Assets<crate::render::post::GlowComposite>,
    images: &Assets<Image>,
    frame_count: u32,
) -> Vec<OffscreenView<'a>> {
    let mask = offscreen_layers();
    let mut views: Vec<(OffscreenView<'a>, RenderLayers)> = Vec::new();
    for (entity, cam, rt, gt, proj, grading, layers, exposure) in cams.iter() {
        if !cam.is_active {
            continue;
        }
        let RenderTarget::Image(target) = rt else {
            continue;
        };
        let layers = layers.cloned().unwrap_or_default();
        if !layers.intersects(&mask) {
            continue;
        }
        let id = target.id();
        let Some(img) = images.get(id) else { continue };
        let size = img.size();
        if size.x == 0 || size.y == 0 {
            continue;
        }
        let clear = {
            let c = cam.clear_color.to_srgba();
            [c.red, c.green, c.blue, c.alpha]
        };
        let view = GfxView::new(
            gt.to_matrix(),
            proj.get_clip_from_view(),
            Vec4::new(0.0, 0.0, size.x as f32, size.y as f32),
            exposure.map(|e| e.exposure()).unwrap_or(0.0),
            grading.map(grading_uniform).unwrap_or_default(),
            frame_count,
        );
        views.push((
            OffscreenView {
                camera: entity,
                order: cam.order,
                target: id,
                clear,
                view,
                draws: Vec::new(),
                skins: Vec::new(),
                fx: Vec::new(),
                composite_glow: None,
                distort: Vec::new(),
                distort_bones: Vec::new(),
            },
            layers,
        ));
    }
    if views.is_empty() {
        return Vec::new();
    }
    views.sort_by_key(|(v, _)| v.order);
    // Each view's glow composite (the portrait's, layer 26): remember its glow target so
    // the host can blur + composite after this view's draws (`GfxRenderer::render`).
    for (mat, vis, ivis, layers) in composites.iter() {
        if !visible(vis, ivis) {
            continue;
        }
        let Some(mat) = composite_materials.get(&mat.0) else {
            continue;
        };
        let layers = layers.cloned().unwrap_or_default();
        for (v, vl) in &mut views {
            if vl.intersects(&layers) {
                v.composite_glow = Some(mat.glow.id());
            }
        }
    }
    for (entity, mesh3d, gt, mat, tag, vis, ivis, layers, skin) in meshes.iter() {
        if !visible(vis, ivis) {
            continue;
        }
        let layers = layers.cloned().unwrap_or_default();
        if !layers.intersects(&mask) {
            continue;
        }
        let world_from_local = gt.to_matrix();
        // The palette is per entity, computed once even when several views draw the mesh.
        let mut palette: Option<Option<Palette<'a>>> = None;
        for (v, vl) in &mut views {
            if !vl.intersects(&layers) {
                continue;
            }
            let pal = palette.get_or_insert_with(|| {
                skin.and_then(|s| palette_of(s, palettes, joints, bindposes))
            });
            if skin.is_some() && pal.is_none() {
                continue;
            }
            let idx = v.draws.len();
            v.draws.push(WorldDraw {
                mesh: mesh3d.0.id(),
                material: mat.0.id(),
                world_from_local,
                tag: tag.map(|t| t.value).unwrap_or(u32::MAX),
                skinned: skin.is_some(),
                bounds: None,
                no_frustum_culling: true,
                bones: None,
            });
            if let Some(p) = pal {
                v.skins.push((idx, entity, p.clone()));
            }
        }
    }
    for (_e, mesh3d, gt, mat, vis, ivis, layers) in fx_meshes.iter() {
        if !visible(vis, ivis) {
            continue;
        }
        let layers = layers.cloned().unwrap_or_default();
        if !layers.intersects(&mask) {
            continue;
        }
        if fx_materials
            .get(mat.0.id())
            .is_some_and(|m| m.blend == Blend::Distort)
        {
            // `particledistort*` emitters refract the finished view (`FxFrame` skips them).
            for (v, vl) in &mut views {
                if vl.intersects(&layers) {
                    v.distort.push(DistortDraw {
                        mesh: mesh3d.0.id(),
                        world_from_local: gt.to_matrix(),
                        kind: DistortKind::Particles(mat.0.id()),
                        post_object: false,
                        bones: None,
                    });
                }
            }
            continue;
        }
        let draw = FxDraw {
            mesh: mesh3d.0.id(),
            material: mat.0.id(),
            world_from_local: gt.to_matrix(),
            particles: fx_materials.get(mat.0.id()).map(|m| m.particles.id()),
            soft: false,
            scroll: (0.0, 0.0),
            soft_distance: 0.0,
            bounds: None,
            queue: super::glow::fx_queue(fx_materials, mat.0.id()),
        };
        for (v, vl) in &mut views {
            if vl.intersects(&layers) {
                v.fx.push(draw.clone());
            }
        }
    }
    // The distort meshes: `postObjectRenderStyle` first, as the window view (`distort::collect`).
    for (_e, mesh3d, gt, mat, vis, ivis, layers, skin, post_object) in distort_meshes.iter() {
        if !visible(vis, ivis) {
            continue;
        }
        let layers = layers.cloned().unwrap_or_default();
        if !layers.intersects(&mask) {
            continue;
        }
        let world_from_local = gt.to_matrix();
        let palette = skin.map(|s| palette_of(s, palettes, joints, bindposes));
        // A skinned mesh never draws with a partial palette.
        if matches!(palette, Some(None)) {
            continue;
        }
        for (v, vl) in &mut views {
            if !vl.intersects(&layers) {
                continue;
            }
            let bones = palette.as_ref().and_then(Option::as_ref).map(|p| {
                let range = (v.distort_bones.len() as u32, p.len() as u32);
                v.distort_bones.extend_from_slice(p);
                range
            });
            v.distort.push(DistortDraw {
                mesh: mesh3d.0.id(),
                world_from_local,
                kind: DistortKind::Mesh(mat.0.id()),
                post_object,
                bones,
            });
        }
    }
    for (v, _) in &mut views {
        v.fx.sort_by_key(|d| d.queue);
        // Meshes first, then the emitters by shader queue order (as `distort::collect`).
        v.distort.sort_by_key(|d| match d.kind {
            DistortKind::Mesh(_) => None,
            DistortKind::Particles(id) => Some(fx_materials.get(id).map(|m| (m.sort, m.order))),
        });
    }
    views.into_iter().map(|(v, _)| v).collect()
}

impl OffscreenView<'_> {
    pub fn draws_composite(&self, glow: AssetId<Image>) -> bool {
        self.composite_glow == Some(glow)
    }
}

/// `Visibility::Hidden` on the mesh or an ancestor (`InheritedVisibility`, e.g. a hidden
/// weapon root) keeps the draw out.
fn visible(vis: Option<&Visibility>, ivis: Option<&InheritedVisibility>) -> bool {
    !matches!(vis, Some(Visibility::Hidden)) && ivis.is_none_or(|v| v.get())
}

/// Pack the camera's `ColorGrading` into the doll light-rig uniform: each section scalar
/// becomes one channel of the uniform's vec3 (shadows → x, midtones → y, highlights → z).
fn grading_uniform(g: &ColorGrading) -> ColorGradingUniform {
    let s = [&g.shadows, &g.midtones, &g.highlights];
    let pack = |f: fn(&ColorGradingSection) -> f32| Vec3::new(f(s[0]), f(s[1]), f(s[2]));
    ColorGradingUniform::from_parts(
        pack(|s| s.saturation),
        pack(|s| s.contrast),
        pack(|s| s.gamma),
        pack(|s| s.gain),
        pack(|s| s.lift),
        Vec2::new(g.global.midtones_range.start, g.global.midtones_range.end),
        g.global.exposure,
        g.global.hue,
        g.global.post_saturation,
    )
}

#[derive(Default)]
pub struct OffscreenViews {
    drawers: HashMap<gpu::TextureFormat, Drawer>,
    depths: HashMap<AssetId<Image>, DepthTarget>,
}

/// One target format's pipeline family + reusable frames (views of the same format render
/// sequentially: prepare → draw, then the next view re-prepares).
struct Drawer {
    world_pipelines: WorldPipelines,
    world_frame: WorldFrame,
    /// The world shader's shadow views, unused by the doll rig: a 1×1 dummy depth array, for its bindless index
    /// (the doll/portrait path never samples it).
    shadow_views: super::shadow::ShadowViews,
    /// `None` when the FX shader family failed to build for this format — FX is skipped.
    fx_pipelines: Option<FxPipelines>,
    fx_frame: FxFrame,
    /// The distortion pass of this format (its pipelines and frame copies are built for one format).
    distort: super::distort::DistortPass,
}

struct DepthTarget {
    width: u32,
    height: u32,
    view: gpu::TextureView,
}

impl OffscreenViews {
    /// Draw each view's distortion over its finished target (after the portrait's glow composite):
    /// the pass refracts and resolves into its own frame copy, which is copied back into the target.
    #[allow(clippy::too_many_arguments)]
    pub fn distort(
        &mut self,
        gfx: &GfxDevice,
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        defaults: &crate::render::GdDefaults,
        views: &[OffscreenView],
        time: f32,
        frame_count: u32,
        distort_materials: &Assets<DistortMaterial>,
        fx_material_assets: &Assets<ParticleMaterial>,
        buffer_assets: &Assets<ShaderBuffer>,
        arena: &mut gpu::FrameArena,
        shader_buffers: &mut ShaderBufferFrame,
        default_bones: &gpu::Buffer,
        encoder: &mut gpu::CommandEncoder,
    ) {
        for v in views {
            if v.distort.is_empty() {
                continue;
            }
            let (Some(target), Some(depth)) = (textures.get(v.target), self.depths.get(&v.target))
            else {
                continue;
            };
            let Some(drawer) = self.drawers.get_mut(&target.format) else {
                continue;
            };
            let addrs = ViewAddrs::push(arena, &v.view.uniform, &Globals::new(time, frame_count));
            let drawn = drawer
                .distort
                .record(
                    gfx,
                    meshes,
                    textures,
                    defaults,
                    &v.view.uniform,
                    addrs,
                    &v.distort,
                    &v.distort_bones,
                    distort_materials,
                    fx_material_assets,
                    buffer_assets,
                    arena,
                    shader_buffers,
                    default_bones,
                    &target.texture,
                    &depth.view,
                    encoder,
                )
                .is_some();
            if drawn && let Some(resolved) = drawer.distort.resolved() {
                encoder.copy_texture(
                    resolved,
                    &target.texture,
                    0,
                    gpu::Extent3d {
                        width: target.size.width,
                        height: target.size.height,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }

    /// Upload the bone palettes and record every view into the frame's encoder (before the
    /// window passes). `views` comes from [`collect`] this frame; the texture cache must have
    /// run (`GpuTextures::update`) so the targets exist.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        gfx: &GfxDevice,
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        env: u64,
        default_bones: &gpu::Buffer,
        grass_buffer: &gpu::Buffer,
        shadow: u64,
        views: &mut [OffscreenView],
        time: f32,
        frame_count: u32,
        material_assets: &Assets<GdMaterial>,
        fx_material_assets: &Assets<ParticleMaterial>,
        buffer_assets: &Assets<ShaderBuffer>,
        arena: &mut gpu::FrameArena,
        shader_buffers: &mut ShaderBufferFrame,
        encoder: &mut gpu::CommandEncoder,
    ) {
        views.sort_by_key(|v| v.order);
        self.depths
            .retain(|id, _| views.iter().any(|v| v.target == *id));
        let (drawers, depths) = (&mut self.drawers, &mut self.depths);
        for v in views {
            let Some(target) = textures.get(v.target) else {
                continue;
            };
            let format = target.format;
            let (w, h) = (target.size.width, target.size.height);
            if !drawers.contains_key(&format) {
                let world_pipelines = WorldPipelines::default();
                let fx_pipelines =
                    FxPipelines::new(gfx, format, gpu::TextureFormat::Depth32Float).ok();
                drawers.insert(
                    format,
                    Drawer {
                        world_pipelines,
                        world_frame: WorldFrame::default(),
                        shadow_views: super::shadow::ShadowViews::null(gfx),
                        fx_pipelines,
                        fx_frame: FxFrame::default(),
                        distort: super::distort::DistortPass::default(),
                    },
                );
            }
            let Some(drawer) = drawers.get_mut(&format) else {
                continue;
            };
            // Each view pushes its own view and globals: the drawers of one format are reused view after view.
            let addrs = ViewAddrs::push(arena, &v.view.uniform, &Globals::new(time, frame_count));
            let depth = match depths.get_mut(&v.target) {
                Some(d) if d.width == w && d.height == h => d,
                slot => {
                    let texture = gfx.device.create_texture(&gpu::TextureDescriptor {
                        label: Some("anvil_gfx_offscreen_depth"),
                        size: gpu::Extent3d {
                            width: w.max(1),
                            height: h.max(1),
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        format: gpu::TextureFormat::Depth32Float,
                        usage: gpu::TextureUsages::RENDER_ATTACHMENT,
                    });
                    let view = texture.create_view(&gpu::TextureViewDescriptor::default());
                    let d = DepthTarget {
                        width: w,
                        height: h,
                        view,
                    };
                    match slot {
                        Some(old) => *old = d,
                        None => {
                            depths.insert(v.target, d);
                        }
                    }
                    depths.get_mut(&v.target).expect("just inserted")
                }
            };
            super::world::upload_draw_palettes(arena, &mut v.draws, &v.skins);
            drawer.world_frame.prepare(
                gfx,
                &mut drawer.world_pipelines,
                arena,
                addrs,
                format,
                gpu::TextureFormat::Depth32Float,
                &v.view.uniform,
                &v.draws,
                meshes,
                textures,
                material_assets,
                env,
                default_bones,
                shadow,
                &drawer.shadow_views,
                grass_buffer,
            );
            let fx_ready = !v.fx.is_empty() && drawer.fx_pipelines.is_some();
            if fx_ready {
                drawer.fx_frame.prepare(
                    gfx,
                    drawer.fx_pipelines.as_mut().expect("checked"),
                    format,
                    gpu::TextureFormat::Depth32Float,
                    addrs,
                    &v.view.uniform,
                    &v.fx,
                    meshes,
                    textures,
                    fx_material_assets,
                    buffer_assets,
                    shader_buffers,
                    arena,
                    None,
                );
            }
            // Clear the target + depth first: a view with no draws (hidden doll) still ends
            // up transparent, and the FX pass never loads an uninitialised attachment.
            let depth_clear = if v.view.uniform.clip_from_view.z_axis.z == 0.0 {
                0.0
            } else {
                1.0
            };
            {
                let _ = encoder.begin_rendering(&gpu::Rendering {
                    reads: &[],
                    colors: &[gpu::Attachment {
                        view: &target.view,
                        load: gpu::Load::Clear(v.clear),
                        store: true,
                    }],
                    depth: Some(gpu::DepthAttachment {
                        view: &depth.view,
                        load: gpu::Load::Clear(depth_clear),
                        store: true,
                        read_only: false,
                    }),
                });
            }
            drawer.world_frame.draw(
                encoder,
                &target.view,
                &depth.view,
                &drawer.world_pipelines,
                meshes,
                gpu::Load::Load,
                gpu::Load::Load,
                super::world::WorldPart::All,
            );
            if fx_ready {
                drawer.fx_frame.draw(
                    encoder,
                    &target.view,
                    &depth.view,
                    drawer.fx_pipelines.as_ref().expect("checked"),
                    meshes,
                    gpu::Load::Load,
                );
            }
        }
    }
}
