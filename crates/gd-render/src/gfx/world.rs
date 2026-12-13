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
//! `light_masks` beside `DrawData`), and `shade_points` walks only those bits: walking the whole list (up to 64
//! lights, two loads each) for every pixel costs more than the lighting itself.
//!
//! Discard: only a material that can discard (alpha test, outline, vertex alpha, fades, dissolve; [`discards`])
//! compiles `GD_DISCARD`; the other opaque pipelines have no `discard` and the fragment shader marks them
//! `[earlydepthstencil]`. Blended and faded variants always carry it (`build.rs` leaves the rest out).
//!
//! Culling: `driver::collect_draws` tests each draw against the main (and, with a reflection, the reflected)
//! frustum once and carries the result in [`WorldDraw::vis`]; [`WorldFrame::upload_skins`] and
//! [`WorldFrame::prepare`] read it and only test a draw `collect_draws` could not (a mesh whose bounds changed).
//!
//! Draw order: the depth-writing opaque draws sort by pipeline variant, then distance to the camera (near first, so
//! the early depth test rejects what a nearer draw covers); material and mesh bindings change as the draws come.
//! The draws without a depth write (the outline masks) keep their collection order after them, and the
//! blended / faded draws come last, farthest first (equal distances in collection order): neither order is a sort
//! key. A draw's record holds its material record's address, so recording looks nothing up.
//! The window frame draws the [`WorldPart::Opaque`] part first (it owns the depth clear), then the terrain, then
//! the rest, all in one render pass ([`WorldFrame::record`]); [`WorldFrame::draw`] is the pass of its own for the
//! other views.
//!
//! Feature `world-instanced`: the opaque draws sort by pipeline, material, mesh, then a coarse distance bucket
//! (near first), and the records (with their light masks) are gathered in draw order, so consecutive draws of one
//! mesh and material are one `draw_indexed` over their slots. Front-to-back order holds only between distance
//! buckets of one mesh.
//!
//! Feature `world-zprepass`: the window frame's opaque draws are first drawn depth-only (the same vertex shader;
//! a fragment shader only for a material that discards, `GD_DEPTH_ONLY`), then drawn lit with the depth test
//! kept as the material's (non-strict) and no depth write, so each pixel is shaded about once. A pipeline whose
//! depth-only variant is missing draws as usual. The two pipelines run one vertex shader and state, not a decorated
//! invariant position (Slang has none): equal depth relies on the driver compiling the shared vertex code alike.
//! Coplanar opaque draws of different meshes both shade (the later one wins) instead of the strict test picking
//! one.
//!
//! Feature `world-gpu-driven` (implies `world-instanced`, whose sort makes the batches): the window frame
//! ([`WorldFrame::gpu_driven`]) leaves the frustum culling of its opaque static draws to a compute pass. The CPU
//! still builds every record, light mask and a [`CullRecord`] (the grown local bounds) per record, but
//! `driver::collect_draws` no longer tests unskinned draws against the main view and [`WorldFrame::prepare`] only
//! tests the draws the GPU does not cull (blended, outline and skinned ones: a skinned draw's CPU result decides its
//! palette upload). Each run of one pipeline, material and mesh in the opaque draws is a batch with one
//! `DrawIndexedIndirectCommand` (`first_instance` the run's first slot, `instance_count` 0), written into a
//! buffer of the frame slot. [`WorldFrame::cull`] (before the pass, `gd_world_cull.slang`) tests each record
//! against the view's frustum and gives each visible one the next instance of its batch (an atomic
//! `instance_count`), copying its `DrawData` and light mask to that slot of two storage buffers `WorldPush` points
//! at, so the vertex shader reads `draws[instance]` as ever. The pass issues one `draw_indexed_indirect` per batch
//! (the prepass's depth draws share them); the other draws (outline masks, blended, faded) copy through
//! unchanged and draw directly. Deviations: a batch is one mesh (every mesh owns its vertex and index buffers),
//! so a batch is one command whose culled draws are instances, not a counted list of commands: only
//! `drawIndirectFirstInstance` is needed (Anvil requires it of every device); the instance order within
//! a batch is the GPU's atomic order and changes from frame to frame; the reflection frame, the glow and the
//! offscreen views keep the CPU path.

use alloc::vec::Vec;
use anvil_ecs::entity::Entity;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, AssetTable};
use anvil_scene::math::Mat4;
use anvil_tasks::{ComputeTaskPool, TaskPool};

use super::palette::Palette;
use super::state;
use anvil_gfx::gpu;
use anvil_gfx::mesh::{GpuMesh, GpuMeshes, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{Bone, DrawData, ViewAddrs, ViewUniform};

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
    /// `GD_DISCARD`: the material can discard fragments ([`discards`]); without it the fragment shader has no
    /// `discard` and the pipeline keeps early depth.
    pub discard: bool,
    /// `GD_DEPTH_ONLY`: the prepass variant, no colour write; its fragment shader (only when `discard`) just runs
    /// the discards.
    #[cfg(feature = "world-zprepass")]
    pub depth_only: bool,
}

