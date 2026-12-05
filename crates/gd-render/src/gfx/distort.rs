//! The distortion producer on the gfx layer (`crate::render::distort`,
//! `GraphicsMTRenderer::RenderPostObjects`): after the scene passes and the glow
//! composite, copy the HDR frame and draw the `postObjectRenderStyle` group
//! (`DistortMaterial::post_object` meshes) over the copy, then copy again and draw the
//! `postRenderStyle` group (every other distort mesh + the `particledistort*` emitters).
//! The resolved copy feeds [`PostChain::record_distort`](super::post::PostChain::record_distort),
//! which replaces the frame with it before the tonemap.
//!
//! All passes blend One / InvSrcAlpha (the particles One / Zero), depth tested against the scene, never written; alpha
//! write off. The `*wiggle*` meshes move their vertices by the foliage wind (the GD_WIND shader def).
//!
//! PORT: the refracted frame is the producer's own HDR copy, drawn into directly (the resolved-frame contract
//! `gfx::post` takes), so the chain needs no second pass.
//!
//! Skinned distort meshes (`*skinned*.ssh`, e.g. the Crucible's ghost merchants) are drawn with their
//! skeleton's palette (the `SKINNED` variant of `gd_distort_mesh`); [`DistortFrame`] holds the palettes.
//!
//! Bindless: both programs take a `DistortPush` (view, globals, the frame's per-draw record array,
//! the mesh material record, the frame copy's texture index). Mesh draws are `DrawData` records and
//! persistent per-material `DistortMeshMaterial` buffers (rewritten on change, holding the views they
//! index); particle draws are `DistortParticleDraw` records pointing at the emitter's data in the
//! frame arena. The draw's record index is its `firstInstance`.

use alloc::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_gfx::material::MeshMaterial3d;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::{Mat4, Vec4};
use anvil_scene::transform::GlobalTransform;
use gd_formats::pfx::Blend;

