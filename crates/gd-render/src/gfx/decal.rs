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
//! UNORM sampling. No shadow taps. Each draw carries the mask of the env lights whose sphere meets its bounds
//! ([`super::world::light_mask`]); the fragment shader walks only those bits.

use alloc::vec::Vec;

use anvil_gfx::gpu;
use anvil_platform::collections::{HashMap, HashSet};
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::Mat4;

use super::state;
use crate::decal::DecalMaterial;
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
    /// The per-draw point-light masks (`[u32; 2]` per draw, bit i = env light i may reach the draw).
    pub(super) light_masks: u64,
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

/// The pipelines by variant: `[false]` = the lit base (alpha blend), `[true]` = the additive premultiplied
/// layers (decal_glow / decal_selfillum).
pub struct DecalPipelines {
    variants: [gpu::RenderPipeline; 2],
}

impl DecalPipelines {
    pub fn new(
        gfx: &gpu::Device,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_decal", &[])?;
        let mut variants = [None; 2];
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
            let target = state::target(format, Some(state::blend(src, dst, state::KEEP_ALPHA)));
            let mut depth = state::depth(depth_format, gpu::vk::CompareOp::GREATER_OR_EQUAL, false);
            // Reverse Z: a positive bias moves the decal toward the camera, so the ground it lies on never
            // clips it (terrain vertices are lifted in `crate::decal`, mesh faces pushed 0.001 along their normals).
            depth.bias = gpu::DepthBiasState {
                constant: 4,
                slope_scale: 2.0,
                clamp: 0.0,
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
                state::prim(gpu::vk::CullModeFlags::NONE, gpu::vk::FrontFace::CLOCKWISE),
            );
            variants[usize::from(additive)] = Some(p);
        }
        Ok(Self {
            variants: variants.map(|p| p.expect("both variants built")),
        })
    }
}

type CachedMaterial = state::MaterialBuffer<DecalGpuMaterial>;

#[derive(Default)]
pub struct DecalFrame {
    materials: HashMap<AssetId<DecalMaterial>, CachedMaterial>,
    used_materials: HashSet<AssetId<DecalMaterial>>,
    draws: Vec<RecordedDraw>,
    records: Vec<DrawData>,
    /// The point lights each record's draw can reach ([`super::world::light_mask`]).
    light_masks: Vec<[u32; 2]>,
    push: Option<DecalPush>,
}

struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    /// The additive variant ([`DecalPipelines`]).
    additive: bool,
    material: u64,
}

impl DecalFrame {
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn prepare(
        &mut self,
        gfx: &gpu::Device,
        arena: &mut gpu::FrameArena,
        addrs: ViewAddrs,
        view: &ViewUniform,
        draws: &[DecalDraw],
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<DecalMaterial>,
        stamps: &state::Stamps<DecalMaterial>,
        env: u64,
        // The CPU copy of the env record for the point-light masks; empty: every light may reach every decal (views
        // whose shading never reads the point lights).
        lights: &[[f32; 4]],
        default_bones: gpu::Buffer,
    ) {
        self.draws.clear();
        self.records.clear();
        self.light_masks.clear();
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
        let frustum = super::world::view_frustum(view);
        let bones = gfx.buffer_address(default_bones);
        // The last draw's material: consecutive decals of one layer share it.
        let mut last_material: Option<(AssetId<DecalMaterial>, u64)> = None;
        for draw in draws {
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            if !super::world::bounds_visible(gpu.bounds, draw.world_from_local, &frustum) {
                continue;
            }
            let Some(mat) = materials.get(draw.material) else {
                if let Some(m) = self.materials.remove(&draw.material) {
                    gfx.destroy_buffer(m.buffer);
                }
                last_material = None;
                continue;
            };
            let material = match last_material {
                Some((id, address)) if id == draw.material => address,
                _ => {
                    let Some(address) =
                        self.material_address(gfx, textures, stamps, mat, draw.material)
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
                tag: draw.tag,
                bone_count: 1,
            });
            self.light_masks.push(super::world::light_mask(
                lights,
                gpu.bounds,
                draw.world_from_local,
            ));
            let additive = mat.params.glow > 0.0 || mat.params.unlit > 0.5;
            self.draws.push(RecordedDraw {
                mesh: draw.mesh,
                additive,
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
            light_masks: arena.push_slice(&self.light_masks).address,
        });
    }

    /// The device address of `id`'s record buffer, creating the record on first use and refreshing it when its
    /// textures or params changed. `None` while the base texture is not uploaded.
    fn material_address(
        &mut self,
        gfx: &gpu::Device,
        textures: &GpuTextures,
        stamps: &state::Stamps<DecalMaterial>,
        mat: &DecalMaterial,
        id: AssetId<DecalMaterial>,
    ) -> Option<u64> {
        if let Some(cached) = self.materials.get(&id)
            && stamps.is_fresh(id, cached.checked)
        {
            return Some(gfx.buffer_address(cached.buffer));
        }
        let Some(base) = textures.get(mat.texture.id()) else {
            if let Some(m) = self.materials.remove(&id) {
                gfx.destroy_buffer(m.buffer);
            }
            return None;
        };
        let bump = textures.get(mat.bump.id()).unwrap_or(base);
        let record = DecalGpuMaterial {
            params: DecalGpuParams::from(&mat.params),
            base: base.view_index,
            bump: bump.view_index,
            base_smp: base.sampler_index,
            bump_smp: bump.sampler_index,
        };
        Some(state::upload_material(
            gfx,
            "anvil_gfx_decal_material",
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
        p: &DecalPipelines,
        meshes: &GpuMeshes,
        load: gpu::Load<[f32; 4]>,
    ) {
        if self.is_empty() {
            return;
        }
        let mut pass = state::begin_overlay(encoder, &[], target, load, depth);
        self.record(&mut pass, p, meshes);
    }

    /// Whether [`Self::record`] draws nothing.
    pub fn is_empty(&self) -> bool {
        self.push.is_none() || self.draws.is_empty()
    }

    /// The decals' draws into `pass` (a read-only-depth overlay pass, [`state::begin_overlay`]).
    pub fn record(&self, pass: &mut gpu::RenderPass<'_>, p: &DecalPipelines, meshes: &GpuMeshes) {
        let Some(mut push) = self.push else {
            return;
        };
        let mut current = 0u64;
        let mut current_pipeline: Option<bool> = None;
        for (i, draw) in self.draws.iter().enumerate() {
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            if current_pipeline != Some(draw.additive) {
                pass.set_pipeline(p.variants[usize::from(draw.additive)]);
                current_pipeline = Some(draw.additive);
            }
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
