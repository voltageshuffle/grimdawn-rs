//! The Shattered Realm portal environment-map drawer. The caller collects visible portal meshes
//! for the main view in transparent back-to-front order; they are not drawn in the glow view.
//! The base texture modulates a reflected cube map. Colour blends SrcAlpha / OneMinusSrcAlpha,
//! with back-face culling and reverse-Z depth testing, but no depth writes.

use alloc::vec::Vec;

use anvil_ecs::prelude::Query;
use anvil_platform::collections::{HashMap, HashSet};
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::{Mat4, Vec3};
use anvil_scene::transform::GlobalTransform;

use crate::render::envmap::EnvmapMaterial;
use anvil_gfx::device::GfxDevice;
use anvil_gfx::gpu;
use anvil_gfx::material::MeshMaterial3d;
use anvil_gfx::mesh::{GpuMeshes, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{DrawData, ViewAddrs};

pub struct EnvmapDraw {
    pub mesh: AssetId<anvil_scene::mesh::Mesh>,
    pub material: AssetId<EnvmapMaterial>,
    pub world_from_local: Mat4,
}

/// Collect visible layer-zero portals and sort them back-to-front by entity origin.
#[allow(clippy::type_complexity)]
pub fn collect(
    meshes: &Query<(
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &MeshMaterial3d<EnvmapMaterial>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&anvil_scene::visibility::RenderLayers>,
    )>,
    camera_position: Vec3,
    out: &mut Vec<EnvmapDraw>,
) {
    let main_layer = anvil_scene::visibility::RenderLayers::default();
    out.clear();
    out.extend(
        meshes
            .iter()
            .filter(|(_, _, _, vis, inherited, layers)| {
                !matches!(vis, Some(crate::prelude::Visibility::Hidden))
                    && inherited.is_none_or(|v| v.get())
                    && layers.is_none_or(|l| l.intersects(&main_layer))
            })
            .map(|(mesh, transform, material, _, _, _)| EnvmapDraw {
                mesh: mesh.0.id(),
                material: material.0.id(),
                world_from_local: transform.to_matrix(),
            }),
    );
    out.sort_by(|a, b| {
        let a_distance = a
            .world_from_local
            .w_axis
            .truncate()
            .distance_squared(camera_position);
        let b_distance = b
            .world_from_local
            .w_axis
            .truncate()
            .distance_squared(camera_position);
        b_distance.total_cmp(&a_distance)
    });
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct EnvmapPush {
    pub(super) view: u64,
    pub(super) draws: u64,
    pub(super) material: u64,
}

#[repr(C)]
#[derive(Copy, Clone, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct EnvmapGpuMaterial {
    pub(super) base: u32,
    pub(super) env: u32,
    pub(super) base_smp: u32,
    pub(super) env_smp: u32,
}

pub struct EnvmapPipelines {
    pipeline: gpu::RenderPipeline,
}

impl EnvmapPipelines {
    pub fn new(
        gfx: &GfxDevice,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_envmap", &[])?;
        let blend = gpu::BlendState {
            color: gpu::BlendComponent {
                src_factor: gpu::vk::BlendFactor::SRC_ALPHA,
                dst_factor: gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
                operation: gpu::vk::BlendOp::ADD,
            },
            alpha: gpu::BlendComponent {
                src_factor: gpu::vk::BlendFactor::ZERO,
                dst_factor: gpu::vk::BlendFactor::ONE,
                operation: gpu::vk::BlendOp::ADD,
            },
        };
        let targets = [Some(gpu::ColorTargetState {
            format,
            blend: Some(blend),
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
            "anvil_gfx_envmap",
            shader,
            "vertex",
            Some("fragment"),
            &[vertex_layout()],
            &targets,
            Some(depth),
            gpu::PrimitiveState {
                topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
                cull_mode: gpu::vk::CullModeFlags::BACK,
                front_face: gpu::vk::FrontFace::CLOCKWISE,
            },
        );
        Ok(Self { pipeline })
    }
}

struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    material: u64,
}

struct CachedMaterial {
    buffer: gpu::Buffer,
    record: EnvmapGpuMaterial,
    _base: gpu::TextureView,
    _env: gpu::TextureView,
    checked: u32,
}

#[derive(Default)]
pub struct EnvmapFrame {
    materials: HashMap<AssetId<EnvmapMaterial>, CachedMaterial>,
    used_materials: HashSet<AssetId<EnvmapMaterial>>,
    draws: Vec<RecordedDraw>,
    records: Vec<DrawData>,
    push: Option<EnvmapPush>,
    epoch: u32,
}

impl EnvmapFrame {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        gfx: &GfxDevice,
        arena: &mut gpu::FrameArena,
        addrs: ViewAddrs,
        draws: &[EnvmapDraw],
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<EnvmapMaterial>,
        default_bones: &gpu::Buffer,
    ) {
        self.draws.clear();
        self.records.clear();
        self.push = None;
        self.used_materials.clear();
        self.used_materials
            .extend(draws.iter().map(|draw| draw.material));
        self.materials
            .retain(|id, _| self.used_materials.contains(id));
        if draws.is_empty() {
            return;
        }
        self.epoch = self.epoch.wrapping_add(1);
        let bones = default_bones.address();
        for draw in draws {
            if meshes.get(draw.mesh).is_none() {
                continue;
            }
            let Some(material) = self.material_address(gfx, textures, materials, draw.material)
            else {
                continue;
            };
            self.records.push(DrawData {
                world_from_local: draw.world_from_local,
                bones,
                tag: 0,
                bone_count: 1,
            });
            self.draws.push(RecordedDraw {
                mesh: draw.mesh,
                material,
            });
        }
        if self.records.is_empty() {
            return;
        }
        self.push = Some(EnvmapPush {
            view: addrs.view,
            draws: arena.push_slice(&self.records).address,
            material: 0,
        });
    }

    fn material_address(
        &mut self,
        gfx: &GfxDevice,
        textures: &GpuTextures,
        materials: &Assets<EnvmapMaterial>,
        id: AssetId<EnvmapMaterial>,
    ) -> Option<u64> {
        if let Some(cached) = self.materials.get(&id)
            && cached.checked == self.epoch
        {
            return Some(cached.buffer.address());
        }
        let found = materials
            .get(id)
            .and_then(|mat| Some((textures.get(mat.base.id())?, textures.get(mat.envmap.id())?)));
        let Some((base, env)) = found else {
            self.materials.remove(&id);
            return None;
        };
        let record = EnvmapGpuMaterial {
            base: base.view.index(),
            env: env.view.index(),
            base_smp: base.sampler_index,
            env_smp: env.sampler_index,
        };
        let epoch = self.epoch;
        match self.materials.get_mut(&id) {
            Some(cached) => {
                if cached.record != record {
                    gfx.device
                        .write_buffer(&cached.buffer, 0, bytemuck::bytes_of(&record));
                    cached.record = record;
                    cached._base = base.view.clone();
                    cached._env = env.view.clone();
                }
                cached.checked = epoch;
                Some(cached.buffer.address())
            }
            None => {
                let buffer = gfx.device.create_buffer_init(&gpu::BufferInitDescriptor {
                    label: Some("anvil_gfx_envmap_material"),
                    contents: bytemuck::bytes_of(&record),
                    usage: gpu::BufferUsages::COPY_DST,
                });
                let address = buffer.address();
                self.materials.insert(
                    id,
                    CachedMaterial {
                        buffer,
                        record,
                        _base: base.view.clone(),
                        _env: env.view.clone(),
                        checked: epoch,
                    },
                );
                Some(address)
            }
        }
    }

    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: &gpu::TextureView,
        depth: &gpu::TextureView,
        p: &EnvmapPipelines,
        meshes: &GpuMeshes,
    ) {
        let Some(mut push) = self.push else {
            return;
        };
        if self.draws.is_empty() {
            return;
        }
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[],
            colors: &[gpu::Attachment {
                view: target,
                load: gpu::Load::Load,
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
        let mut current = 0u64;
        for (i, draw) in self.draws.iter().enumerate() {
            let Some(mesh) = meshes.get(draw.mesh) else {
                continue;
            };
            if current == 0 {
                push.material = draw.material;
                pass.push(0, &push);
                current = draw.material;
            } else if draw.material != current {
                pass.push(
                    core::mem::offset_of!(EnvmapPush, material) as u32,
                    &draw.material,
                );
                current = draw.material;
            }
            pass.set_vertex_buffer(0, mesh.vertex_buffer.range(0));
            pass.set_index_buffer(mesh.index_buffer.range(0), mesh.index_format);
            pass.draw_indexed(0..mesh.index_count, 0, i as u32..i as u32 + 1);
        }
    }
}