impl WorldVariant {
    /// The opaque draws: depth-writing, neither blended nor faded.
    #[inline]
    fn opaque(&self) -> bool {
        self.depth_write && self.blend.is_none() && self.fade.is_none()
    }
}

/// The flags of a lit material that make `gd_world.slang` discard (besides the outline mask).
const DISCARD_FLAGS: u32 = crate::render::material::FLAG_ALPHA_TEST
    | crate::render::material::FLAG_VERTEX_ALPHA
    | crate::render::material::FLAG_BONE_FADE
    | crate::render::material::FLAG_BLENDED_FADE
    | crate::render::material::FLAG_DISSOLVE;

/// Whether `mat`'s fragments can be discarded: a lit material with an alpha test, vertex alpha, bone / blended
/// fade, dissolve or outline mask; the blended and faded passes always (they are `GD_DISCARD` variants only).
fn discards(mat: &crate::render::material::GdMaterial) -> bool {
    mat.states.blend.is_some()
        || mat.states.fade.is_some()
        || (mat.params.flags.x == crate::render::material::KIND_LIT
            && (mat.params.flags.y & DISCARD_FLAGS != 0 || mat.params.outline.w > 0.5))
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
    /// The culling compute pipeline ([`Self::with_cull`]); the pipelines of the other views have none.
    #[cfg(feature = "world-gpu-driven")]
    cull: Option<gpu::ComputePipeline>,
}

/// [`WorldDraw::vis`]: `collect_draws` ran the frustum tests, with the results in [`VIS_MAIN`] / [`VIS_REFLECTED`].
pub const VIS_TESTED: u8 = 1;
/// The draw touches the main view's frustum.
pub const VIS_MAIN: u8 = 2;
/// The draw touches the reflected view's frustum.
pub const VIS_REFLECTED: u8 = 4;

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
    /// The frustum tests `collect_draws` already ran ([`VIS_TESTED`] and the results); 0: the drawer tests.
    pub vis: u8,
}

impl WorldDraw {
    /// Whether the draw is in the view `bit` ([`VIS_MAIN`] / [`VIS_REFLECTED`]) names: the carried result, else a
    /// test of `bounds` (local) against `frustum`.
    #[inline]
    fn visible(
        &self,
        bit: u8,
        bounds: Option<anvil_scene::primitives::Aabb>,
        frustum: &anvil_scene::primitives::Frustum,
    ) -> bool {
        self.no_frustum_culling
            || if self.vis & VIS_TESTED != 0 {
                self.vis & bit != 0
            } else {
                bounds_visible(bounds, self.world_from_local, frustum)
            }
    }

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
            vis: 0,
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

/// The point lights of the env record (`lights`: [3].w = count, [5 + 2i] = position + radius) whose sphere meets
/// a draw's bounds (local, grown by 1 m like the culling: wind and snow), as `gd_world.slang`'s per-draw mask.
/// No bounds or no record: every light. A light reaches a point only strictly inside its radius (`a > 0` in
/// `shade_points`), so a skipped light adds exactly nothing.
pub(super) fn light_mask(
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
    use anvil_scene::math::Vec3A;
    let m = world_from_local;
    let center = m.transform_point3a(bounds.center);
    let half = Vec3A::from_vec4(m.x_axis).abs() * (bounds.half_extents.x + 1.0)
        + Vec3A::from_vec4(m.y_axis).abs() * (bounds.half_extents.y + 1.0)
        + Vec3A::from_vec4(m.z_axis).abs() * (bounds.half_extents.z + 1.0);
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
    #[cfg(feature = "world-zprepass")]
    let depth_only = v.depth_only;
    #[cfg(not(feature = "world-zprepass"))]
    let depth_only = false;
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
        // The vertex-only depth variant takes the module of the discarding one (`build.rs`).
        ("GD_DISCARD", v.discard || depth_only),
        #[cfg(feature = "world-zprepass")]
        ("GD_DEPTH_ONLY", v.depth_only),
    ];
    let shader = super::shader::get("gd_world", &defs)?;
    let blend = v
        .blend
        .map(|(src, dst)| state::blend(blend_factor(src), blend_factor(dst), state::KEEP_ALPHA));
    let write_mask = if depth_only || v.fade == Some(crate::render::material::FadePass::Depth) {
        gpu::ColorWrites::empty()
    } else {
        gpu::ColorWrites::ALL
    };
    // A depth-only variant without a discard draws through the vertex shader alone (`build.rs` builds the module
    // only as `GD_DISCARD`).
    let fragment = if depth_only && !v.discard {
        None
    } else {
        Some("fragment")
    };
    let mut target = state::target(format, blend);
    target[0].as_mut().expect("one target").write_mask = write_mask;
    let depth = state::depth(depth_format, v.depth_compare, v.depth_write);
    Ok(pipeline::create(
        gfx,
        "anvil_gfx_world",
        shader,
        "vertex",
        fragment,
        &[vertex_layout()],
        &target,
        Some(depth),
        state::prim(state::cull(v.cull), gpu::vk::FrontFace::COUNTER_CLOCKWISE),
    ))
}

