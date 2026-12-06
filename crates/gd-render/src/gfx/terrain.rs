//! The terrain drawer on the gfx layer: the engine's all-layers-in-one-pass terrain
//! surface through the port's own pipelines.
//!
//! Collects `MeshMaterial3d<GdTerrainMaterial>` entities and records the draws (material records: see
//! `gd_terrain_port.slang`). In the window frame the terrain draws after the world's opaque part, which owns the
//! depth clear (`clear_depth` false); the reflection frame's terrain clears. A separate
//! frame can draw the mirrored reflection view into its target before the reflected world meshes.
//! PORT: terrain reflects at enabled quality levels, unlike the engine's reflection content mask.

use alloc::vec::Vec;

use anvil_gfx::gpu;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::Mat4;

use crate::render::terrain::{GdTerrainMaterial, MAX_LAYERS, TerrainParams};
use anvil_gfx::device::GfxDevice;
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
        gfx: &GfxDevice,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
        tangents: bool,
        blended: bool,
        depth_compare: gpu::vk::CompareOp,
    ) -> Option<&gpu::RenderPipeline> {
        let v = (format, depth_format, tangents, blended, depth_compare);
        if !self.variants.contains_key(&v) {
            let p =
                build_variant(gfx, format, depth_format, tangents, blended, depth_compare).ok()?;
            self.variants.insert(v, p);
        }
        self.variants.get(&v)
    }
}

fn build_variant(
    gfx: &GfxDevice,
    format: gpu::TextureFormat,
    depth_format: gpu::TextureFormat,
    tangents: bool,
    blended: bool,
    depth_compare: gpu::vk::CompareOp,
) -> Result<gpu::RenderPipeline, alloc::string::String> {
    let defs = [("VERTEX_TANGENTS", tangents)];
    let shader = super::shader::get("gd_terrain_port", &defs)?;
    let blend = blended.then_some(gpu::BlendState {
        color: gpu::BlendComponent {
            src_factor: gpu::vk::BlendFactor::SRC_ALPHA,
            dst_factor: gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
            operation: gpu::vk::BlendOp::ADD,
        },
        alpha: gpu::BlendComponent {
            src_factor: gpu::vk::BlendFactor::ONE,
            dst_factor: gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
            operation: gpu::vk::BlendOp::ADD,
        },
    });
    let target = [Some(gpu::ColorTargetState {
        format,
        blend,
        write_mask: gpu::ColorWrites::ALL,
    })];
    let depth = gpu::DepthStencilState {
        format: depth_format,
        depth_write_enabled: !blended,
        depth_compare,
        bias: gpu::DepthBiasState::default(),
    };
    Ok(pipeline::create(
        gfx,
        "anvil_gfx_terrain",
        shader,
        "vertex",
        Some("fragment"),
        &[vertex_layout()],
        &target,
        Some(depth),
        gpu::PrimitiveState {
            topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
            cull_mode: gpu::vk::CullModeFlags::NONE,
            front_face: gpu::vk::FrontFace::CLOCKWISE,
        },
    ))
}

struct CachedMaterial {
    buffer: gpu::Buffer,
    record: TerrainMaterial,
    _views: [gpu::TextureView; 3],
    checked: u32,
}

#[derive(Default)]
pub struct TerrainFrame {
    materials: HashMap<AssetId<GdTerrainMaterial>, CachedMaterial>,
    draws: Vec<RecordedDraw>,
    visible_draws: Vec<usize>,
    records: Vec<DrawData>,
    depth_clear: f32,
    push: Option<TerrainPush>,
    /// The shadow maps the receivers sample; the pass lists them in its `reads`.
    shadow_views: Option<super::shadow::ShadowViews>,
    epoch: u32,
}

struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    variant: TerrainVariant,
    material: u64,
}

