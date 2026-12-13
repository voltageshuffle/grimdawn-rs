//! The terrain drawer on the gfx layer: the engine's all-layers-in-one-pass terrain
//! surface through the port's own pipelines.
//!
//! Collects `MeshMaterial3d<GdTerrainMaterial>` entities and records the draws (material records: see
//! `gd_terrain_port.slang`). In the window frame the terrain draws ([`TerrainFrame::record`]) inside the world's
//! pass after its opaque part, which owns the depth clear; the reflection frame's terrain has a pass of its own
//! ([`TerrainFrame::draw`]) and clears. A separate frame can draw the mirrored reflection view into its target
//! before the reflected world meshes.
//!
//! Point lights: each draw carries the mask of the env lights whose sphere meets its chunk's bounds
//! ([`super::world::light_mask`], `light_masks` beside `DrawData`); the fragment shader walks only those bits, and
//! takes the sun and point shadow taps only where the light adds something. The recorded draw holds its pipeline.
//! PORT: terrain reflects at enabled quality levels, unlike the engine's reflection content mask.

use alloc::vec::Vec;

use anvil_gfx::gpu;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::Mat4;

use super::state;
use crate::render::terrain::{GdTerrainMaterial, MAX_LAYERS, TerrainParams};
use anvil_gfx::mesh::{GpuMeshes, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{DrawData, ViewAddrs, ViewUniform};

pub struct TerrainDraw {
    pub mesh: AssetId<anvil_scene::mesh::Mesh>,
    pub material: AssetId<GdTerrainMaterial>,
    pub world_from_local: Mat4,
    pub blended: bool,
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct TerrainPush {
    pub(super) view: u64,
    pub(super) globals: u64,
    pub(super) draws: u64,
    pub(super) env: u64,
    pub(super) shadow: u64,
    pub(super) material: u64,
    /// The per-draw point-light masks (`[u32; 2]` per draw, bit i = env light i may reach the draw's chunk).
    pub(super) light_masks: u64,
    pub(super) shadow_sun: u32,
    pub(super) shadow_points: u32,
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct TerrainMaterial {
    pub(super) params: TerrainParams,
    pub(super) colors: u32,
    pub(super) normals: u32,
    pub(super) opacity: u32,
    pub(super) smp: [u32; 3],
    pub(super) _pad: [u32; 2],
}

type TerrainVariant = (
    gpu::TextureFormat,
    gpu::TextureFormat,
    bool,
    bool,
    gpu::vk::CompareOp,
);

#[derive(Default)]
pub struct TerrainPipelines {
    variants: HashMap<TerrainVariant, gpu::RenderPipeline>,
}

impl TerrainPipelines {
    pub fn get_or_build(
        &mut self,
        gfx: &gpu::Device,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
        tangents: bool,
        blended: bool,
        depth_compare: gpu::vk::CompareOp,
    ) -> Option<gpu::RenderPipeline> {
        let v = (format, depth_format, tangents, blended, depth_compare);
        if !self.variants.contains_key(&v) {
            let p =
                build_variant(gfx, format, depth_format, tangents, blended, depth_compare).ok()?;
            self.variants.insert(v, p);
        }
        self.variants.get(&v).copied()
    }
}

fn build_variant(
    gfx: &gpu::Device,
    format: gpu::TextureFormat,
    depth_format: gpu::TextureFormat,
    tangents: bool,
    blended: bool,
    depth_compare: gpu::vk::CompareOp,
) -> Result<gpu::RenderPipeline, alloc::string::String> {
    let defs = [("VERTEX_TANGENTS", tangents)];
    let shader = super::shader::get("gd_terrain_port", &defs)?;
    let target = state::target(format, blended.then(|| state::src_alpha(state::OVER_ALPHA)));
    let depth = state::depth(depth_format, depth_compare, !blended);
    Ok(pipeline::create(
        gfx,
        "anvil_gfx_terrain",
        shader,
        "vertex",
        Some("fragment"),
        &[vertex_layout()],
        &target,
        Some(depth),
        state::prim(gpu::vk::CullModeFlags::NONE, gpu::vk::FrontFace::CLOCKWISE),
    ))
}

type CachedMaterial = state::MaterialBuffer<TerrainMaterial>;

#[derive(Default)]
pub struct TerrainFrame {
    materials: HashMap<AssetId<GdTerrainMaterial>, CachedMaterial>,
    draws: Vec<RecordedDraw>,
    visible_draws: Vec<usize>,
    records: Vec<DrawData>,
    /// The point lights each record's draw can reach ([`super::world::light_mask`]).
    light_masks: Vec<[u32; 2]>,
    depth_clear: f32,
    push: Option<TerrainPush>,
    /// The shadow maps the receivers sample; the pass lists them in its `reads`.
    shadow_views: Option<super::shadow::ShadowViews>,
}

struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    pipeline: gpu::RenderPipeline,
    material: u64,
}

impl TerrainFrame {
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn prepare(
        &mut self,
        gfx: &gpu::Device,
        p: &mut TerrainPipelines,
        arena: &mut gpu::FrameArena,
        addrs: ViewAddrs,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
        view: &ViewUniform,
        draws: &[TerrainDraw],
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<GdTerrainMaterial>,
        stamps: &state::Stamps<GdTerrainMaterial>,
        env: u64,
        // The CPU copy of the env record for the point-light masks; empty: every light may reach every chunk (views
        // whose shading never reads the point lights).
        lights: &[[f32; 4]],
        default_bones: gpu::Buffer,
        shadow: u64,
        shadow_views: &super::shadow::ShadowViews,
    ) {
        self.shadow_views = Some(*shadow_views);
        // Oblique reflection projections lack the ordinary reverse-Z matrix's
        // zero z diagonal. The reflected view is marked by its exposure, like world shading.
        self.depth_clear = if view.exposure > 2.0 || view.clip_from_view.z_axis.z == 0.0 {
            0.0
        } else {
            1.0
        };
        let depth_compare = if self.depth_clear == 0.0 {
            gpu::vk::CompareOp::GREATER_OR_EQUAL
        } else {
            gpu::vk::CompareOp::LESS_OR_EQUAL
        };
        self.visible_draws.clear();
        let frustum = super::world::view_frustum(view);
        for (index, draw) in draws.iter().enumerate() {
            let Some(mesh) = meshes.get(draw.mesh) else {
                continue;
            };
            // An oblique clip plane still gives conservative clip-space half-spaces.
            if !super::world::bounds_visible(mesh.bounds, draw.world_from_local, &frustum) {
                continue;
            }
            self.visible_draws.push(index);
        }
        self.draws.clear();
        self.records.clear();
        self.light_masks.clear();
        self.materials.retain(|id, m| {
            let live = materials.get(*id).is_some();
            if !live {
                gfx.destroy_buffer(m.buffer);
            }
            live
        });
        let bones = gfx.buffer_address(default_bones);
        // The last draw's material and pipeline: consecutive chunks mostly share both.
        let mut last_material: Option<(AssetId<GdTerrainMaterial>, u64)> = None;
        let mut last_pipeline: Option<(bool, bool, gpu::RenderPipeline)> = None;
        for vi in 0..self.visible_draws.len() {
            let draw = &draws[self.visible_draws[vi]];
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            // Only meshes with a real tangent attribute take the tangent frame (patches whose
            // decoration carries tangents); the grid chunks have none — the zero upload default
            // would collapse the normal frame to NaN.
            let pipeline = match last_pipeline {
                Some((tangents, blended, pipeline))
                    if tangents == gpu.has_tangents && blended == draw.blended =>
                {
                    pipeline
                }
                _ => {
                    let Some(pipeline) = p.get_or_build(
                        gfx,
                        format,
                        depth_format,
                        gpu.has_tangents,
                        draw.blended,
                        depth_compare,
                    ) else {
                        continue;
                    };
                    last_pipeline = Some((gpu.has_tangents, draw.blended, pipeline));
                    pipeline
                }
            };
            let material = match last_material {
                Some((id, address)) if id == draw.material => address,
                _ => {
                    let Some(address) =
                        self.material_address(gfx, textures, materials, stamps, draw.material)
                    else {
                        continue;
                    };
                    last_material = Some((draw.material, address));
                    address
                }
            };
            self.records.push(DrawData {
                world_from_local: draw.world_from_local,
                bones,
                tag: u32::MAX,
                bone_count: 1,
            });
            self.light_masks.push(super::world::light_mask(
                lights,
                gpu.bounds,
                draw.world_from_local,
            ));
            self.draws.push(RecordedDraw {
                mesh: draw.mesh,
                pipeline,
                material,
            });
        }
        let (draws_address, masks_address) = if self.records.is_empty() {
            (0, 0)
        } else {
            (
                arena.push_slice(&self.records).address,
                arena.push_slice(&self.light_masks).address,
            )
        };
        self.push = Some(TerrainPush {
            view: addrs.view,
            globals: addrs.globals,
            draws: draws_address,
            env,
            shadow,
            material: 0,
            light_masks: masks_address,
            shadow_sun: gfx.view_index(shadow_views.sun),
            shadow_points: gfx.view_index(shadow_views.points),
        });
    }

    fn material_address(
        &mut self,
        gfx: &gpu::Device,
        textures: &GpuTextures,
        materials: &Assets<GdTerrainMaterial>,
        stamps: &state::Stamps<GdTerrainMaterial>,
        id: AssetId<GdTerrainMaterial>,
    ) -> Option<u64> {
        if let Some(cached) = self.materials.get(&id)
            && stamps.is_fresh(id, cached.checked)
        {
            return Some(gfx.buffer_address(cached.buffer));
        }
        let mat = materials.get(id)?;
        let colors = textures.get(mat.colors.id())?;
        let normals = textures.get(mat.normals.id())?;
        let opacity = textures.get(mat.opacity.id())?;
        debug_assert!(mat.params.origin.w as usize <= MAX_LAYERS);
        let record = TerrainMaterial {
            params: mat.params,
            colors: colors.view_index,
            normals: normals.view_index,
            opacity: opacity.view_index,
            smp: [
                colors.sampler_index,
                normals.sampler_index,
                opacity.sampler_index,
            ],
            _pad: [0; 2],
        };
        Some(state::upload_material(
            gfx,
            "anvil_gfx_terrain_material",
            &mut self.materials,
            id,
            record,
            stamps.frame(),
        ))
    }

    /// The depth clear value (0 in reverse Z).
    pub fn depth_clear(&self) -> f32 {
        self.depth_clear
    }

    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: gpu::TextureView,
        depth: gpu::TextureView,
        meshes: &GpuMeshes,
        load: gpu::Load<[f32; 4]>,
        clear_depth: bool,
    ) {
        let shadow_reads;
        let reads: &[gpu::Texture] = match &self.shadow_views {
            Some(v) => {
                shadow_reads = v.reads();
                &shadow_reads
            }
            None => &[],
        };
        // No early-out on an empty draw list: a pass that clears depth must begin even when no terrain is visible.
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads,
            colors: &[gpu::Attachment {
                view: target,
                load,
                store: true,
            }],
            depth: Some(gpu::DepthAttachment {
                view: depth,
                load: if clear_depth {
                    gpu::Load::Clear(self.depth_clear)
                } else {
                    gpu::Load::Load
                },
                store: true,
                read_only: false,
            }),
        });
        self.record(&mut pass, meshes);
    }

    /// Records the draws into the open `pass` (its `reads` the shadow maps).
    pub fn record(&self, pass: &mut gpu::RenderPass<'_>, meshes: &GpuMeshes) {
        let Some(mut push) = self.push else {
            return;
        };
        let mut current = 0u64;
        let mut current_pipeline: Option<gpu::RenderPipeline> = None;
        for (i, draw) in self.draws.iter().enumerate() {
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            if current_pipeline != Some(draw.pipeline) {
                pass.set_pipeline(draw.pipeline);
                current_pipeline = Some(draw.pipeline);
            }
            if current == 0 {
                push.material = draw.material;
                pass.push(0, &push);
                current = draw.material;
            } else if draw.material != current {
                pass.push(
                    core::mem::offset_of!(TerrainPush, material) as u32,
                    &draw.material,
                );
                current = draw.material;
            }
            pass.set_vertex_buffer(0, gpu.vertex_buffer.range(0));
            pass.set_index_buffer(gpu.index_buffer.range(0), gpu.index_format);
            pass.draw_indexed(0..gpu.index_count, 0, i as u32..i as u32 + 1);
        }
    }
}
