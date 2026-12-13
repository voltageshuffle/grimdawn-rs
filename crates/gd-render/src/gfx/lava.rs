//! Lava surfaces through the gfx renderer, using the `lavabasic.ssh` surface program.
//! Lava shares water's meshes and material parameters, but samples four crust and molten
//! textures and the type's animated height target. It is alpha blended without depth writes.
//!
//! Same shape as the water drawer: a `DrawData` array in the frame arena, and one persistent
//! [`LavaMaterialRecord`] per material (params + bindless indices) rewritten only when its content changes; the
//! cache entry keeps the five indexed views alive.

use alloc::vec::Vec;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};

use super::state;
use super::water::WaterDraw;
use crate::water::WaterMaterial;
use anvil_gfx::gpu;
use anvil_gfx::mesh::{GpuMeshes, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{DrawData, ViewAddrs, ViewUniform};

pub struct LavaPipelines {
    pipeline: gpu::RenderPipeline,
}

impl LavaPipelines {
    pub fn new(
        gfx: &gpu::Device,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_lava", &[])?;
        let target = state::target(format, Some(state::src_alpha(state::OVER_ALPHA)));
        let depth = state::depth(depth_format, gpu::vk::CompareOp::GREATER_OR_EQUAL, false);
        let pipeline = pipeline::create(
            gfx,
            "anvil_gfx_lava",
            shader,
            "vertex",
            Some("fragment"),
            &[vertex_layout()],
            &target,
            Some(depth),
            state::prim(gpu::vk::CullModeFlags::NONE, gpu::vk::FrontFace::CLOCKWISE),
        );
        Ok(Self { pipeline })
    }
}

#[repr(C)]
#[derive(Copy, Clone, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct LavaParams {
    pub(super) surface: [f32; 4],
    pub(super) water_color: [f32; 4],
    pub(super) tex_scale_dir: [f32; 4],
    pub(super) scroll_time: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct LavaPush {
    pub(super) view: u64,
    pub(super) globals: u64,
    pub(super) draws: u64,
    pub(super) env: u64,
    pub(super) material: u64,
}

/// The shader's `LavaMaterial`: params, the bindless indices of the noise, lava, lava normal, ash and ash normal
/// textures, and their sampler indices in the same order.
#[repr(C)]
#[derive(Copy, Clone, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct LavaMaterialRecord {
    pub(super) params: LavaParams,
    pub(super) noise: u32,
    pub(super) lava: u32,
    pub(super) lava_normal: u32,
    pub(super) ash: u32,
    pub(super) ash_normal: u32,
    pub(super) smp: [u32; 5],
    pub(super) _pad: [u32; 2],
}

#[derive(Default)]
pub struct LavaFrame {
    materials: HashMap<AssetId<WaterMaterial>, CachedMaterial>,
    scratch: Vec<DrawData>,
    draws: Vec<(AssetId<anvil_scene::mesh::Mesh>, u64)>,
    push: Option<LavaPush>,
}

type CachedMaterial = state::MaterialBuffer<LavaMaterialRecord>;

impl LavaFrame {
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn prepare(
        &mut self,
        gfx: &gpu::Device,
        arena: &mut gpu::FrameArena,
        addrs: ViewAddrs,
        view: &ViewUniform,
        draws: &[WaterDraw],
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<WaterMaterial>,
        env: u64,
        default_bones: gpu::Buffer,
    ) {
        self.draws.clear();
        self.scratch.clear();
        self.push = None;
        self.materials.retain(|id, m| {
            let live = materials.get(*id).is_some_and(|mat| mat.is_lava);
            if !live {
                gfx.destroy_buffer(m.buffer);
            }
            live
        });
        let bones = gfx.buffer_address(default_bones);
        let frustum = super::world::view_frustum(view);
        for draw in draws {
            let Some(mat) = materials.get(draw.material) else {
                continue;
            };
            let Some(mesh) = meshes.get(draw.mesh) else {
                continue;
            };
            if !mat.is_lava || !super::water::visible(draw, mesh.bounds, &frustum) {
                continue;
            }
            let [
                Some(noise),
                Some(lava),
                Some(lava_normal),
                Some(ash),
                Some(ash_normal),
            ] = [
                textures.get(mat.noise.id()),
                textures.get(mat.lava.id()),
                textures.get(mat.lava_normal.id()),
                textures.get(mat.ash.id()),
                textures.get(mat.ash_normal.id()),
            ]
            else {
                continue;
            };
            let images = [noise, lava, lava_normal, ash, ash_normal];
            let u = &mat.params;
            let record = LavaMaterialRecord {
                params: LavaParams {
                    surface: u.surface.to_array(),
                    water_color: u.water_color.to_array(),
                    tex_scale_dir: u.tex_scale_dir.to_array(),
                    scroll_time: u.scroll_time.to_array(),
                },
                noise: noise.view_index,
                lava: lava.view_index,
                lava_normal: lava_normal.view_index,
                ash: ash.view_index,
                ash_normal: ash_normal.view_index,
                smp: images.map(|image| image.sampler_index),
                _pad: [0; 2],
            };
            let address = state::upload_material(
                gfx,
                "anvil_gfx_lava_material",
                &mut self.materials,
                draw.material,
                record,
                0,
            );
            self.scratch.push(DrawData {
                world_from_local: draw.world_from_local,
                bones,
                tag: u32::MAX,
                bone_count: 1,
            });
            self.draws.push((draw.mesh, address));
        }
        if !self.draws.is_empty() {
            self.push = Some(LavaPush {
                view: addrs.view,
                globals: addrs.globals,
                draws: arena.push_slice(&self.scratch).address,
                env,
                material: 0,
            });
        }
    }

    /// Whether [`Self::record`] draws nothing.
    pub fn is_empty(&self) -> bool {
        self.push.is_none() || self.draws.is_empty()
    }

    /// The lava's draws into `pass` (a read-only-depth overlay pass, [`state::begin_overlay`]).
    pub fn record(&self, pass: &mut gpu::RenderPass<'_>, p: &LavaPipelines, meshes: &GpuMeshes) {
        let Some(mut push) = self.push else {
            return;
        };
        pass.set_pipeline(p.pipeline);
        pass.push(0, &push);
        for (i, (mesh, material)) in self.draws.iter().enumerate() {
            let Some(gpu) = meshes.get(*mesh) else {
                continue;
            };
            if *material != push.material {
                push.material = *material;
                pass.push(core::mem::offset_of!(LavaPush, material) as u32, material);
            }
            pass.set_vertex_buffer(0, gpu.vertex_buffer.range(0));
            pass.set_index_buffer(gpu.index_buffer.range(0), gpu.index_format);
            pass.draw_indexed(0..gpu.index_count, 0, i as u32..i as u32 + 1);
        }
    }
}
