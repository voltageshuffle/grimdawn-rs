//! The world mesh drawer on the gfx layer: the engine's forward lit pass through the
//! port's own pipelines, drawing the scene's meshes over a view target.
//!
//! PORT: gamma-space, reverse-Z depth, raw UNORM texture sampling. Pipeline variants: skinned /
//! tagged / blended. Sun + point shadows tap the shadow maps (`gd_shadow.slang`,
//! fed by `gfx::shadow_cast`). The
//! drawer loads depth unless its caller clears it: the frame's first drawer (the opaque world part, or an explicit
//! clear pass) owns it.
//!
//! Binding: `WorldPush` carries the view / globals, env, shadow and grass addresses, the frame's per-draw
//! `DrawData` array (a draw's `firstInstance` indexes it) and the material record's address, re-pushed only when the
//! material changes. Skinned draws point at palettes in the frame arena.
//!
//! Draw order: the depth-writing opaque draws sort by pipeline variant, then distance to the camera (near first, so
//! the early depth test rejects what a nearer draw covers); material and mesh bindings change as the draws come.
//! The draws without a depth write (the outline masks) keep their collection order after them, and the
//! blended / faded draws come last, farthest first: neither order is a sort key.
//! The window frame draws the [`WorldPart::Opaque`] part first (it owns the depth clear), then the terrain, then
//! the rest.

use alloc::vec::Vec;
use anvil_ecs::entity::Entity;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::AssetId;
use anvil_scene::math::Mat4;

use super::palette::Palette;
use anvil_gfx::device::GfxDevice;
use anvil_gfx::gpu;
use anvil_gfx::mesh::{GpuMesh, GpuMeshes, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{DrawData, ViewAddrs, ViewUniform};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct WorldVariant {
    pub skinned: bool,
    pub tagged: bool,
    pub cull: u8,
    pub blend: Option<(u8, u8)>,
    pub depth_write: bool,
    pub fade: Option<crate::render::material::FadePass>,
    /// The depth test: `LessEqual` for a forward-Z view (the gradient proof), `GreaterEqual`
    /// for the game's reverse-Z view; `depth_strict` drops the equal case.
    pub depth_compare: gpu::vk::CompareOp,
}

#[derive(Default)]
pub struct WorldPipelines {
    pipelines: Vec<gpu::RenderPipeline>,
    index: HashMap<WorldVariant, u32>,
}

#[derive(Clone)]
pub struct WorldDraw {
    pub mesh: AssetId<anvil_scene::mesh::Mesh>,
    pub material: AssetId<crate::render::material::GdMaterial>,
    pub world_from_local: Mat4,
    pub tag: u32,
    pub skinned: bool,
    pub bounds: Option<anvil_scene::primitives::Aabb>,
    pub no_frustum_culling: bool,
    /// The draw's palette: its arena address and matrix count; `None` draws with the default palette.
    pub bones: Option<(u64, u32)>,
}

pub(super) fn view_frustum(view: &ViewUniform) -> anvil_scene::primitives::Frustum {
    anvil_scene::primitives::Frustum(anvil_scene::math::ViewFrustum::from_clip_from_world(
        &view.clip_from_world,
    ))
}

/// Whether a draw's local bounds (grown by 1 m: wind and snow move vertices beyond the static
/// mesh bounds) touch the frustum; no bounds is always visible.
pub(super) fn bounds_visible(
    bounds: Option<anvil_scene::primitives::Aabb>,
    world_from_local: Mat4,
    frustum: &anvil_scene::primitives::Frustum,
) -> bool {
    let Some(mut bounds) = bounds else {
        return true;
    };
    bounds.half_extents += anvil_scene::math::Vec3A::splat(1.0);
    frustum.intersects_obb(
        &bounds,
        &anvil_scene::math::Affine3A::from_mat4(world_from_local),
        true,
        true,
    )
}

fn visible_in_frustum(
    draw: &WorldDraw,
    bounds: Option<anvil_scene::primitives::Aabb>,
    frustum: &anvil_scene::primitives::Frustum,
) -> bool {
    draw.no_frustum_culling || bounds_visible(bounds, draw.world_from_local, frustum)
}

pub type DrawPalette<'a> = (usize, Entity, Palette<'a>);

