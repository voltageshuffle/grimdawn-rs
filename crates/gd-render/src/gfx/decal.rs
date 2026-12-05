//! The ground decal drawer on the gfx layer: the projected decal geometry of `crate::decal`
//! (terrain/mesh projections, particle quads) drawn through the port's own pipelines.
//!
//! The CPU side builds `DecalMaterial` layers with their opacity in the entity's `MeshTag` (`decal::alpha_tag`);
//! one persistent record per layer material (see `gd_decal.slang`) and one [`DrawData`] per visible draw go into the
//! frame arena.
//!
//! Decals are alpha-blended over the lit ground, depth-tested but never depth-writing (the base
//! layer before SSAO; the additive glow layer after). The fade (record opacity, timing ramps,
//! particle ring alpha) rides in the mesh tag; distance/angle culling is CPU-side
//! (`DecalRecord::min_normal_y` at projection time). Pipeline variants: lit base (SrcAlpha /
//! OneMinusSrcAlpha), additive premultiplied (glow + selfillum, One / One). Gamma-space, raw
//! UNORM sampling. No shadow taps.

use alloc::vec::Vec;

use anvil_gfx::gpu;
use anvil_platform::collections::{HashMap, HashSet};
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::Mat4;

use crate::decal::DecalMaterial;
use anvil_gfx::device::GfxDevice;
use anvil_gfx::mesh::{GpuMeshes, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{DrawData, ViewAddrs, ViewUniform};

/// A decal draw item; the opacity tag is `decal::alpha_tag`: the f32 bits of `1 − opacity`.
pub struct DecalDraw {
    pub mesh: AssetId<anvil_scene::mesh::Mesh>,
    pub material: AssetId<DecalMaterial>,
    pub world_from_local: Mat4,
    pub tag: u32,
    /// Additive glow / self-illumination: drawn after the base layers.
    pub late: bool,
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct DecalPush {
    pub(super) view: u64,
    pub(super) globals: u64,
    pub(super) draws: u64,
    pub(super) env: u64,
    pub(super) material: u64,
}

#[repr(C)]
#[derive(Copy, Clone, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct DecalGpuParams {
    pub(super) variant_offset: f32,
    pub(super) variant_scale: f32,
    pub(super) glow: f32,
    pub(super) bump: f32,
    pub(super) unlit: f32,
    pub(super) _pad: [f32; 3],
}

impl From<&crate::decal::DecalParams> for DecalGpuParams {
    fn from(p: &crate::decal::DecalParams) -> Self {
        Self {
            variant_offset: p.variant_offset,
            variant_scale: p.variant_scale,
            glow: p.glow,
            bump: p.bump,
            unlit: p.unlit,
            _pad: [0.0; 3],
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct DecalGpuMaterial {
    pub(super) params: DecalGpuParams,
    pub(super) base: u32,
    pub(super) bump: u32,
    pub(super) base_smp: u32,
    pub(super) bump_smp: u32,
}

/// The pipeline variant: `false` = the lit base (alpha blend), `true` = the additive premultiplied
/// layers (decal_glow / decal_selfillum).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct DecalVariant {
    additive: bool,
}

pub struct DecalPipelines {
    variants: HashMap<DecalVariant, gpu::RenderPipeline>,
}

impl DecalPipelines {
    pub fn new(
        gfx: &GfxDevice,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_decal", &[])?;
        let mut variants = HashMap::default();
        for additive in [false, true] {
            // Base: SrcAlpha / OneMinusSrcAlpha. Glow/selfillum: premultiplied additive (One/One),
            // the shader returns rgb × alpha with alpha 0. Target alpha is kept either way.
            let src = if additive {
                gpu::vk::BlendFactor::ONE
            } else {
                gpu::vk::BlendFactor::SRC_ALPHA
            };
            let dst = if additive {
                gpu::vk::BlendFactor::ONE
            } else {
                gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA
            };
            let blend = gpu::BlendState {
                color: gpu::BlendComponent {
                    src_factor: src,
                    dst_factor: dst,
                    operation: gpu::vk::BlendOp::ADD,
                },
                alpha: gpu::BlendComponent {
                    src_factor: gpu::vk::BlendFactor::ZERO,
                    dst_factor: gpu::vk::BlendFactor::ONE,
                    operation: gpu::vk::BlendOp::ADD,
                },
            };
            let target = [Some(gpu::ColorTargetState {
                format,
                blend: Some(blend),
                write_mask: gpu::ColorWrites::ALL,
            })];
            let depth = gpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: false,
                depth_compare: gpu::vk::CompareOp::GREATER_OR_EQUAL,
                // Reverse Z: a positive bias moves the decal toward the camera, so the ground it lies
                // on never clips it (the terrain vertices are lifted
                // in decal.rs, the mesh faces pushed 0.001 along their normals).
                bias: gpu::DepthBiasState {
                    constant: 4,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            };
            let p = pipeline::create(
                gfx,
                "anvil_gfx_decal",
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
            variants.insert(DecalVariant { additive }, p);
        }
        Ok(Self { variants })
    }
}

struct CachedMaterial {
    buffer: gpu::Buffer,
    record: DecalGpuMaterial,
    _base: gpu::TextureView,
    _bump: gpu::TextureView,
    checked: u32,
}

#[derive(Default)]
pub struct DecalFrame {
    materials: HashMap<AssetId<DecalMaterial>, CachedMaterial>,
    used_materials: HashSet<AssetId<DecalMaterial>>,
    draws: Vec<RecordedDraw>,
    records: Vec<DrawData>,
    push: Option<DecalPush>,
    epoch: u32,
}

struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    variant: DecalVariant,
    material: u64,
}

impl DecalFrame {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        gfx: &GfxDevice,
        arena: &mut gpu::FrameArena,
        addrs: ViewAddrs,
        view: &ViewUniform,
        draws: &[DecalDraw],
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<DecalMaterial>,
        env: u64,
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
        let frustum = super::world::view_frustum(view);
        let bones = default_bones.address();
        for draw in draws {
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            if !super::world::bounds_visible(gpu.bounds, draw.world_from_local, &frustum) {
                continue;
            }
            let Some(mat) = materials.get(draw.material) else {
                self.materials.remove(&draw.material);
                continue;
            };
            let Some(material) = self.material_address(gfx, textures, mat, draw.material) else {
                continue;
            };
            self.records.push(DrawData {
                world_from_local: draw.world_from_local,
                bones,
                tag: draw.tag,
                bone_count: 1,
            });
            let additive = mat.params.glow > 0.0 || mat.params.unlit > 0.5;
            self.draws.push(RecordedDraw {
                mesh: draw.mesh,
                variant: DecalVariant { additive },
                material,
            });
        }
        if self.records.is_empty() {
            return;
        }
        self.push = Some(DecalPush {
            view: addrs.view,
            globals: addrs.globals,
            draws: arena.push_slice(&self.records).address,
            env,
            material: 0,
        });
    }

    /// The device address of `id`'s record buffer, creating the record on first use and refreshing it (once per
    /// `prepare`) when its textures or params changed. `None` while the base texture is not uploaded.
    fn material_address(
        &mut self,
        gfx: &GfxDevice,
        textures: &GpuTextures,
        mat: &DecalMaterial,
        id: AssetId<DecalMaterial>,
    ) -> Option<u64> {
        if let Some(cached) = self.materials.get(&id)
            && cached.checked == self.epoch
        {
            return Some(cached.buffer.address());
        }
        let Some(base) = textures.get(mat.texture.id()) else {
            self.materials.remove(&id);
            return None;
        };
        let bump = textures.get(mat.bump.id()).unwrap_or(base);
        let record = DecalGpuMaterial {
            params: DecalGpuParams::from(&mat.params),
            base: base.view.index(),
            bump: bump.view.index(),
            base_smp: base.sampler_index,
            bump_smp: bump.sampler_index,
        };
        let epoch = self.epoch;
        match self.materials.get_mut(&id) {
            Some(cached) => {
                if cached.record != record {
                    gfx.device
                        .write_buffer(&cached.buffer, 0, bytemuck::bytes_of(&record));
                    cached.record = record;
                    cached._base = base.view.clone();
                    cached._bump = bump.view.clone();
                }
                cached.checked = epoch;
                Some(cached.buffer.address())
            }
            None => {
                let buffer = gfx.device.create_buffer_init(&gpu::BufferInitDescriptor {
                    label: Some("anvil_gfx_decal_material"),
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
                        _bump: bump.view.clone(),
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
        p: &DecalPipelines,
        meshes: &GpuMeshes,
        load: gpu::Load<[f32; 4]>,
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
                    core::mem::offset_of!(DecalPush, material) as u32,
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