impl TerrainFrame {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        gfx: &GfxDevice,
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
        env: u64,
        default_bones: &gpu::Buffer,
        shadow: u64,
        shadow_views: &super::shadow::ShadowViews,
    ) {
        if self.shadow_views.as_ref().is_none_or(|v| v != shadow_views) {
            self.shadow_views = Some(shadow_views.clone());
        }
        self.epoch = self.epoch.wrapping_add(1);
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
        self.materials.retain(|id, _| materials.get(*id).is_some());
        let bones = default_bones.address();
        for vi in 0..self.visible_draws.len() {
            let draw = &draws[self.visible_draws[vi]];
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            let Some(material) = self.material_address(gfx, textures, materials, draw.material)
            else {
                continue;
            };
            self.records.push(DrawData {
                world_from_local: draw.world_from_local,
                bones,
                tag: u32::MAX,
                bone_count: 1,
            });
            // Only meshes with a real tangent attribute take the tangent frame (patches whose
            // decoration carries tangents); the grid chunks have none — the zero upload default
            // would collapse the normal frame to NaN.
            let _ = p.get_or_build(
                gfx,
                format,
                depth_format,
                gpu.has_tangents,
                draw.blended,
                depth_compare,
            );
            self.draws.push(RecordedDraw {
                mesh: draw.mesh,
                variant: (
                    format,
                    depth_format,
                    gpu.has_tangents,
                    draw.blended,
                    depth_compare,
                ),
                material,
            });
        }
        let draws_address = if self.records.is_empty() {
            0
        } else {
            arena.push_slice(&self.records).address
        };
        self.push = Some(TerrainPush {
            view: addrs.view,
            globals: addrs.globals,
            draws: draws_address,
            env,
            shadow,
            material: 0,
            shadow_sun: shadow_views.sun.index(),
            shadow_points: shadow_views.points.index(),
        });
    }

    fn material_address(
        &mut self,
        gfx: &GfxDevice,
        textures: &GpuTextures,
        materials: &Assets<GdTerrainMaterial>,
        id: AssetId<GdTerrainMaterial>,
    ) -> Option<u64> {
        if let Some(cached) = self.materials.get(&id)
            && cached.checked == self.epoch
        {
            return Some(cached.buffer.address());
        }
        let mat = materials.get(id)?;
        let colors = textures.get(mat.colors.id())?;
        let normals = textures.get(mat.normals.id())?;
        let opacity = textures.get(mat.opacity.id())?;
        debug_assert!(mat.params.origin.w as usize <= MAX_LAYERS);
        let record = TerrainMaterial {
            params: mat.params,
            colors: colors.view.index(),
            normals: normals.view.index(),
            opacity: opacity.view.index(),
            smp: [
                colors.sampler_index,
                normals.sampler_index,
                opacity.sampler_index,
            ],
            _pad: [0; 2],
        };
        let views = [
            colors.view.clone(),
            normals.view.clone(),
            opacity.view.clone(),
        ];
        let epoch = self.epoch;
        match self.materials.get_mut(&id) {
            Some(cached) => {
                if bytemuck::bytes_of(&cached.record) != bytemuck::bytes_of(&record) {
                    gfx.device
                        .write_buffer(&cached.buffer, 0, bytemuck::bytes_of(&record));
                    cached.record = record;
                    cached._views = views;
                }
                cached.checked = epoch;
                Some(cached.buffer.address())
            }
            None => {
                let buffer = gfx.device.create_buffer_init(&gpu::BufferInitDescriptor {
                    label: Some("anvil_gfx_terrain_material"),
                    contents: bytemuck::bytes_of(&record),
                    usage: gpu::BufferUsages::COPY_DST,
                });
                let address = buffer.address();
                self.materials.insert(
                    id,
                    CachedMaterial {
                        buffer,
                        record,
                        _views: views,
                        checked: epoch,
                    },
                );
                Some(address)
            }
        }
    }

    /// The depth clear value (0 in reverse Z).
    pub fn depth_clear(&self) -> f32 {
        self.depth_clear
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: &gpu::TextureView,
        depth: &gpu::TextureView,
        p: &TerrainPipelines,
        meshes: &GpuMeshes,
        load: gpu::Load<[f32; 4]>,
        clear_depth: bool,
    ) {
        let shadow_reads;
        let reads: &[&gpu::Texture] = match &self.shadow_views {
            Some(v) => {
                shadow_reads = [v.sun.texture(), v.points.texture()];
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
        let Some(mut push) = self.push else {
            return;
        };
        let mut current = 0u64;
        for (i, draw) in self.draws.iter().enumerate() {
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            let Some(pipe) = p.variants.get(&draw.variant) else {
                continue;
            };
            pass.set_pipeline(pipe);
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