#[derive(Default)]
pub struct SkinFrame<'a> {
    pub(crate) palettes: Vec<SkinPose<'a>>,
    pub(crate) draws: Vec<SkinDraw>,
}

pub(crate) struct SkinPose<'a> {
    pub owner: Entity,
    pub matrices: Palette<'a>,
}

pub(crate) struct SkinDraw {
    pub draw: usize,
    pub entity: Entity,
    pub palette: usize,
}

impl WorldPipelines {
    pub fn index_of(
        &mut self,
        gfx: &GfxDevice,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
        v: WorldVariant,
    ) -> Option<u32> {
        if let Some(&index) = self.index.get(&v) {
            return Some(index);
        }
        let pipeline = build_variant(gfx, format, depth_format, v).ok()?;
        let index = self.pipelines.len() as u32;
        self.pipelines.push(pipeline);
        self.index.insert(v, index);
        Some(index)
    }
}

fn build_variant(
    gfx: &GfxDevice,
    format: gpu::TextureFormat,
    depth_format: gpu::TextureFormat,
    v: WorldVariant,
) -> Result<gpu::RenderPipeline, alloc::string::String> {
    let defs = [
        ("SKINNED", v.skinned),
        ("GD_TAGGED", v.tagged),
        ("GD_BLENDED", v.blend.is_some()),
        (
            "GD_FADE_DEPTH",
            v.fade == Some(crate::render::material::FadePass::Depth),
        ),
        (
            "GD_FADE_COLOUR",
            v.fade == Some(crate::render::material::FadePass::Colour),
        ),
    ];
    let shader = super::shader::get("gd_world", &defs)?;
    let blend = v.blend.map(|(src, dst)| gpu::BlendState {
        color: gpu::BlendComponent {
            src_factor: blend_factor(src),
            dst_factor: blend_factor(dst),
            operation: gpu::vk::BlendOp::ADD,
        },
        // Target alpha is kept (the glow view's outline mask).
        alpha: gpu::BlendComponent {
            src_factor: gpu::vk::BlendFactor::ZERO,
            dst_factor: gpu::vk::BlendFactor::ONE,
            operation: gpu::vk::BlendOp::ADD,
        },
    });
    let write_mask = if v.fade == Some(crate::render::material::FadePass::Depth) {
        gpu::ColorWrites::empty()
    } else {
        gpu::ColorWrites::ALL
    };
    let target = [Some(gpu::ColorTargetState {
        format,
        blend,
        write_mask,
    })];
    let depth = gpu::DepthStencilState {
        format: depth_format,
        depth_write_enabled: v.depth_write,
        depth_compare: v.depth_compare,
        bias: gpu::DepthBiasState::default(),
    };
    let cull_mode = match v.cull {
        1 => gpu::vk::CullModeFlags::FRONT,
        2 => gpu::vk::CullModeFlags::BACK,
        _ => gpu::vk::CullModeFlags::NONE,
    };
    Ok(pipeline::create(
        gfx,
        "anvil_gfx_world",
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

pub(super) fn blend_factor(v: u8) -> gpu::vk::BlendFactor {
    match v {
        0 => gpu::vk::BlendFactor::ONE,
        2 => gpu::vk::BlendFactor::DST_COLOR,
        3 => gpu::vk::BlendFactor::SRC_COLOR,
        5 => gpu::vk::BlendFactor::DST_ALPHA,
        6 => gpu::vk::BlendFactor::SRC_ALPHA,
        7 => gpu::vk::BlendFactor::ONE_MINUS_DST_ALPHA,
        8 => gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
        9 => gpu::vk::BlendFactor::ONE_MINUS_DST_COLOR,
        10 => gpu::vk::BlendFactor::ONE_MINUS_SRC_COLOR,
        11 => gpu::vk::BlendFactor::CONSTANT_COLOR,
        12 => gpu::vk::BlendFactor::ONE_MINUS_CONSTANT_COLOR,
        _ => gpu::vk::BlendFactor::ZERO,
    }
}

#[repr(C)]
#[derive(Copy, Clone, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct WorldPush {
    pub(super) view: u64,
    pub(super) globals: u64,
    pub(super) draws: u64,
    pub(super) env: u64,
    pub(super) shadow: u64,
    pub(super) grass: u64,
    pub(super) material: u64,
    pub(super) shadow_sun: u32,
    pub(super) shadow_points: u32,
    pub(super) grass_count: u32,
    pub(super) _pad: u32,
}

/// One material's record (`WorldMaterial` of gd_world.slang): its params and the bindless indices of its
/// textures and samplers, in the order base, bump, glow, detail, snow base, snow normal.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct WorldMaterial {
    pub(super) params: crate::render::material::GdParams,
    pub(super) tex: [u32; 6],
    pub(super) smp: [u32; 6],
}

#[derive(Default)]
pub struct WorldFrame {
    materials: HashMap<AssetId<crate::render::material::GdMaterial>, CachedMaterial>,
    material_epoch: u64,
    draws: Vec<RecordedDraw>,
    /// The transparent draws of [`Self::prepare`]'s sort, kept for their capacity.
    transparent: Vec<RecordedDraw>,
    /// [`Self::prepare`]'s per-draw records in collection order (the arena copy is `push.draws`); a draw's slot is
    /// its record's index.
    records: Vec<DrawData>,
    push: WorldPush,
    /// The shadow views the push indexes: kept alive with the frame, and the pass's `reads`.
    shadow: Option<super::shadow::ShadowViews>,
    pub(super) palettes: HashMap<Entity, (u64, u32)>,
    skin_palettes: Vec<Option<(u64, u32)>>,
    used_skins: Vec<bool>,
    /// Reflection views reverse the mesh winding.
    pub reverse_culling: bool,
    /// Cull ordinary static meshes against the view.
    pub cull_frustum: bool,
}

/// A material's record buffer. It holds the views whose bindless indices the record stores, so a slot is never
/// reused while the record names it.
struct CachedMaterial {
    buffer: gpu::Buffer,
    record: WorldMaterial,
    #[allow(dead_code, reason = "keeps the record's texture slots alive")]
    views: [gpu::TextureView; 6],
    checked_epoch: u64,
}

/// Which of the frame's draws one [`WorldFrame::draw`] records: the opaque ones (depth-writing, not blended or
/// faded), the rest, or all.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WorldPart {
    All,
    Opaque,
    Rest,
}

