//! The FX drawer on the gfx layer: the engine's particle billboards (`fx::render`'s CPU particle
//! buffers + static quad meshes) and the beams / lightning / trails ribbons through the port's
//! own pipelines.
//!
//! The CPU side simulates the emitters and fills their particle buffers (`fx::render::fill_buffer`); this module
//! reaches them through the frame's `ShaderBufferFrame` addresses, writes one [`FxRecord`] per draw into the frame
//! arena and records the blended draws (draw `i` is `firstInstance` `i`). Distortion (`Blend::Distort`) is skipped
//! here: `gfx::distort` draws those emitters after the scene over its frame copy.
//!
//! PORT: gamma-space, raw UNORM sampling; the depth convention follows the view's projection
//! (reverse-Z near→1 clears 0 and tests Greater, as `gfx::world`). Soft edges run through the
//! `fragment_soft` entry against a caller-provided scene depth (the pass holds its depth attachment read-only, so the
//! shader samples it in place); without one the particles draw hard-edged.
//!
//! Pipeline variants live in a table of 16 indexed by the variant's bits ([`FxVariant::index`]); a draw records the
//! index, so drawing looks nothing up.
//!
//! Feature `fx-instanced-quads`: a billboard emitter draws as one instanced 4-vertex triangle strip (`draw(0..4,
//! 0..live)`: instance = particle, corner = `SV_VertexID`) with no vertex or index buffer; its record index comes from
//! `FxPush::record` (a ribbon still uses `firstInstance`). The emitter's mesh is then one placeholder quad
//! (`crate::fx::FxAssets::emitter_quads`) that only gives the draw entity its transform and sort centre.

use alloc::vec::Vec;

use anvil_gfx::buffer::{ShaderBuffer, ShaderBufferFrame};
use anvil_gfx::gpu;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::{Mat4, Vec4};
use gd_formats::pfx::Blend;

