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

use super::state;
use crate::render::envmap::EnvmapMaterial;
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
#[allow(clippy::type_complexity)] // engine system params / bundled query tuples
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
        gfx: &gpu::Device,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_envmap", &[])?;
        let targets = state::target(format, Some(state::src_alpha(state::KEEP_ALPHA)));
        let depth = state::depth(depth_format, gpu::vk::CompareOp::GREATER_OR_EQUAL, false);
        let pipeline = pipeline::create(
            gfx,
            "anvil_gfx_envmap",
            shader,
            "vertex",
            Some("fragment"),
            &[vertex_layout()],
            &targets,
            Some(depth),
            state::prim(gpu::vk::CullModeFlags::BACK, gpu::vk::FrontFace::CLOCKWISE),
        );
        Ok(Self { pipeline })
    }
}

struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    material: u64,
}

type CachedMaterial = state::MaterialBuffer<EnvmapGpuMaterial>;

#[derive(Default)]
pub struct EnvmapFrame {
    materials: HashMap<AssetId<EnvmapMaterial>, CachedMaterial>,
    used_materials: HashSet<AssetId<EnvmapMaterial>>,
    draws: Vec<RecordedDraw>,
    records: Vec<DrawData>,
    push: Option<EnvmapPush>,
}

impl EnvmapFrame {
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn prepare(
        &mut self,
        gfx: &gpu::Device,
        arena: &mut gpu::FrameArena,
        addrs: ViewAddrs,
        draws: &[EnvmapDraw],
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<EnvmapMaterial>,
        stamps: &state::Stamps<EnvmapMaterial>,
        default_bones: gpu::Buffer,
    ) {
        self.draws.clear();
        self.records.clear();
        self.push = None;
        self.used_materials.clear();
        self.used_materials
            .extend(draws.iter().map(|draw| draw.material));
        self.materials.retain(|id, m| {
            let used = self.used_materials.contains(id);
            if !used {
                gfx.destroy_buffer(m.buffer);
            }
            used
        });
        if draws.is_empty() {
            return;
        }
        let bones = gfx.buffer_address(default_bones);
        for draw in draws {
            if meshes.get(draw.mesh).is_none() {
                continue;
            }
            let Some(material) =
                self.material_address(gfx, textures, materials, stamps, draw.material)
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
        gfx: &gpu::Device,
        textures: &GpuTextures,
        materials: &Assets<EnvmapMaterial>,
        stamps: &state::Stamps<EnvmapMaterial>,
        id: AssetId<EnvmapMaterial>,
    ) -> Option<u64> {
        if let Some(cached) = self.materials.get(&id)
            && stamps.is_fresh(id, cached.checked)
        {
            return Some(gfx.buffer_address(cached.buffer));
        }
        let found = materials
            .get(id)
            .and_then(|mat| Some((textures.get(mat.base.id())?, textures.get(mat.envmap.id())?)));
        let Some((base, env)) = found else {
            if let Some(m) = self.materials.remove(&id) {
                gfx.destroy_buffer(m.buffer);
            }
            return None;
        };
        let record = EnvmapGpuMaterial {
            base: base.view_index,
            env: env.view_index,
            base_smp: base.sampler_index,
            env_smp: env.sampler_index,
        };
        Some(state::upload_material(
            gfx,
            "anvil_gfx_envmap_material",
            &mut self.materials,
            id,
            record,
            stamps.frame(),
        ))
    }

    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: gpu::TextureView,
        depth: gpu::TextureView,
        p: &EnvmapPipelines,
        meshes: &GpuMeshes,
    ) {
        let Some(mut push) = self.push else {
            return;
        };
        if self.draws.is_empty() {
            return;
        }
        let mut pass = state::begin_scene(
            encoder,
            &[],
            target,
            gpu::Load::Load,
            depth,
            gpu::Load::Load,
        );
        pass.set_pipeline(p.pipeline);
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