#[derive(Clone, Copy)]
struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    variant: WorldVariant,
    pipeline: Option<u32>,
    material: AssetId<crate::render::material::GdMaterial>,
    slot: usize,
    distance: f32,
}

impl RecordedDraw {
    /// The opaque draw order: see the module doc.
    fn order_key(&self) -> (bool, u32, u32, usize) {
        if self.variant.depth_write {
            (
                false,
                self.pipeline.unwrap_or(u32::MAX),
                // A squared distance is >= 0: its bit pattern orders like the value.
                self.distance.to_bits(),
                self.slot,
            )
        } else {
            (true, 0, 0, self.slot)
        }
    }
}

fn push_palette(arena: &mut gpu::FrameArena, matrices: &[Mat4]) -> (u64, u32) {
    debug_assert!(!matrices.is_empty(), "a skinned draw has at least one bone");
    (arena.push_slice(matrices).address, matrices.len() as u32)
}

/// Copy each skinned draw's palette into the arena and point the draw at it (the offscreen and glow views, whose
/// palettes are not shared per frame).
pub(super) fn upload_draw_palettes(
    arena: &mut gpu::FrameArena,
    draws: &mut [WorldDraw],
    skins: &[DrawPalette<'_>],
) {
    for (idx, _, palette) in skins {
        if let Some(draw) = draws.get_mut(*idx) {
            draw.bones = Some(push_palette(arena, palette));
        }
    }
}

impl WorldFrame {
    pub fn upload_skins(
        &mut self,
        arena: &mut gpu::FrameArena,
        draws: &mut [WorldDraw],
        skins: &SkinFrame<'_>,
        view: &ViewUniform,
        reflection_due: bool,
    ) {
        self.palettes.clear();
        self.skin_palettes.clear();
        self.used_skins.clear();
        self.used_skins
            .resize(skins.palettes.len(), !self.cull_frustum || reflection_due);
        if self.cull_frustum && !reflection_due {
            let frustum = view_frustum(view);
            for skin in &skins.draws {
                if visible_in_frustum(&draws[skin.draw], draws[skin.draw].bounds, &frustum) {
                    self.used_skins[skin.palette] = true;
                }
            }
        }
        for (index, palette) in skins.palettes.iter().enumerate() {
            if !self.used_skins[index] {
                self.skin_palettes.push(None);
                continue;
            }
            let pushed = push_palette(arena, &palette.matrices);
            self.palettes.insert(palette.owner, pushed);
            self.skin_palettes.push(Some(pushed));
        }
        for skin in &skins.draws {
            if let Some(draw) = draws.get_mut(skin.draw) {
                draw.bones = self.skin_palettes[skin.palette];
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare<'a>(
        &mut self,
        gfx: &GfxDevice,
        p: &mut WorldPipelines,
        arena: &mut gpu::FrameArena,
        addrs: ViewAddrs,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
        view: &ViewUniform,
        draws: impl IntoIterator<Item = &'a WorldDraw>,
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &anvil_scene::assets::Assets<crate::render::material::GdMaterial>,
        env: u64,
        default_bones: &gpu::Buffer,
        shadow: u64,
        shadow_views: &super::shadow::ShadowViews,
        grass_buffer: &gpu::Buffer,
    ) {
        if self.shadow.as_ref().is_none_or(|s| s != shadow_views) {
            self.shadow = Some(shadow_views.clone());
        }
        self.push = WorldPush {
            view: addrs.view,
            globals: addrs.globals,
            draws: 0,
            env,
            shadow,
            grass: grass_buffer.address(),
            material: 0,
            shadow_sun: shadow_views.sun.index(),
            shadow_points: shadow_views.points.index(),
            grass_count: (grass_buffer.size() / 16).max(1) as u32,
            _pad: 0,
        };
        // Keep draw slots at their high-water mark for reuse on subsequent frames.
        self.draws.clear();
        self.records.clear();
        let reverse_z = self.reverse_culling || view.clip_from_view.z_axis.z == 0.0;
        self.materials.retain(|id, _| materials.get(*id).is_some());
        self.material_epoch = self.material_epoch.wrapping_add(1);
        if self.material_epoch == 0 {
            self.materials.clear();
            self.material_epoch = 1;
        }
        let epoch = self.material_epoch;
        let frustum = view_frustum(view);
        let cull_frustum = self.cull_frustum;
        let visible = |draw: &WorldDraw, mesh_bounds: Option<anvil_scene::primitives::Aabb>| {
            if !cull_frustum || (self.reverse_culling && draw.skinned) {
                return true;
            }
            let bounds = if draw.skinned {
                draw.bounds
            } else {
                mesh_bounds
            };
            visible_in_frustum(draw, bounds, &frustum)
        };
        let mut checked: Option<AssetId<crate::render::material::GdMaterial>> = None;
        let mut last_variant: Option<(WorldVariant, Option<u32>)> = None;
        for draw in draws {
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            if !visible(draw, gpu.bounds) {
                continue;
            }
            let Some(mat) = materials.get(draw.material) else {
                continue;
            };
            if checked != Some(draw.material)
                && self
                    .materials
                    .get(&draw.material)
                    .is_none_or(|cached| cached.checked_epoch != epoch)
            {
                let Some(texs) = material_textures(mat, textures) else {
                    self.materials.remove(&draw.material);
                    continue;
                };
                let record = WorldMaterial {
                    params: mat.params,
                    tex: texs.map(|t| t.view.index()),
                    smp: texs.map(|t| t.sampler_index),
                };
                match self.materials.get_mut(&draw.material) {
                    Some(cached) => {
                        if bytemuck::bytes_of(&cached.record) != bytemuck::bytes_of(&record) {
                            gfx.device
                                .write_buffer(&cached.buffer, 0, bytemuck::bytes_of(&record));
                            cached.record = record;
                            cached.views = texs.map(|t| t.view.clone());
                        }
                        cached.checked_epoch = epoch;
                    }
                    None => {
                        let buffer = gfx.device.create_buffer_init(&gpu::BufferInitDescriptor {
                            label: Some("anvil_gfx_world_material"),
                            contents: bytemuck::bytes_of(&record),
                            usage: gpu::BufferUsages::COPY_DST,
                        });
                        self.materials.insert(
                            draw.material,
                            CachedMaterial {
                                buffer,
                                record,
                                views: texs.map(|t| t.view.clone()),
                                checked_epoch: epoch,
                            },
                        );
                    }
                }
            }
            if checked != Some(draw.material) {
                if !self.materials.contains_key(&draw.material) {
                    continue;
                }
                checked = Some(draw.material);
            }
            let slot = self.draws.len();
            let (bones, bone_count) = draw.bones.unwrap_or((default_bones.address(), 1));
            self.records.push(DrawData {
                world_from_local: draw.world_from_local,
                bones,
                tag: draw.tag,
                bone_count,
            });
            // Grass stores wind strength as f32 bits in MeshTag, not a character light tag.
            let tagged = draw.tag != u32::MAX && (mat.params.wind.w as u32 & 4) == 0;
            let states = mat.states;
            let strict = states.depth_strict;
            let variant = WorldVariant {
                skinned: draw.skinned,
                tagged,
                cull: if self.reverse_culling {
                    match states.cull {
                        1 => 2,
                        2 => 1,
                        cull => cull,
                    }
                } else {
                    states.cull
                },
                blend: states.blend,
                depth_write: match states.fade {
                    Some(crate::render::material::FadePass::Depth) => true,
                    Some(crate::render::material::FadePass::Colour) => false,
                    None => states.depth_write,
                },
                fade: states.fade,
                depth_compare: match (reverse_z, strict) {
                    (true, true) => gpu::vk::CompareOp::GREATER,
                    (true, false) => gpu::vk::CompareOp::GREATER_OR_EQUAL,
                    (false, true) => gpu::vk::CompareOp::LESS,
                    (false, false) => gpu::vk::CompareOp::LESS_OR_EQUAL,
                },
            };
            let pipeline = match last_variant {
                Some((v, index)) if v == variant => index,
                _ => {
                    let index = p.index_of(gfx, format, depth_format, variant);
                    last_variant = Some((variant, index));
                    index
                }
            };
            self.draws.push(RecordedDraw {
                mesh: draw.mesh,
                variant,
                pipeline,
                material: draw.material,
                slot,
                distance: draw
                    .world_from_local
                    .w_axis
                    .truncate()
                    .distance_squared(view.world_position.truncate()),
            });
        }
        if !self.records.is_empty() {
            self.push.draws = arena.push_slice(&self.records).address;
        }
        // The transparent draws go last, farthest first (a stable sort: equal distances keep
        // their order). The rest sort by `RecordedDraw::order_key`.
        let mut tail = core::mem::take(&mut self.transparent);
        tail.clear();
        self.draws.retain(|d| {
            let transparent = d.variant.blend.is_some() || d.variant.fade.is_some();
            if transparent {
                tail.push(*d);
            }
            !transparent
        });
        tail.sort_by(|a, b| {
            b.distance.total_cmp(&a.distance).then_with(|| {
                let order = |d: &RecordedDraw| match d.variant.fade {
                    Some(crate::render::material::FadePass::Depth) => 0,
                    _ => 1,
                };
                order(a).cmp(&order(b))
            })
        });
        self.draws.sort_unstable_by_key(RecordedDraw::order_key);
        self.draws.extend_from_slice(&tail);
        self.transparent = tail;
    }

    /// Records the `part` of the draws. A [`gpu::Load::Clear`] depth begins the pass even with nothing to draw, so
    /// the clear happens.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: &gpu::TextureView,
        depth: &gpu::TextureView,
        p: &WorldPipelines,
        meshes: &GpuMeshes,
        load: gpu::Load<[f32; 4]>,
        depth_load: gpu::Load<f32>,
        part: WorldPart,
    ) {
        let clears = matches!(depth_load, gpu::Load::Clear(_));
        let Some(shadow) = &self.shadow else {
            if clears {
                drop(encoder.begin_rendering(&gpu::Rendering {
                    reads: &[],
                    colors: &[gpu::Attachment {
                        view: target,
                        load,
                        store: true,
                    }],
                    depth: Some(gpu::DepthAttachment {
                        view: depth,
                        load: depth_load,
                        store: true,
                        read_only: false,
                    }),
                }));
            }
            return;
        };
        if self.draws.is_empty() && !clears {
            return;
        }
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[shadow.sun.texture(), shadow.points.texture()],
            colors: &[gpu::Attachment {
                view: target,
                load,
                store: true,
            }],
            depth: Some(gpu::DepthAttachment {
                view: depth,
                load: depth_load,
                store: true,
                read_only: false,
            }),
        });
        let mut push = self.push;
        let mut cur_pipeline: Option<u32> = None;
        let mut cur_mesh: Option<(AssetId<anvil_scene::mesh::Mesh>, &GpuMesh)> = None;
        let mut cur_material: Option<AssetId<crate::render::material::GdMaterial>> = None;
        for draw in &self.draws {
            let Some(index) = draw.pipeline else {
                continue;
            };
            let opaque = draw.variant.depth_write
                && draw.variant.blend.is_none()
                && draw.variant.fade.is_none();
            if (part == WorldPart::Opaque && !opaque) || (part == WorldPart::Rest && opaque) {
                continue;
            }
            let gpu = match cur_mesh {
                Some((id, gpu)) if id == draw.mesh => gpu,
                _ => {
                    let Some(gpu) = meshes.get(draw.mesh) else {
                        continue;
                    };
                    pass.set_vertex_buffer(0, gpu.vertex_buffer.range(0));
                    pass.set_index_buffer(gpu.index_buffer.range(0), gpu.index_format);
                    cur_mesh = Some((draw.mesh, gpu));
                    gpu
                }
            };
            let mut new_material = false;
            if cur_material != Some(draw.material) {
                let Some(cached) = self.materials.get(&draw.material) else {
                    continue;
                };
                push.material = cached.buffer.address();
                cur_material = Some(draw.material);
                new_material = true;
            }
            if cur_pipeline != Some(index) {
                pass.set_pipeline(&p.pipelines[index as usize]);
                cur_pipeline = Some(index);
                // The whole push after a pipeline change: a non-migrated drawer's layout may have disturbed it.
                pass.push(0, &push);
            } else if new_material {
                pass.push(
                    core::mem::offset_of!(WorldPush, material) as u32,
                    &push.material,
                );
            }
            let slot = draw.slot as u32;
            pass.draw_indexed(0..gpu.index_count, 0, slot..slot + 1);
        }
    }
}

/// The material's six textures in the record's order (base, bump, glow, detail, snow base, snow normal); a
/// missing one falls back to the base (the snow normal to the bump).
fn material_textures<'t>(
    mat: &crate::render::material::GdMaterial,
    textures: &'t GpuTextures,
) -> Option<[&'t anvil_gfx::texture::GpuTexture; 6]> {
    let base = textures.get(mat.base.id())?;
    let bump = textures.get(mat.bump.id()).unwrap_or(base);
    let glow = textures.get(mat.glow.id()).unwrap_or(base);
    let detail = textures.get(mat.detail.id()).unwrap_or(base);
    let snow = textures.get(mat.snow_base.id()).unwrap_or(base);
    let snow_normal = textures.get(mat.snow_normal.id()).unwrap_or(bump);
    Some([base, bump, glow, detail, snow, snow_normal])
}