use super::state;
use crate::fx::render::ParticleMaterial;
use anvil_gfx::mesh::{GpuMeshes, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{ViewAddrs, ViewUniform};

#[derive(Clone)]
pub struct FxDraw {
    pub mesh: AssetId<anvil_scene::mesh::Mesh>,
    pub material: AssetId<ParticleMaterial>,
    pub world_from_local: Mat4,
    /// The particle storage buffer (`fill_buffer` contents); `None` = a ribbon mesh, drawn
    /// through `mesh_vertex`/`mesh_fragment` with the mesh's own uv + colour.
    pub particles: Option<AssetId<ShaderBuffer>>,
    /// Fade against the scene depth (the soft fragment entry; needs `FxFrame::prepare`'s
    /// `scene_depth`).
    pub soft: bool,
    /// Additive uv scroll, repeats per second (the emissive scroll; ribbons bake it into uv).
    pub scroll: (f32, f32),
    /// Soft-edge fade distance in view metres (`soft` only).
    pub soft_distance: f32,
    /// The emitter's local-space particle bounds (origin-centred, covering the particles'
    /// travel); `None` = never culled (ribbons, whose mesh bounds are not maintained).
    pub bounds: Option<anvil_scene::primitives::Aabb>,
    /// Draw order: the material's shader queue, then its `order` (`(u32::MAX, u32::MAX)` without a material).
    pub queue: (u32, u32),
}

impl FxDraw {
    /// A never-culled, unscrolled, hard-edged emitter or ribbon mesh of an offscreen view, drawn in its
    /// shader's queue order.
    pub(super) fn offscreen(
        mesh: AssetId<anvil_scene::mesh::Mesh>,
        material: AssetId<ParticleMaterial>,
        world_from_local: Mat4,
        materials: &Assets<ParticleMaterial>,
    ) -> Self {
        let found = materials.get(material);
        Self {
            mesh,
            material,
            world_from_local,
            particles: found.map(|m| m.particles.id()),
            soft: false,
            scroll: (0.0, 0.0),
            soft_distance: 0.0,
            bounds: None,
            queue: found.map_or((u32::MAX, u32::MAX), |m| (m.sort, m.order)),
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct FxPush {
    pub(super) view: u64,
    pub(super) globals: u64,
    pub(super) draws: u64,
    pub(super) scene_depth: u32,
    /// The record a billboard strip draw reads (`fx-instanced-quads`; its instances are the particles).
    pub(super) record: u32,
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct FxRecord {
    pub(super) world_from_local: Mat4,
    /// x = orientVertically, y/z = uv scroll per second, w = soft-edge fade distance (view metres).
    pub(super) params: Vec4,
    /// The particle data's address (0 for a ribbon, which never reads it).
    pub(super) particles: u64,
    /// The flipbook's bindless index (a 2D-array view).
    pub(super) tex: u32,
    pub(super) smp: u32,
}

/// The pipeline variant: blend × entry pair × soft × depth test.
#[derive(Clone, Copy)]
struct FxVariant {
    /// `true`: SrcAlpha/One (particleadditive, trailadditive); `false`: SrcAlpha/InvSrcAlpha.
    additive: bool,
    /// `true`: the particle-buffer billboard entries; `false`: the ribbon mesh entries.
    billboard: bool,
    soft: bool,
    /// Reverse-Z view (near → 1, tests Greater-or-equal); else Less-or-equal.
    reverse: bool,
}

impl FxVariant {
    /// The variant's slot in [`FxPipelines`].
    #[inline]
    fn index(self) -> u8 {
        u8::from(self.additive)
            | u8::from(self.billboard) << 1
            | u8::from(self.soft) << 2
            | u8::from(self.reverse) << 3
    }
}

pub struct FxPipelines {
    variants: [Option<gpu::RenderPipeline>; 16],
}

impl FxPipelines {
    pub fn new(
        gfx: &gpu::Device,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let mut s = Self {
            variants: [None; 16],
        };
        // The common variants eagerly, so a broken shader fails at startup.
        for additive in [false, true] {
            for billboard in [false, true] {
                let v = FxVariant {
                    additive,
                    billboard,
                    soft: false,
                    reverse: true,
                };
                s.build(gfx, format, depth_format, v)?;
            }
        }
        Ok(s)
    }

    fn build(
        &mut self,
        gfx: &gpu::Device,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
        v: FxVariant,
    ) -> Result<(), alloc::string::String> {
        if self.variants[usize::from(v.index())].is_some() {
            return Ok(());
        }
        let shader = super::shader::get("gd_fx", &[])?;
        let (vertex, fragment) = match (v.billboard, v.soft) {
            (true, false) => ("vertex", "fragment"),
            (true, true) => ("vertex", "fragment_soft"),
            (false, _) => ("mesh_vertex", "mesh_fragment"),
        };
        let dst = if v.additive {
            gpu::vk::BlendFactor::ONE
        } else {
            gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA
        };
        let blend = state::blend(gpu::vk::BlendFactor::SRC_ALPHA, dst, state::KEEP_ALPHA);
        let target = state::target(format, Some(blend));
        let compare = if v.reverse {
            gpu::vk::CompareOp::GREATER_OR_EQUAL
        } else {
            gpu::vk::CompareOp::LESS_OR_EQUAL
        };
        let depth = state::depth(depth_format, compare, false);
        let layout = [vertex_layout()];
        // A billboard strip has no vertex input.
        #[cfg(feature = "fx-instanced-quads")]
        let (layouts, primitive): (&[_], _) = if v.billboard {
            (
                &[],
                gpu::PrimitiveState {
                    topology: gpu::vk::PrimitiveTopology::TRIANGLE_STRIP,
                    ..Default::default()
                },
            )
        } else {
            (&layout, gpu::PrimitiveState::default())
        };
        #[cfg(not(feature = "fx-instanced-quads"))]
        let (layouts, primitive): (&[_], _) = (&layout, gpu::PrimitiveState::default());
        let p = pipeline::create(
            gfx,
            "anvil_gfx_fx",
            shader,
            vertex,
            Some(fragment),
            layouts,
            &target,
            Some(depth),
            primitive,
        );
        self.variants[usize::from(v.index())] = Some(p);
        Ok(())
    }
}

#[derive(Default)]
pub struct FxFrame {
    records: Vec<FxRecord>,
    visible: Vec<bool>,
    draws: Vec<RecordedDraw>,
    push: Option<FxPush>,
    depth_read: Option<gpu::Texture>,
}

struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    /// [`FxVariant::index`].
    variant: u8,
    /// Indices to draw: the live particles' quads (6 each) of a billboard emitter, `u32::MAX` for a ribbon mesh
    /// (all of it). The emitter's mesh is sized to its grow-only capacity; the slots past the live count only
    /// collapse to a point in the vertex shader, so they are not drawn. With `fx-instanced-quads` a billboard's
    /// is the live particle count (the strip's instances).
    indices: u32,
}

impl FxFrame {
    /// Prepare the frame's records + draw list. `scene_depth` is the scene depth after
    /// the opaque passes (the soft draws fade against it); `None` draws soft items hard-edged.
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn prepare(
        &mut self,
        gfx: &gpu::Device,
        p: &mut FxPipelines,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
        addrs: ViewAddrs,
        view: &ViewUniform,
        draws: &[FxDraw],
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<ParticleMaterial>,
        buffers: &Assets<ShaderBuffer>,
        shader_buffers: &mut ShaderBufferFrame,
        arena: &mut gpu::FrameArena,
        scene_depth: Option<gpu::TextureView>,
    ) {
        self.push = None;
        self.depth_read = None;
        self.draws.clear();
        self.records.clear();
        let frustum = super::world::view_frustum(view);
        self.visible.clear();
        self.visible.extend(
            draws
                .iter()
                .map(|d| super::world::bounds_visible(d.bounds, d.world_from_local, &frustum)),
        );
        let reverse = view.clip_from_view.z_axis.z == 0.0;
        for (draw, _) in draws.iter().zip(&self.visible).filter(|(_, seen)| **seen) {
            let Some(mat) = materials.get(draw.material) else {
                continue;
            };
            let Some(tex) = textures.get(mat.texture.id()) else {
                continue;
            };
            if meshes.get(draw.mesh).is_none() || mat.blend == Blend::Distort {
                continue;
            }
            let soft = draw.soft && scene_depth.is_some() && draw.particles.is_some();
            let variant = FxVariant {
                additive: mat.blend == Blend::Additive,
                billboard: draw.particles.is_some(),
                soft,
                reverse,
            };
            if p.build(gfx, format, depth_format, variant).is_err() {
                continue;
            }
            let (particles, indices) = match draw.particles {
                Some(id) => {
                    // The buffer header's x: the live particle count as u32 bits (`fx::render::fill_buffer`).
                    let live = buffers
                        .get(id)
                        .and_then(|b| b.cast_slice::<u32>())
                        .and_then(|s| s.first().copied())
                        .unwrap_or(0);
                    if live == 0 {
                        continue;
                    }
                    (
                        shader_buffers.address(arena, buffers, id),
                        if cfg!(feature = "fx-instanced-quads") {
                            live
                        } else {
                            live.saturating_mul(6)
                        },
                    )
                }
                None => (0, u32::MAX),
            };
            self.records.push(FxRecord {
                world_from_local: draw.world_from_local,
                params: Vec4::new(
                    mat.params.x,
                    draw.scroll.0,
                    draw.scroll.1,
                    draw.soft_distance,
                ),
                particles,
                tex: tex.view_index,
                smp: tex.sampler_index,
            });
            self.draws.push(RecordedDraw {
                mesh: draw.mesh,
                variant: variant.index(),
                indices,
            });
            if soft && self.depth_read.is_none() {
                self.depth_read = scene_depth.map(|d| gfx.view_texture(d));
            }
        }
        if self.records.is_empty() {
            return;
        }
        self.push = Some(FxPush {
            view: addrs.view,
            globals: addrs.globals,
            draws: arena.push_slice(&self.records).address,
            scene_depth: scene_depth.map_or(0, |d| gfx.view_index(d)),
            record: 0,
        });
    }

    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: gpu::TextureView,
        depth: gpu::TextureView,
        p: &FxPipelines,
        meshes: &GpuMeshes,
        load: gpu::Load<[f32; 4]>,
    ) {
        if self.is_empty() {
            return;
        }
        let mut pass =
            state::begin_overlay(encoder, self.depth_read.as_slice(), target, load, depth);
        self.record(&mut pass, p, meshes);
    }

    /// Whether [`Self::record`] draws nothing.
    pub fn is_empty(&self) -> bool {
        self.push.is_none() || self.draws.is_empty()
    }

    /// The scene depth the soft draws sample (a read of the pass that records them).
    pub fn depth_read(&self) -> Option<gpu::Texture> {
        self.depth_read
    }

    /// The FX draws into `pass` (a read-only-depth overlay pass that lists [`Self::depth_read`] among its reads,
    /// [`state::begin_overlay`]).
    pub fn record(&self, pass: &mut gpu::RenderPass<'_>, p: &FxPipelines, meshes: &GpuMeshes) {
        let Some(push) = &self.push else { return };
        let mut pushed = false;
        for (i, draw) in self.draws.iter().enumerate() {
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            let Some(pipe) = p.variants[usize::from(draw.variant)] else {
                continue;
            };
            pass.set_pipeline(pipe);
            if !pushed {
                pass.push(0, push);
                pushed = true;
            }
            #[cfg(feature = "fx-instanced-quads")]
            if draw.variant & 2 != 0 {
                pass.push(core::mem::offset_of!(FxPush, record) as u32, &(i as u32));
                pass.draw(0..4, 0..draw.indices);
                continue;
            }
            pass.set_vertex_buffer(0, gpu.vertex_buffer.range(0));
            pass.set_index_buffer(gpu.index_buffer.range(0), gpu.index_format);
            pass.draw_indexed(
                0..draw.indices.min(gpu.index_count),
                0,
                i as u32..i as u32 + 1,
            );
        }
    }
}