#[cfg(feature = "world-gpu-driven")]
impl WorldPipelines {
    /// The pipelines of a GPU-driven frame: the culling pipeline too, or why its shader is missing.
    pub fn with_cull(gfx: &gpu::Device) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_world_cull", &[])?;
        let cull = gfx.create_compute_pipeline(&gpu::ComputePipelineDescriptor {
            label: Some("gd_world_cull"),
            shader,
            entry: "cull",
        });
        Ok(Self {
            cull: Some(cull),
            ..Self::default()
        })
    }
}

/// The culling shader's workgroup size (`numthreads` of gd_world_cull.slang).
#[cfg(feature = "world-gpu-driven")]
const CULL_GROUP: u32 = 64;

/// One record's culling input (`CullRecord` of gd_world_cull.slang).
#[cfg(feature = "world-gpu-driven")]
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct CullRecord {
    /// The local box's centre.
    pub(super) center: [f32; 3],
    /// The record's batch (its command's index); [`NO_BATCH`]: copied untested to its own slot.
    pub(super) batch: u32,
    /// The local box's half extents grown by 1 m ([`bounds_visible`]); a negative x: no bounds, always visible.
    pub(super) half_extents: [f32; 3],
    /// The batch's first slot.
    pub(super) first: u32,
}

#[cfg(feature = "world-gpu-driven")]
const NO_BATCH: u32 = u32::MAX;

#[cfg(feature = "world-gpu-driven")]
impl CullRecord {
    /// The record of a draw with `bounds` (local); `tested: false`: always visible.
    fn new(bounds: Option<anvil_scene::primitives::Aabb>, tested: bool) -> Self {
        let (center, half_extents) = match bounds {
            Some(b) if tested => (
                b.center.to_array(),
                (b.half_extents + anvil_scene::math::Vec3A::splat(1.0)).to_array(),
            ),
            _ => ([0.0; 3], [-1.0; 3]),
        };
        Self {
            center,
            batch: NO_BATCH,
            half_extents,
            first: 0,
        }
    }
}

/// The culling dispatch's push constants (`CullPush` of gd_world_cull.slang).
#[cfg(feature = "world-gpu-driven")]
#[repr(C)]
#[derive(Copy, Clone, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct CullPush {
    pub(super) view: u64,
    pub(super) draws_in: u64,
    pub(super) masks_in: u64,
    pub(super) records: u64,
    pub(super) draws_out: u64,
    pub(super) masks_out: u64,
    pub(super) commands: u64,
    pub(super) count: u32,
    pub(super) _pad: u32,
}

/// The buffers of one frame slot, grown when a frame needs more.
#[cfg(feature = "world-gpu-driven")]
#[derive(Default)]
struct CullBuffers {
    /// One `DrawIndexedIndirectCommand` per batch.
    commands: Option<gpu::Buffer>,
    /// The compacted `DrawData` and light mask slots (`WorldPush::draws`, `light_masks`).
    draws: Option<gpu::Buffer>,
    masks: Option<gpu::Buffer>,
}

/// `slot`'s buffer with room for `size` bytes: kept while it fits, else replaced by one of the next power of two.
#[cfg(feature = "world-gpu-driven")]
fn grown(
    gfx: &gpu::Device,
    slot: &mut Option<gpu::Buffer>,
    size: u64,
    usage: gpu::BufferUsages,
    label: &'static str,
) -> gpu::Buffer {
    if let Some(buffer) = *slot
        && gfx.buffer_size(buffer) >= size
    {
        return buffer;
    }
    if let Some(old) = slot.take() {
        gfx.destroy_buffer(old);
    }
    let buffer = gfx.create_buffer(&gpu::BufferDescriptor {
        label: Some(label),
        size: size.next_power_of_two().max(4096),
        usage,
    });
    *slot = Some(buffer);
    buffer
}

