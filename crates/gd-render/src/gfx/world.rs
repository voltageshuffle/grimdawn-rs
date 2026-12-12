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
//! Point lights: each draw carries the mask of the env lights whose sphere meets its bounds ([`light_mask`],
//! `light_masks` beside `DrawData`), and `shade_points` walks only those bits. Walking the whole list (up to 64
//! lights, two loads each) for every pixel cost more than the lighting itself (1.6 of 3.0 ms in a campfire field).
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
use super::state;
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
    /// `GD_RARE`: the material uses snow, glacial, icey, detail or dissolve ([`RARE_FLAGS`]).
    pub rare: bool,
    /// `GD_DOLL`: the frame draws doll views ([`WorldFrame::doll_views`]).
    pub doll: bool,
}

/// The material flags only `GD_RARE` pipelines shade (`gd_world.slang` header).
const RARE_FLAGS: u32 = crate::render::material::FLAG_SNOW
    | crate::render::material::FLAG_GLACIAL
    | crate::render::material::FLAG_ICEY
    | crate::render::material::FLAG_DETAIL
    | crate::render::material::FLAG_DISSOLVE;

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

impl WorldDraw {
    /// A mesh of an offscreen view: never culled, bones filled in at upload.
    pub(super) fn offscreen(
        mesh: AssetId<anvil_scene::mesh::Mesh>,
        material: AssetId<crate::render::material::GdMaterial>,
        world_from_local: Mat4,
        tag: Option<&anvil_scene::mesh::MeshTag>,
        skinned: bool,
    ) -> Self {
        Self {
            mesh,
            material,
            world_from_local,
            tag: tag.map_or(u32::MAX, |t| t.value),
            skinned,
            bounds: None,
            no_frustum_culling: true,
            bones: None,
        }
    }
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

/// The point lights of the env record (`lights`: [3].w = count, [5 + 2i] = position + radius) whose sphere meets
/// a draw's bounds (local, grown by 1 m like the culling: wind and snow), as `gd_world.slang`'s per-draw mask.
/// No bounds or no record: every light. A light reaches a point only strictly inside its radius (`a > 0` in
/// `shade_points`), so a skipped light adds exactly nothing.
fn light_mask(
    lights: &[[f32; 4]],
    bounds: Option<anvil_scene::primitives::Aabb>,
    world_from_local: Mat4,
) -> [u32; 2] {
    let (Some(bounds), Some(head)) = (bounds, lights.get(3)) else {
        return [u32::MAX; 2];
    };
    let n = head[3] as usize;
    debug_assert!(
        n <= 64 && lights.len() >= 5 + 2 * n,
        "env holds at most 64 lights"
    );
    // The world AABB of the local box: centre transformed, half extents through |basis|.
    let m = anvil_scene::math::Affine3A::from_mat4(world_from_local);
    let center = m.transform_point3a(bounds.center);
    let half = m.matrix3.x_axis.abs() * (bounds.half_extents.x + 1.0)
        + m.matrix3.y_axis.abs() * (bounds.half_extents.y + 1.0)
        + m.matrix3.z_axis.abs() * (bounds.half_extents.z + 1.0);
    let mut mask = 0u64;
    for i in 0..n {
        let l = lights[5 + 2 * i];
        let d = ((anvil_scene::math::Vec3A::new(l[0], l[1], l[2]) - center).abs() - half)
            .max(anvil_scene::math::Vec3A::ZERO);
        mask |= u64::from(d.length_squared() < l[3] * l[3]) << i;
    }
    [mask as u32, (mask >> 32) as u32]
}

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
        gfx: &gpu::Device,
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
    gfx: &gpu::Device,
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
        ("GD_RARE", v.rare),
        ("GD_DOLL", v.doll),
    ];
    let shader = super::shader::get("gd_world", &defs)?;
    let blend = v
        .blend
        .map(|(src, dst)| state::blend(blend_factor(src), blend_factor(dst), state::KEEP_ALPHA));
    let write_mask = if v.fade == Some(crate::render::material::FadePass::Depth) {
        gpu::ColorWrites::empty()
    } else {
        gpu::ColorWrites::ALL
    };
    let mut target = state::target(format, blend);
    target[0].as_mut().expect("one target").write_mask = write_mask;
    let depth = state::depth(depth_format, v.depth_compare, v.depth_write);
    Ok(pipeline::create(
        gfx,
        "anvil_gfx_world",
        shader,
        "vertex",
        Some("fragment"),
        &[vertex_layout()],
        &target,
        Some(depth),
        state::prim(state::cull(v.cull), gpu::vk::FrontFace::COUNTER_CLOCKWISE),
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
    /// The per-draw point-light masks (`[u32; 2]` per slot, bit i = env light i may reach the draw).
    pub(super) light_masks: u64,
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
    /// The [`state::Stamps::frame`] `materials` was last pruned of removed assets at.
    pruned: u64,
    draws: Vec<RecordedDraw>,
    /// The transparent draws of [`Self::prepare`]'s sort, kept for their capacity.
    transparent: Vec<RecordedDraw>,
    /// [`Self::prepare`]'s per-draw records in collection order (the arena copy is `push.draws`); a draw's slot is
    /// its record's index.
    records: Vec<DrawData>,
    /// The point lights each record's draw can reach, by slot ([`light_mask`]); the arena copy is `push.light_masks`.
    light_masks: Vec<[u32; 2]>,
    push: WorldPush,
    /// The shadow views the push indexes, and the pass's `reads`.
    shadow: Option<super::shadow::ShadowViews>,
    pub(super) palettes: HashMap<Entity, (u64, u32)>,
    skin_palettes: Vec<Option<(u64, u32)>>,
    used_skins: Vec<bool>,
    /// Reflection views reverse the mesh winding.
    pub reverse_culling: bool,
    /// Cull ordinary static meshes against the view.
    pub cull_frustum: bool,
    /// The frame draws doll views (the offscreen drawers): its pipelines compile in `GD_DOLL`.
    pub doll_views: bool,
}

struct CachedMaterial {
    buffer: gpu::Buffer,
    address: u64,
    record: WorldMaterial,
    /// The [`state::Stamps::frame`] the record was resolved at.
    checked: u64,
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

/// Copy each skinned draw's palette (`(draw, start, len)` into `bones`) into the arena and point the draw at it
/// (the offscreen and glow views, whose palettes are not shared per frame).
pub(super) fn upload_draw_bones(
    arena: &mut gpu::FrameArena,
    draws: &mut [WorldDraw],
    skins: &[(usize, u32, u32)],
    bones: &[Mat4],
) {
    for &(idx, start, len) in skins {
        if let Some(draw) = draws.get_mut(idx) {
            let palette = &bones[start as usize..(start + len) as usize];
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

    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn prepare<'a>(
        &mut self,
        gfx: &gpu::Device,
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
        stamps: &state::Stamps<crate::render::material::GdMaterial>,
        env: u64,
        // The CPU copy of the env record (`render::env`) for the point-light masks; empty: every light may reach
        // every draw (views whose shading never reads the point lights).
        lights: &[[f32; 4]],
        default_bones: gpu::Buffer,
        shadow: u64,
        shadow_views: &super::shadow::ShadowViews,
        grass_buffer: gpu::Buffer,
    ) {
        self.shadow = Some(*shadow_views);
        self.push = WorldPush {
            view: addrs.view,
            globals: addrs.globals,
            draws: 0,
            env,
            shadow,
            grass: gfx.buffer_address(grass_buffer),
            material: 0,
            light_masks: 0,
            shadow_sun: gfx.view_index(shadow_views.sun),
            shadow_points: gfx.view_index(shadow_views.points),
            grass_count: (gfx.buffer_size(grass_buffer) / 16).max(1) as u32,
            _pad: 0,
        };
        // Keep draw slots at their high-water mark for reuse on subsequent frames.
        self.draws.clear();
        self.records.clear();
        self.light_masks.clear();
        let reverse_z = self.reverse_culling || view.clip_from_view.z_axis.z == 0.0;
        let frame = stamps.frame();
        if stamps.removed() > self.pruned {
            self.pruned = frame;
            self.materials.retain(|id, m| {
                let live = materials.get(*id).is_some();
                if !live {
                    gfx.destroy_buffer(m.buffer);
                }
                live
            });
        }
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
        let default_bones_address = gfx.buffer_address(default_bones);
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
                    .is_none_or(|cached| !stamps.is_fresh(draw.material, cached.checked))
            {
                let Some(texs) = material_textures(mat, textures) else {
                    if let Some(m) = self.materials.remove(&draw.material) {
                        gfx.destroy_buffer(m.buffer);
                    }
                    continue;
                };
                let record = WorldMaterial {
                    params: mat.params,
                    tex: texs.map(|t| t.view_index),
                    smp: texs.map(|t| t.sampler_index),
                };
                match self.materials.get_mut(&draw.material) {
                    Some(cached) => {
                        if bytemuck::bytes_of(&cached.record) != bytemuck::bytes_of(&record) {
                            gfx.write_buffer(cached.buffer, 0, bytemuck::bytes_of(&record));
                            cached.record = record;
                        }
                        cached.checked = frame;
                    }
                    None => {
                        let buffer = gfx.create_buffer_init(&gpu::BufferInitDescriptor {
                            label: Some("anvil_gfx_world_material"),
                            contents: bytemuck::bytes_of(&record),
                            usage: gpu::BufferUsages::COPY_DST,
                        });
                        self.materials.insert(
                            draw.material,
                            CachedMaterial {
                                buffer,
                                address: gfx.buffer_address(buffer),
                                record,
                                checked: frame,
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
            let (bones, bone_count) = draw.bones.unwrap_or((default_bones_address, 1));
            self.records.push(DrawData {
                world_from_local: draw.world_from_local,
                bones,
                tag: draw.tag,
                bone_count,
            });
            let bounds = if draw.skinned {
                draw.bounds
            } else {
                gpu.bounds
            };
            self.light_masks
                .push(light_mask(lights, bounds, draw.world_from_local));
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
                rare: mat.params.flags.y & RARE_FLAGS != 0,
                doll: self.doll_views,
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
            self.push.light_masks = arena.push_slice(&self.light_masks).address;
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
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: gpu::TextureView,
        depth: gpu::TextureView,
        p: &WorldPipelines,
        meshes: &GpuMeshes,
        load: gpu::Load<[f32; 4]>,
        depth_load: gpu::Load<f32>,
        part: WorldPart,
    ) {
        let clears = matches!(depth_load, gpu::Load::Clear(_));
        let Some(shadow) = &self.shadow else {
            if clears {
                drop(state::begin_scene(
                    encoder,
                    &[],
                    target,
                    load,
                    depth,
                    depth_load,
                ));
            }
            return;
        };
        if self.draws.is_empty() && !clears {
            return;
        }
        let mut pass =
            state::begin_scene(encoder, &shadow.reads(), target, load, depth, depth_load);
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
                push.material = cached.address;
                cur_material = Some(draw.material);
                new_material = true;
            }
            if cur_pipeline != Some(index) {
                pass.set_pipeline(p.pipelines[index as usize]);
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
