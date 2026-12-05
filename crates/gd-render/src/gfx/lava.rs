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

use super::water::WaterDraw;
use crate::water::WaterMaterial;
use anvil_gfx::device::GfxDevice;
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
        gfx: &GfxDevice,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_lava", &[])?;
        let blend = Some(gpu::BlendState {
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
            depth_write_enabled: false,
            depth_compare: gpu::vk::CompareOp::GREATER_OR_EQUAL,
            bias: gpu::DepthBiasState::default(),
        };
        let pipeline = pipeline::create(
            gfx,
            "anvil_gfx_lava",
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

struct CachedMaterial {
    buffer: gpu::Buffer,
    record: LavaMaterialRecord,
    _views: [gpu::TextureView; 5],
}

impl LavaFrame {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        gfx: &GfxDevice,
        arena: &mut gpu::FrameArena,
        addrs: ViewAddrs,
        view: &ViewUniform,
        draws: &[WaterDraw],
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<WaterMaterial>,
        env: u64,
        default_bones: &gpu::Buffer,
    ) {
        self.draws.clear();
        self.scratch.clear();
        self.push = None;
        self.materials
            .retain(|id, _| materials.get(*id).is_some_and(|mat| mat.is_lava));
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
                noise: noise.view.index(),
                lava: lava.view.index(),
                lava_normal: lava_normal.view.index(),
                ash: ash.view.index(),
                ash_normal: ash_normal.view.index(),
                smp: images.map(|image| image.sampler_index),
                _pad: [0; 2],
            };
            let address = match self.materials.get_mut(&draw.material) {
                Some(cached) => {
                    if cached.record != record {
                        gfx.device
                            .write_buffer(&cached.buffer, 0, bytemuck::bytes_of(&record));
                        cached._views = images.map(|image| image.view.clone());
                        cached.record = record;
                    }
                    cached.buffer.address()
                }
                None => {
                    let buffer = gfx.device.create_buffer_init(&gpu::BufferInitDescriptor {
                        label: Some("anvil_gfx_lava_material"),
                        contents: bytemuck::bytes_of(&record),
                        usage: gpu::BufferUsages::COPY_DST,
                    });
                    let address = buffer.address();
                    self.materials.insert(
                        draw.material,
                        CachedMaterial {
                            buffer,
                            record,
                            _views: images.map(|image| image.view.clone()),
                        },
                    );
                    address
                }
            };
            self.scratch.push(DrawData {
                world_from_local: draw.world_from_local,
                bones: default_bones.address(),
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

    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: &gpu::TextureView,
        depth: &gpu::TextureView,
        p: &LavaPipelines,
        meshes: &GpuMeshes,
        load: gpu::Load<[f32; 4]>,
    ) {
        let Some(mut push) = self.push else {
            return;
        };
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[],
            colors: &[gpu::Attachment {
                view: target,
                load,
                store: true,
            }],
            depth: Some(gpu::DepthAttachment {
                view: depth,
                load: gpu::Load::Load,
                store: true,
                read_only: false,
            }),
        });
        pass.set_pipeline(&p.pipeline);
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