/// [`WorldFrame`]'s state of the GPU culling.
#[cfg(feature = "world-gpu-driven")]
#[derive(Default)]
struct GpuCull {
    /// Per record, in collection order until the draw sort, then in draw order.
    records: Vec<CullRecord>,
    /// [`Self::records`] regathered in draw order, kept for its capacity.
    sorted: Vec<CullRecord>,
    /// Per batch: its command, and the index of its first draw in [`WorldFrame::draws`].
    commands: Vec<gpu::DrawIndexedIndirectCommand>,
    first_draws: Vec<u32>,
    /// The opaque draws, which come first in [`WorldFrame::draws`] and are all batched.
    opaque: usize,
    slots: [CullBuffers; gpu::FRAMES],
    /// This frame's command buffer (`None`: nothing to cull) and dispatch.
    command_buffer: Option<gpu::Buffer>,
    push: CullPush,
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
    materials: AssetTable<crate::render::material::GdMaterial, CachedMaterial>,
    /// The ids `materials` holds (it cannot be walked), for pruning.
    material_ids: Vec<AssetId<crate::render::material::GdMaterial>>,
    /// The [`state::Stamps::frame`] `materials` was last pruned of removed assets at.
    pruned: u64,
    draws: Vec<RecordedDraw>,
    /// The transparent draws of [`Self::prepare`]'s sort, kept for their capacity.
    transparent: Vec<RecordedDraw>,
    /// [`Self::prepare`]'s per-draw records in collection order (the arena copy is `push.draws`); a draw's slot is
    /// its record's index (`world-instanced`: its index in `draws`).
    records: Vec<DrawData>,
    /// The point lights each record's draw can reach, by slot ([`light_mask`]); the arena copy is `push.light_masks`.
    light_masks: Vec<[u32; 2]>,
    /// `records` and `light_masks` regathered in draw order (`world-instanced`), kept for their capacity.
    #[cfg(feature = "world-instanced")]
    sorted_records: Vec<DrawData>,
    #[cfg(feature = "world-instanced")]
    sorted_masks: Vec<[u32; 2]>,
    push: WorldPush,
    /// The shadow views the push indexes, and the pass's `reads`.
    shadow: Option<super::shadow::ShadowViews>,
    pub(super) palettes: HashMap<Entity, (u64, u32)>,
    skin_palettes: Vec<Option<(u64, u32)>>,
    used_skins: Vec<bool>,
    /// Per frame palette, its first matrix in the frame's one palette block (prefix sums; an unused palette adds
    /// none), then the total.
    skin_starts: Vec<u32>,
    /// Reflection views reverse the mesh winding.
    pub reverse_culling: bool,
    /// Cull ordinary static meshes against the view.
    pub cull_frustum: bool,
    /// The frame's opaque draws get a depth-only prepass ([`WorldFrame::record`]); only the window frame sets it.
    #[cfg(feature = "world-zprepass")]
    pub prepass: bool,
    /// The frame draws doll views (the offscreen drawers): its pipelines compile in `GD_DOLL`.
    pub doll_views: bool,
    /// The frame's opaque static draws are culled by [`Self::cull`] and drawn indirectly; only the window frame
    /// sets it.
    #[cfg(feature = "world-gpu-driven")]
    pub gpu_driven: bool,
    #[cfg(feature = "world-gpu-driven")]
    cull: GpuCull,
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

/// A draw of [`WorldFrame::draws`]: `variant` is the draw's logical state (it sorts and splits the parts);
/// `pipeline` is what the lit pass binds.
#[derive(Clone, Copy)]
struct RecordedDraw {
    mesh: AssetId<anvil_scene::mesh::Mesh>,
    variant: WorldVariant,
    pipeline: Option<u32>,
    /// The depth-only pipeline of an opaque draw drawn by the prepass; `None`: no prepass for it.
    #[cfg(feature = "world-zprepass")]
    prepass: Option<u32>,
    /// The sort key of equal materials (`world-instanced`).
    #[cfg(feature = "world-instanced")]
    material: AssetId<crate::render::material::GdMaterial>,
    /// The draw's batch ([`GpuCull::commands`]) among the opaque draws of a GPU-driven frame, else [`NO_BATCH`].
    #[cfg(feature = "world-gpu-driven")]
    batch: u32,
    /// The device address of the material's record.
    address: u64,
    slot: usize,
    distance: f32,
}

impl RecordedDraw {
    #[cfg(not(feature = "world-instanced"))]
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

    /// Pipeline, material, mesh, then the distance in quarter octaves (of the squared distance, so a bucket spans a
    /// factor 1.09), near first.
    #[cfg(feature = "world-instanced")]
    fn order_key(
        &self,
    ) -> (
        bool,
        u32,
        AssetId<crate::render::material::GdMaterial>,
        AssetId<anvil_scene::mesh::Mesh>,
        u32,
        usize,
    ) {
        if self.variant.depth_write {
            (
                false,
                self.pipeline.unwrap_or(u32::MAX),
                self.material,
                self.mesh,
                self.distance.to_bits() >> 21,
                self.slot,
            )
        } else {
            (true, 0, AssetId::INVALID, AssetId::INVALID, 0, self.slot)
        }
    }