use crate::fx::render::ParticleMaterial;
use crate::render::distort::{DistortMaterial, PostObjectStyle};
use anvil_gfx::buffer::ShaderBufferFrame;
use anvil_gfx::device::GfxDevice;
use anvil_gfx::gpu;
use anvil_gfx::mesh::{GpuMeshes, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{DrawData, ViewAddrs, ViewUniform};

pub struct DistortDraw {
    pub mesh: AssetId<anvil_scene::mesh::Mesh>,
    pub world_from_local: Mat4,
    pub kind: DistortKind,
    /// The `postObjectRenderStyle` group (drawn first, over its own frame copy).
    pub post_object: bool,
    /// A skinned mesh: (first matrix, count) of its palette in the caller's bone slice.
    pub bones: Option<(u32, u32)>,
}

pub enum DistortKind {
    Mesh(AssetId<DistortMaterial>),
    Particles(AssetId<ParticleMaterial>),
}

/// The window view's distortion draws with the bone palettes of its skinned meshes, rebuilt in place every frame.
#[derive(Default)]
pub struct DistortFrame {
    pub draws: Vec<DistortDraw>,
    pub bones: Vec<Mat4>,
    /// Skeleton (first joint) → its range in `bones`: the parts of one skeleton share a palette.
    skeletons: HashMap<Entity, (u32, u32)>,
}

/// Collect the scene's distortion draws: the `DistortMaterial` meshes (split by
/// [`PostObjectStyle`], as `hold_distortion`) and the `Blend::Distort` emitters
/// (`postRenderStyle`). Meshes keep their query order (the engine's sorted phase);
/// emitters follow, sorted by shader queue order then emitter index.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub fn collect(
    meshes: &Query<(
        Entity,
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &MeshMaterial3d<DistortMaterial>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
        Option<&anvil_scene::visibility::RenderLayers>,
        Option<&anvil_scene::skin::SkinnedMesh>,
        Has<PostObjectStyle>,
    )>,
    fx_meshes: &Query<(
        &anvil_scene::mesh::Mesh3d,
        &GlobalTransform,
        &MeshMaterial3d<ParticleMaterial>,
        Option<&crate::prelude::Visibility>,
        Option<&anvil_scene::visibility::InheritedVisibility>,
    )>,
    fx_materials: &Assets<ParticleMaterial>,
    palettes: &Query<&crate::model::SkinPalette>,
    joints: &Query<&GlobalTransform>,
    bindposes: &Assets<anvil_scene::skin::SkinnedMeshInverseBindposes>,
    out: &mut DistortFrame,
) {
    out.draws.clear();
    out.bones.clear();
    out.skeletons.clear();
    for (_e, mesh3d, gt, mat, vis, ivis, layers, skin, post_object) in meshes.iter() {
        if !super::driver::visible_on_main_layer(vis, ivis, layers) {
            continue;
        }
        let bones = match skin {
            None => None,
            // A skinned mesh never draws with a partial palette.
            Some(skin) => {
                let Some(&key) = skin.joints.first() else {
                    continue;
                };
                if let Some(&range) = out.skeletons.get(&key) {
                    Some(range)
                } else {
                    let Some(p) = super::palette::palette_of(skin, palettes, joints, bindposes)
                    else {
                        continue;
                    };
                    let range = (out.bones.len() as u32, p.len() as u32);
                    out.bones.extend_from_slice(&p);
                    out.skeletons.insert(key, range);
                    Some(range)
                }
            }
        };
        out.draws.push(DistortDraw {
            mesh: mesh3d.0.id(),
            world_from_local: gt.to_matrix(),
            kind: DistortKind::Mesh(mat.0.id()),
            post_object,
            bones,
        });
    }
    let emitters = out.draws.len();
    for (mesh3d, gt, mat, vis, ivis) in fx_meshes.iter() {
        if !super::driver::visible_on_main_layer(vis, ivis, None) {
            continue;
        }
        let Some(m) = fx_materials.get(&mat.0) else {
            continue;
        };
        if m.blend != Blend::Distort {
            continue;
        }
        out.draws.push(DistortDraw {
            mesh: mesh3d.0.id(),
            world_from_local: gt.to_matrix(),
            kind: DistortKind::Particles(mat.0.id()),
            post_object: false,
            bones: None,
        });
    }
    out.draws[emitters..].sort_by_key(|d| match d.kind {
        DistortKind::Particles(id) => fx_materials.get(id).map(|m| (m.sort, m.order)),
        DistortKind::Mesh(_) => None,
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct MeshVariant {
    states: crate::render::material::PassStates,
    wind: bool,
    tangents: bool,
    skinned: bool,
}

#[derive(Default)]
pub struct DistortPass {
    pipelines: Vec<gpu::RenderPipeline>,
    mesh_variants: HashMap<MeshVariant, u32>,
    particle_pipeline: Option<u32>,
    /// The frame copies (HDR format, frame size): `sample` is what a style group refracts
    /// (sampled), `target` what it draws over (the resolved frame) — one texture cannot be
    /// a pass's colour target and a sampled binding at once.
    frame: Option<FrameCopy>,
    materials: Vec<Option<MeshSlot>>,
    mesh_records: Vec<DrawData>,
    particle_records: Vec<DistortParticleDraw>,
    groups: [Vec<RecordedDraw>; 2],
}

struct FrameCopy {
    width: u32,
    height: u32,
    sample: Target,
    target: Target,
}

struct Target {
    texture: gpu::Texture,
    view: gpu::TextureView,
}

/// The push constants of `gd_distort_mesh.slang` / `gd_distort_particles.slang`. `draws` points at the
/// frame's `DrawData` (mesh) or `DistortParticleDraw` (particles) array, `material` at the mesh draw's
/// [`DistortMeshMaterial`] (0 for particles); `frame` is the bindless index of the frame copy.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct DistortPush {
    pub(super) view: u64,
    pub(super) globals: u64,
    pub(super) draws: u64,
    pub(super) material: u64,
    pub(super) frame: u32,
    pub(super) frame_smp: u32,
}

/// `MeshParams` (`gd_distort_mesh.slang`, six vec4 rows — the material's uniform is
/// plain data, not Pod, so repacked).
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct MeshParams {
    pub(super) scroll: Vec4,
    pub(super) values: Vec4,
    pub(super) flags: [u32; 4],
    pub(super) wind: Vec4,
    pub(super) ripple_scale: Vec4,
    pub(super) ripple_amplitude: Vec4,
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct DistortMeshMaterial {
    pub(super) params: MeshParams,
    pub(super) base: u32,
    pub(super) bump: u32,
    pub(super) base_smp: u32,
    pub(super) bump_smp: u32,
}

/// One particle draw's record in the frame arena. `params` is the emitter material's FxParams
/// (x orientVertically, y screenTextureScale, z 1 = additive); `particles` the emitter's data.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct DistortParticleDraw {
    pub(super) world_from_local: Mat4,
    pub(super) params: Vec4,
    pub(super) particles: u64,
    pub(super) tex: u32,
    pub(super) smp: u32,
}

struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    pipeline: u32,
    particles: bool,
    record: u32,
    material: u64,
}

struct MeshSlot {
    buffer: gpu::Buffer,
    record: DistortMeshMaterial,
    base: gpu::TextureView,
    bump: gpu::TextureView,
}

impl DistortPass {
    /// The resolved frame copy the last [`record`](Self::record) drew into.
    pub fn resolved(&self) -> Option<&gpu::Texture> {
        self.frame.as_ref().map(|f| &f.target.texture)
    }

    /// Record `RenderPostObjects`: per non-empty style group, copy the frame and draw the group over the copy.
    /// Returns the resolved copy's view for [`PostChain::record_distort`](super::post::PostChain::record_distort),
    /// or `None` when nothing refracts. `depth` is the scene depth (tested, never written).
    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &mut self,
        gfx: &GfxDevice,
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        defaults: &crate::render::GdDefaults,
        view: &ViewUniform,
        addrs: ViewAddrs,
        draws: &[DistortDraw],
        bones: &[Mat4],
        mesh_materials: &Assets<DistortMaterial>,
        fx_materials: &Assets<ParticleMaterial>,
        buffers: &Assets<anvil_gfx::buffer::ShaderBuffer>,
        arena: &mut gpu::FrameArena,
        shader_buffers: &mut ShaderBufferFrame,
        default_bones: &gpu::Buffer,
        hdr: &gpu::Texture,
        depth: &gpu::TextureView,
        encoder: &mut gpu::CommandEncoder,
    ) -> Option<&gpu::TextureView> {
        if draws.is_empty() {
            return None;
        }
        let (width, height) = (hdr.width().max(1), hdr.height().max(1));
        if self
            .frame
            .as_ref()
            .is_none_or(|f| f.width != width || f.height != height)
        {
            let make = |usage: gpu::TextureUsages| {
                let texture = gfx.device.create_texture(&gpu::TextureDescriptor {
                    label: Some("anvil_gfx_distort_frame"),
                    size: gpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    format: hdr.format(),
                    usage,
                });
                let view = texture.create_view(&gpu::TextureViewDescriptor::default());
                Target { texture, view }
            };
            self.frame = Some(FrameCopy {
                width,
                height,
                sample: make(
                    gpu::TextureUsages::TEXTURE_BINDING
                        | gpu::TextureUsages::COPY_DST
                        | gpu::TextureUsages::COPY_SRC,
                ),
                target: make(
                    gpu::TextureUsages::RENDER_ATTACHMENT
                        | gpu::TextureUsages::TEXTURE_BINDING
                        | gpu::TextureUsages::COPY_DST
                        | gpu::TextureUsages::COPY_SRC,
                ),
            });
        }
        let frame_index = self.frame.as_ref().expect("just built").sample.view.index();
        let reverse_z = view.clip_from_view.z_axis.z == 0.0;
        let depth_compare = if reverse_z {
            gpu::vk::CompareOp::GREATER_OR_EQUAL
        } else {
            gpu::vk::CompareOp::LESS_OR_EQUAL
        };
        for group in &mut self.groups {
            group.clear();
        }
        self.mesh_records.clear();
        self.particle_records.clear();
        let bone_base = if bones.is_empty() {
            0
        } else {
            arena.push_slice(bones).address
        };
        let mut used = 0;
        for draw in draws {
            if meshes.get(draw.mesh).is_none() {
                continue;
            }
            if self.materials.len() == used {
                self.materials.push(None);
            }
            let (pipeline, particles, record, material) = match draw.kind {
                DistortKind::Mesh(id) => {
                    let Some(mat) = mesh_materials.get(id) else {
                        continue;
                    };
                    let Some(base) = textures.get(mat.base.id()) else {
                        continue;
                    };
                    // A mesh without a bumpTexture gets the flat normal (alpha 1).
                    let bump = textures
                        .get(mat.bump.id())
                        .or_else(|| textures.get(defaults.flat_normal.id()))
                        .unwrap_or(base);
                    let variant = MeshVariant {
                        states: mat.states,
                        wind: mat.params.wind.y != 0.0,
                        tangents: mat.params.flags.z != 0,
                        skinned: false,
                    };
                    let record = DistortMeshMaterial {
                        params: MeshParams {
                            scroll: mat.params.scroll,
                            values: mat.params.values,
                            flags: mat.params.flags.to_array(),
                            wind: mat.params.wind,
                            ripple_scale: mat.params.ripple_scale,
                            ripple_amplitude: mat.params.ripple_amplitude,
                        },
                        base: base.view.index(),
                        bump: bump.view.index(),
                        base_smp: base.sampler_index,
                        bump_smp: bump.sampler_index,
                    };
                    let address = match &mut self.materials[used] {
                        Some(m) => {
                            if bytemuck::bytes_of(&m.record) != bytemuck::bytes_of(&record) {
                                gfx.write_buffer(&m.buffer, 0, bytemuck::bytes_of(&record));
                                m.record = record;
                                m.base = base.view.clone();
                                m.bump = bump.view.clone();
                            }
                            m.buffer.address()
                        }
                        slot => {
                            let buffer =
                                gfx.device.create_buffer_init(&gpu::BufferInitDescriptor {
                                    label: Some("anvil_gfx_distort_material"),
                                    contents: bytemuck::bytes_of(&record),
                                    usage: gpu::BufferUsages::COPY_DST,
                                });
                            let address = buffer.address();
                            *slot = Some(MeshSlot {
                                buffer,
                                record,
                                base: base.view.clone(),
                                bump: bump.view.clone(),
                            });
                            address
                        }
                    };
                    let (bone_address, bone_count, skinned) = match draw.bones {
                        Some((first, count)) => (
                            bone_base + first as u64 * size_of::<Mat4>() as u64,
                            count,
                            true,
                        ),
                        None => (default_bones.address(), 1, false),
                    };
                    self.mesh_records.push(DrawData {
                        world_from_local: draw.world_from_local,
                        bones: bone_address,
                        tag: u32::MAX,
                        bone_count,
                    });
                    let variant = MeshVariant { skinned, ..variant };
                    if !self.mesh_variants.contains_key(&variant) {
                        let Ok(p) = self.build_mesh(gfx, hdr.format(), depth_compare, variant)
                        else {
                            self.mesh_records.pop();
                            continue;
                        };
                        self.mesh_variants
                            .insert(variant, self.pipelines.len() as u32);
                        self.pipelines.push(p);
                    }
                    let pipeline = self.mesh_variants[&variant];
                    (pipeline, false, self.mesh_records.len() as u32 - 1, address)
                }
                DistortKind::Particles(id) => {
                    let Some(mat) = fx_materials.get(id) else {
                        continue;
                    };
                    let Some(tex) = textures.get(mat.texture.id()) else {
                        continue;
                    };
                    if buffers
                        .get(mat.particles.id())
                        .and_then(|b| b.cast_slice::<[f32; 4]>())
                        .is_none_or(<[_]>::is_empty)
                    {
                        continue;
                    }
                    if self.particle_pipeline.is_none() {
                        let Ok(p) = self.build_particles(gfx, hdr.format(), depth_compare) else {
                            continue;
                        };
                        self.particle_pipeline = Some(self.pipelines.len() as u32);
                        self.pipelines.push(p);
                    }
                    self.particle_records.push(DistortParticleDraw {
                        world_from_local: draw.world_from_local,
                        params: mat.params,
                        particles: shader_buffers.address(arena, buffers, mat.particles.id()),
                        tex: tex.view.index(),
                        smp: tex.sampler_index,
                    });
                    (
                        self.particle_pipeline.expect("just built"),
                        true,
                        self.particle_records.len() as u32 - 1,
                        0,
                    )
                }
            };
            self.groups[usize::from(!draw.post_object)].push(RecordedDraw {
                mesh: draw.mesh,
                pipeline,
                particles,
                record,
                material,
            });
            used += 1;
        }
        let mesh_draws = if self.mesh_records.is_empty() {
            0
        } else {
            arena.push_slice(&self.mesh_records).address
        };
        let particle_draws = if self.particle_records.is_empty() {
            0
        } else {
            arena.push_slice(&self.particle_records).address
        };
        let frame = self.frame.as_ref().expect("just built");
        let mut any = false;
        for group in &self.groups {
            if group.is_empty() {
                continue;
            }
            // UpdateFrameBufferCopy: this style group refracts the frame as it stands —
            // the HDR frame for the first group, the previous group's resolved frame after.
            let src = if any { &frame.target.texture } else { hdr };
            encoder.copy_texture(
                src,
                &frame.sample.texture,
                0,
                gpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            any = true;
            encoder.copy_texture(
                &frame.sample.texture,
                &frame.target.texture,
                0,
                gpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            let mut pass = encoder.begin_rendering(&gpu::Rendering {
                reads: &[&frame.sample.texture],
                colors: &[gpu::Attachment {
                    view: &frame.target.view,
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
            let mut push = DistortPush {
                view: addrs.view,
                globals: addrs.globals,
                draws: 0,
                material: 0,
                frame: frame_index,
                frame_smp: gpu::SAMPLER_LINEAR_CLAMP,
            };
            let mut pushed = false;
            let mut bound: Option<u32> = None;
            for draw in group {
                let Some(gpu) = meshes.get(draw.mesh) else {
                    continue;
                };
                if bound != Some(draw.pipeline) {
                    pass.set_pipeline(&self.pipelines[draw.pipeline as usize]);
                    bound = Some(draw.pipeline);
                }
                let draws = if draw.particles {
                    particle_draws
                } else {
                    mesh_draws
                };
                if !pushed {
                    push.draws = draws;
                    push.material = draw.material;
                    pass.push(0, &push);
                    pushed = true;
                } else if push.draws != draws || push.material != draw.material {
                    push.draws = draws;
                    push.material = draw.material;
                    pass.push(
                        core::mem::offset_of!(DistortPush, draws) as u32,
                        &[draws, draw.material],
                    );
                }
                pass.set_vertex_buffer(0, gpu.vertex_buffer.range(0));
                pass.set_index_buffer(gpu.index_buffer.range(0), gpu.index_format);
                pass.draw_indexed(0..gpu.index_count, 0, draw.record..draw.record + 1);
            }
        }
        any.then_some(&self.frame.as_ref().expect("checked").target.view)
    }

    fn build_mesh(
        &self,
        gfx: &GfxDevice,
        format: gpu::TextureFormat,
        depth_compare: gpu::vk::CompareOp,
        v: MeshVariant,
    ) -> Result<gpu::RenderPipeline, alloc::string::String> {
        let defs = [
            ("GD_WIND", v.wind),
            ("GD_TANGENTS", v.tangents),
            ("SKINNED", v.skinned),
        ];
        let shader = super::shader::get("gd_distort_mesh", &defs)?;
        let (src, dst) = v.states.blend.unwrap_or((0, 8));
        let target = [Some(gpu::ColorTargetState {
            format,
            blend: Some(gpu::BlendState {
                color: gpu::BlendComponent {
                    src_factor: super::world::blend_factor(src),
                    dst_factor: super::world::blend_factor(dst),
                    operation: gpu::vk::BlendOp::ADD,
                },
                // Alpha write off (state 19 = 0): the target's alpha is kept.
                alpha: keep_alpha(),
            }),
            write_mask: gpu::ColorWrites::ALL,
        })];
        let depth = gpu::DepthStencilState {
            format: gpu::TextureFormat::Depth32Float,
            depth_write_enabled: v.states.depth_write,
            depth_compare,
            bias: gpu::DepthBiasState::default(),
        };
        let cull_mode = match v.states.cull {
            1 => gpu::vk::CullModeFlags::FRONT,
            2 => gpu::vk::CullModeFlags::BACK,
            _ => gpu::vk::CullModeFlags::NONE,
        };
        Ok(pipeline::create(
            gfx,
            "anvil_gfx_distort_mesh",
            shader,
            "vertex",
            Some("fragment"),
            &[vertex_layout()],
            &target,
            Some(depth),
            gpu::PrimitiveState {
                topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
                cull_mode,
                front_face: gpu::vk::FrontFace::COUNTER_CLOCKWISE,
            },
        ))
    }

    fn build_particles(
        &self,
        gfx: &GfxDevice,
        format: gpu::TextureFormat,
        depth_compare: gpu::vk::CompareOp,
    ) -> Result<gpu::RenderPipeline, alloc::string::String> {
        let shader = super::shader::get("gd_distort_particles", &[])?;
        // particledistort*: One / Zero, alpha write off.
        let target = [Some(gpu::ColorTargetState {
            format,
            blend: Some(gpu::BlendState {
                color: gpu::BlendComponent {
                    src_factor: gpu::vk::BlendFactor::ONE,
                    dst_factor: gpu::vk::BlendFactor::ZERO,
                    operation: gpu::vk::BlendOp::ADD,
                },
                alpha: keep_alpha(),
            }),
            write_mask: gpu::ColorWrites::ALL,
        })];
        let depth = gpu::DepthStencilState {
            format: gpu::TextureFormat::Depth32Float,
            depth_write_enabled: false,
            depth_compare,
            bias: gpu::DepthBiasState::default(),
        };
        Ok(pipeline::create(
            gfx,
            "anvil_gfx_distort_particles",
            shader,
            "vertex",
            Some("fragment"),
            &[vertex_layout()],
            &target,
            Some(depth),
            gpu::PrimitiveState {
                topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
                cull_mode: gpu::vk::CullModeFlags::NONE,
                front_face: gpu::vk::FrontFace::COUNTER_CLOCKWISE,
            },
        ))
    }
}

fn keep_alpha() -> gpu::BlendComponent {
    gpu::BlendComponent {
        src_factor: gpu::vk::BlendFactor::ZERO,
        dst_factor: gpu::vk::BlendFactor::ONE,
        operation: gpu::vk::BlendOp::ADD,
    }
}