    /// Whether `next` can join this draw's `draw_indexed`: the same pipeline, mesh and material (and logical
    /// state) in the next slot, so its record is the next instance.
    #[cfg(feature = "world-instanced")]
    #[inline]
    fn instances_with(&self, next: &Self) -> bool {
        self.pipeline == next.pipeline
            && self.mesh == next.mesh
            && self.address == next.address
            && self.variant == next.variant
            && next.slot == self.slot + 1
    }
}

/// Matrices one task copies at least (16 KiB): smaller jobs cost more to spawn than to copy.
const MIN_PALETTE_MATRICES_PER_TASK: usize = 256;

fn push_palette(arena: &mut gpu::FrameArena, matrices: &[Bone]) -> (u64, u32) {
    debug_assert!(!matrices.is_empty(), "a skinned draw has at least one bone");
    (arena.push_slice(matrices).address, matrices.len() as u32)
}

/// Copy each skinned draw's palette (`(draw, start, len)` into `bones`) into the arena and point the draw at it
/// (the offscreen and glow views, whose palettes are not shared per frame).
pub(super) fn upload_draw_bones(
    arena: &mut gpu::FrameArena,
    draws: &mut [WorldDraw],
    skins: &[(usize, u32, u32)],
    bones: &[Bone],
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
                if draws[skin.draw].visible(VIS_MAIN, draws[skin.draw].bounds, &frustum) {
                    self.used_skins[skin.palette] = true;
                }
            }
        }
        // One arena block for every used palette, filled across the task pool.
        self.skin_starts.clear();
        let mut total = 0u32;
        for (palette, &used) in skins.palettes.iter().zip(&self.used_skins) {
            debug_assert!(
                !palette.matrices.is_empty(),
                "a skinned draw has at least one bone"
            );
            self.skin_starts.push(total);
            total += if used {
                palette.matrices.len() as u32
            } else {
                0
            };
        }
        self.skin_starts.push(total);
        if total > 0 {
            let size = total as usize * core::mem::size_of::<Bone>();
            let (bytes, range) = arena.alloc(size);
            let block: &mut [Bone] = bytemuck::cast_slice_mut(&mut bytes[..size]);
            let (starts, palettes) = (&self.skin_starts, &skins.palettes);
            ComputeTaskPool::get_or_init(TaskPool::default).par_chunks_mut(
                block,
                MIN_PALETTE_MATRICES_PER_TASK,
                |start, part| {
                    // The palette holding `start`, then each one overlapping `part` in turn.
                    let mut p = starts.partition_point(|&s| s as usize <= start) - 1;
                    let mut at = start;
                    let end = start + part.len();
                    while at < end {
                        let (s, e) = (starts[p] as usize, starts[p + 1] as usize);
                        let n = e.min(end) - at;
                        if n > 0 {
                            part[at - start..at - start + n]
                                .copy_from_slice(&palettes[p].matrices[at - s..at - s + n]);
                        }
                        at += n;
                        p += 1;
                    }
                },
            );
            let stride = core::mem::size_of::<Bone>() as u64;
            for (index, palette) in skins.palettes.iter().enumerate() {
                if !self.used_skins[index] {
                    self.skin_palettes.push(None);
                    continue;
                }
                let pushed = (
                    range.address + u64::from(self.skin_starts[index]) * stride,
                    palette.matrices.len() as u32,
                );
                self.palettes.insert(palette.owner, pushed);
                self.skin_palettes.push(Some(pushed));
            }
        } else {
            self.skin_palettes.resize(skins.palettes.len(), None);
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
        #[cfg(feature = "world-gpu-driven")]
        {
            let cull = &mut self.cull;
            cull.records.clear();
            cull.sorted.clear();
            cull.commands.clear();
            cull.first_draws.clear();
            cull.opaque = 0;
            cull.command_buffer = None;
            cull.push.count = 0;
        }
        let reverse_z = self.reverse_culling || view.clip_from_view.z_axis.z == 0.0;
        let frame = stamps.frame();
        if stamps.removed() > self.pruned {
            self.pruned = frame;
            let table = &mut self.materials;
            self.material_ids.retain(|&id| {
                let live = materials.get(id).is_some();
                if !live && let Some(m) = table.remove(id) {
                    gfx.destroy_buffer(m.buffer);
                }
                live
            });
        }
        let frustum = view_frustum(view);
        let cull_frustum = self.cull_frustum;
        let reverse_culling = self.reverse_culling;
        let vis_bit = if reverse_culling {
            VIS_REFLECTED
        } else {
            VIS_MAIN
        };
        let visible = |draw: &WorldDraw, mesh_bounds: Option<anvil_scene::primitives::Aabb>| {
            if !cull_frustum || (reverse_culling && draw.skinned) {
                return true;
            }
            let bounds = if draw.skinned {
                draw.bounds
            } else {
                mesh_bounds
            };
            draw.visible(vis_bit, bounds, &frustum)
        };
        let default_bones_address = gfx.buffer_address(default_bones);
        // The material whose record the last draw resolved, and its address.
        let mut checked: Option<(AssetId<crate::render::material::GdMaterial>, u64)> = None;
        let mut last_variant: Option<(WorldVariant, Option<u32>)> = None;
        #[cfg(feature = "world-zprepass")]
        let mut last_depth: Option<(WorldVariant, Option<u32>)> = None;
        for draw in draws {
            let Some(gpu) = meshes.get(draw.mesh) else {
                continue;
            };
            #[cfg(not(feature = "world-gpu-driven"))]
            if !visible(draw, gpu.bounds) {
                continue;
            }
            let Some(mat) = materials.get(draw.material) else {
                continue;
            };
            // The GPU culls an opaque static draw. A skinned draw keeps its CPU test: only the draws it passes have
            // their palettes uploaded.
            #[cfg(feature = "world-gpu-driven")]
            if !(self.gpu_driven
                && !draw.skinned
                && mat.states.depth_write
                && mat.states.blend.is_none()
                && mat.states.fade.is_none())
                && !visible(draw, gpu.bounds)
            {
                continue;
            }
            let address = match checked {
                Some((id, address)) if id == draw.material => address,
                _ => {
                    let fresh = self
                        .materials
                        .get(draw.material)
                        .is_some_and(|cached| stamps.is_fresh(draw.material, cached.checked));
                    if !fresh {
                        let Some(texs) = material_textures(mat, textures) else {
                            if let Some(m) = self.materials.remove(draw.material) {
                                gfx.destroy_buffer(m.buffer);
                                self.material_ids.retain(|&id| id != draw.material);
                            }
                            continue;
                        };
                        let record = WorldMaterial {
                            params: mat.params,
                            tex: texs.map(|t| t.view_index),
                            smp: texs.map(|t| t.sampler_index),
                        };
                        match self.materials.get_mut(draw.material) {
                            Some(cached) => {
                                if bytemuck::bytes_of(&cached.record) != bytemuck::bytes_of(&record)
                                {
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
                                self.material_ids.push(draw.material);
                            }
                        }
                    }
                    let address = self
                        .materials
                        .get(draw.material)
                        .expect("resolved above")
                        .address;
                    checked = Some((draw.material, address));
                    address
                }
            };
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
            #[cfg(feature = "world-gpu-driven")]
            if self.gpu_driven {
                self.cull.records.push(CullRecord::new(
                    bounds,
                    cull_frustum && !draw.no_frustum_culling,
                ));
            }
            // Grass stores wind strength as f32 bits in MeshTag, not a character light tag.
            let tagged = draw.tag != u32::MAX && (mat.params.wind.w as u32 & 4) == 0;
            let states = mat.states;
            let strict = states.depth_strict;
            let discard = discards(mat);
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
                discard,
                #[cfg(feature = "world-zprepass")]
                depth_only: false,
            };
            // With a prepass an opaque draw draws depth-only first, then lit without a depth write and with the
            // non-strict test.
            #[cfg(feature = "world-zprepass")]
            let (lit, prepass) = {
                let mut lit = variant;
                let mut prepass = None;
                if self.prepass && variant.opaque() {
                    let depth_variant = WorldVariant {
                        tagged: false,
                        doll: false,
                        rare: discard
                            && mat.params.flags.y & crate::render::material::FLAG_DISSOLVE != 0,
                        depth_only: true,
                        ..variant
                    };
                    prepass = match last_depth {
                        Some((v, index)) if v == depth_variant => index,
                        _ => {
                            let index = p.index_of(gfx, format, depth_format, depth_variant);
                            last_depth = Some((depth_variant, index));
                            index
                        }
                    };
                    if prepass.is_some() {
                        lit.depth_write = false;
                        lit.depth_compare = if reverse_z {
                            gpu::vk::CompareOp::GREATER_OR_EQUAL
                        } else {
                            gpu::vk::CompareOp::LESS_OR_EQUAL
                        };
                    }
                }
                (lit, prepass)
            };
            #[cfg(not(feature = "world-zprepass"))]
            let lit = variant;
            let pipeline = match last_variant {
                Some((v, index)) if v == lit => index,
                _ => {
                    let index = p.index_of(gfx, format, depth_format, lit);
                    last_variant = Some((lit, index));
                    index
                }
            };
            self.draws.push(RecordedDraw {
                mesh: draw.mesh,
                variant,
                pipeline,
                #[cfg(feature = "world-zprepass")]
                prepass,
                #[cfg(feature = "world-instanced")]
                material: draw.material,
                #[cfg(feature = "world-gpu-driven")]
                batch: NO_BATCH,
                address,
                slot,
                distance: draw
                    .world_from_local
                    .w_axis
                    .truncate()
                    .distance_squared(view.world_position.truncate()),
            });
        }
        // The transparent draws go last, farthest first (equal distances in collection order). The rest sort by
        // `RecordedDraw::order_key`.
        let mut tail = core::mem::take(&mut self.transparent);
        tail.clear();
        self.draws.retain(|d| {
            let transparent = d.variant.blend.is_some() || d.variant.fade.is_some();
            if transparent {
                tail.push(*d);
            }
            !transparent
        });
        tail.sort_unstable_by(|a, b| {
            b.distance
                .total_cmp(&a.distance)
                .then_with(|| {
                    let order = |d: &RecordedDraw| match d.variant.fade {
                        Some(crate::render::material::FadePass::Depth) => 0,
                        _ => 1,
                    };
                    order(a).cmp(&order(b))
                })
                .then(a.slot.cmp(&b.slot))
        });
        self.draws.sort_unstable_by_key(RecordedDraw::order_key);
        self.draws.extend_from_slice(&tail);
        self.transparent = tail;
        // Records and masks in draw order: a draw's slot is its index, so equal consecutive draws are one run.
        #[cfg(feature = "world-instanced")]
        {
            self.sorted_records.clear();
            self.sorted_masks.clear();
            for (index, d) in self.draws.iter_mut().enumerate() {
                self.sorted_records.push(self.records[d.slot]);
                self.sorted_masks.push(self.light_masks[d.slot]);
                #[cfg(feature = "world-gpu-driven")]
                if self.gpu_driven {
                    self.cull.sorted.push(self.cull.records[d.slot]);
                }
                d.slot = index;
            }
            core::mem::swap(&mut self.records, &mut self.sorted_records);
            core::mem::swap(&mut self.light_masks, &mut self.sorted_masks);
            #[cfg(feature = "world-gpu-driven")]
            core::mem::swap(&mut self.cull.records, &mut self.cull.sorted);
        }
        #[cfg(feature = "world-gpu-driven")]
        if self.gpu_driven {
            self.upload_batches(gfx, arena, meshes);
            return;
        }
        if !self.records.is_empty() {
            self.push.draws = arena.push_slice(&self.records).address;
            self.push.light_masks = arena.push_slice(&self.light_masks).address;
        }
    }

    /// Batches the opaque draws (the front of [`Self::draws`], sorted into runs of one pipeline, material and mesh)
    /// and uploads what [`Self::cull`] and the pass read: the commands to this frame slot's buffer, the records to
    /// the arena, and the slot's compacted draw and mask buffers (which `push` points at).
    #[cfg(feature = "world-gpu-driven")]
    fn upload_batches(
        &mut self,
        gfx: &gpu::Device,
        arena: &mut gpu::FrameArena,
        meshes: &GpuMeshes,
    ) {
        let cull = &mut self.cull;
        let draws = &mut self.draws;
        let mut start = 0;
        while start < draws.len() && draws[start].variant.opaque() {
            let mut end = start + 1;
            while end < draws.len() && draws[end - 1].instances_with(&draws[end]) {
                end += 1;
            }
            let batch = cull.commands.len() as u32;
            cull.commands.push(gpu::DrawIndexedIndirectCommand {
                index_count: meshes
                    .get(draws[start].mesh)
                    .expect("a recorded draw has its mesh")
                    .index_count,
                instance_count: 0,
                first_index: 0,
                vertex_offset: 0,
                first_instance: start as u32,
            });
            cull.first_draws.push(start as u32);
            for d in &mut draws[start..end] {
                d.batch = batch;
            }
            for r in &mut cull.records[start..end] {
                r.batch = batch;
                r.first = start as u32;
            }
            start = end;
        }
        cull.opaque = start;
        let count = self.records.len();
        if count == 0 {
            return;
        }
        let buffers = &mut cull.slots[arena.slot()];
        let commands = grown(
            gfx,
            &mut buffers.commands,
            (cull.commands.len() * gpu::DrawIndexedIndirectCommand::STRIDE as usize) as u64,
            gpu::BufferUsages::STORAGE | gpu::BufferUsages::INDIRECT | gpu::BufferUsages::COPY_DST,
            "gd_world_cull_commands",
        );
        gfx.write_buffer(commands, 0, bytemuck::cast_slice(&cull.commands));
        let draws_out = grown(
            gfx,
            &mut buffers.draws,
            (count * core::mem::size_of::<DrawData>()) as u64,
            gpu::BufferUsages::STORAGE,
            "gd_world_cull_draws",
        );
        let masks_out = grown(
            gfx,
            &mut buffers.masks,
            (count * core::mem::size_of::<[u32; 2]>()) as u64,
            gpu::BufferUsages::STORAGE,
            "gd_world_cull_masks",
        );
        cull.command_buffer = Some(commands);
        cull.push = CullPush {
            view: self.push.view,
            draws_in: arena.push_slice(&self.records).address,
            masks_in: arena.push_slice(&self.light_masks).address,
            records: arena.push_slice(&cull.records).address,
            draws_out: gfx.buffer_address(draws_out),
            masks_out: gfx.buffer_address(masks_out),
            commands: gfx.buffer_address(commands),
            count: count as u32,
            _pad: 0,
        };
        self.push.draws = cull.push.draws_out;
        self.push.light_masks = cull.push.masks_out;
    }

    /// The culling pass of a GPU-driven frame (outside any render pass, before the pass that draws): tests the
    /// records against the view and fills the batches' instances. Its writes are ordered before the indirect
    /// commands and the vertex shader's reads.
    #[cfg(feature = "world-gpu-driven")]
    pub fn cull(&self, encoder: &mut gpu::CommandEncoder, p: &WorldPipelines) {
        let Some(pipeline) = p.cull else {
            return;
        };
        let push = &self.cull.push;
        if push.count == 0 {
            return;
        }
        // The commands were written by this frame's upload copy.
        encoder.buffer_barrier(
            gpu::BufferUse::TRANSFER_WRITE,
            gpu::BufferUse::COMPUTE_READ | gpu::BufferUse::COMPUTE_WRITE,
        );
        encoder.set_compute_pipeline(pipeline);
        encoder.push(0, push);
        encoder.dispatch(push.count.div_ceil(CULL_GROUP), 1, 1);
        encoder.buffer_barrier(
            gpu::BufferUse::COMPUTE_WRITE,
            gpu::BufferUse::INDIRECT_READ | gpu::BufferUse::SHADER_READ,
        );
    }

    /// Begins a pass over `target` and `depth` and records the `part` of the draws ([`Self::record`]). A
    /// [`gpu::Load::Clear`] depth begins the pass even with nothing to draw, so the clear happens.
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
        marks: &mut super::driver::GpuMarks<'_>,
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
        self.record(&mut pass, p, meshes, part, marks);
    }

    /// Records the `part` of the draws into the open `pass` (whose attachments are the frame's target and depth,
    /// its `reads` the shadow maps). With `world-zprepass` and [`Self::prepass`], [`WorldPart::Opaque`] starts with
    /// the depth-only draws; the frame then records [`WorldPart::Rest`] and never [`WorldPart::All`].
    pub fn record(
        &self,
        pass: &mut gpu::RenderPass<'_>,
        p: &WorldPipelines,
        meshes: &GpuMeshes,
        part: WorldPart,
        marks: &mut super::driver::GpuMarks<'_>,
    ) {
        #[cfg(feature = "world-zprepass")]
        if self.prepass && part == WorldPart::Opaque {
            self.record_draws(
                pass,
                p,
                meshes,
                part,
                true,
                &mut super::driver::GpuMarks::default(),
            );
        }
        self.record_draws(
            pass,
            p,
            meshes,
            part,
            #[cfg(feature = "world-zprepass")]
            false,
            marks,
        );
    }

    /// The draws of `part` through their lit pipelines (`depth`: through the depth-only ones).
    fn record_draws(
        &self,
        pass: &mut gpu::RenderPass<'_>,
        p: &WorldPipelines,
        meshes: &GpuMeshes,
        part: WorldPart,
        #[cfg(feature = "world-zprepass")] depth: bool,
        _marks: &mut super::driver::GpuMarks<'_>,
    ) {
        let mut push = self.push;
        let mut cur_pipeline: Option<u32> = None;
        let mut cur_mesh: Option<(AssetId<anvil_scene::mesh::Mesh>, &GpuMesh)> = None;
        let mut cur_material: Option<u64> = None;
        // GPU time per pipeline group ([`mark_group`]), dev `GD_GPU_TIMES` only.
        #[cfg(feature = "dev")]
        let mut group: Option<usize> = None;
        let draws = &self.draws;
        // A GPU-driven frame records the batches of its opaque part and the direct draws after them.
        #[cfg(feature = "world-gpu-driven")]
        let (mut i, end) = match (self.gpu_driven, part) {
            (false, _) | (true, WorldPart::All) => (0, draws.len()),
            (true, WorldPart::Opaque) => (0, self.cull.opaque),
            (true, WorldPart::Rest) => (self.cull.opaque, draws.len()),
        };
        #[cfg(not(feature = "world-gpu-driven"))]
        let (mut i, end) = (0, draws.len());
        while i < end {
            let draw = &draws[i];
            i += 1;
            #[cfg(feature = "world-zprepass")]
            let pipeline = if depth { draw.prepass } else { draw.pipeline };
            #[cfg(not(feature = "world-zprepass"))]
            let pipeline = draw.pipeline;
            let Some(index) = pipeline else {
                continue;
            };
            let opaque = draw.variant.opaque();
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
            if cur_material != Some(draw.address) {
                push.material = draw.address;
                cur_material = Some(draw.address);
                new_material = true;
            }
            if cur_pipeline != Some(index) {
                #[cfg(feature = "dev")]
                mark_group(_marks, pass, &mut group, Some(&draw.variant));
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
            #[cfg(feature = "world-gpu-driven")]
            if self.gpu_driven && opaque {
                // The batch's draws are the instances its command holds; skip the rest of its run.
                while i < end && draws[i].batch == draw.batch {
                    i += 1;
                }
                let commands = self.cull.command_buffer.expect("opaque draws have a batch");
                pass.draw_indexed_indirect(
                    commands.range(
                        u64::from(draw.batch) * u64::from(gpu::DrawIndexedIndirectCommand::STRIDE),
                    ),
                    1,
                    gpu::DrawIndexedIndirectCommand::STRIDE,
                );
                continue;
            }
            let slot = draw.slot as u32;
            #[allow(unused_mut)] // one instance without `world-instanced`
            let mut count = 1;
            #[cfg(feature = "world-instanced")]
            {
                let mut last = draw;
                while i < draws.len() && last.instances_with(&draws[i]) {
                    last = &draws[i];
                    i += 1;
                    count += 1;
                }
            }
            pass.draw_indexed(0..gpu.index_count, 0, slot..slot + count);
        }
        #[cfg(feature = "dev")]
        mark_group(_marks, pass, &mut group, None);
    }
}

/// Ends the running pipeline group's GPU time with its mark when `next` (`None`: the pass's end) starts another.
/// Groups: blended / non-depth-writing draws, else skinned × rare × culled.
#[cfg(feature = "dev")]
fn mark_group(
    marks: &mut super::driver::GpuMarks<'_>,
    pass: &mut gpu::RenderPass<'_>,
    group: &mut Option<usize>,
    next: Option<&WorldVariant>,
) {
    const LABELS: [&str; 9] = [
        "w_static",
        "w_skin",
        "w_rare",
        "w_skin_rare",
        "w_static_2s",
        "w_skin_2s",
        "w_rare_2s",
        "w_skin_rare_2s",
        "w_blend",
    ];
    let Some(times) = marks.as_deref_mut() else {
        return;
    };
    let next = next.map(|v| {
        if !v.depth_write || v.blend.is_some() || v.fade.is_some() {
            8
        } else {
            usize::from(v.skinned) | usize::from(v.rare) << 1 | usize::from(v.cull == 0) << 2
        }
    });
    if next == *group {
        return;
    }
    if let Some(g) = *group {
        times.mark_pass(pass, LABELS[g]);
    }
    *group = next;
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
