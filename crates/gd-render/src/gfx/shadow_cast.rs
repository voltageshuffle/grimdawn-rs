//! The gfx layer's own shadow caster pass: renders the sun's LiSPSM map and the point lights'
//! down-hemisphere paraboloids into the two depth textures the receivers (`gd_shadow.slang`,
//! reached through the bindless indices of [`ShadowViews`]) sample.
//!
//! Layout (every pass clears and stores exactly the texels its map uses; a map no caster reaches gets no pass and no
//! binding: the sun's receiver record is disabled, the light's layer is −1, and the receivers read lit):
//! - Sun texture: `map_size` × `map_size` (`render::shadow::map_size`), one Depth16Unorm layer per cascade ([`CASCADES`], 1 by default) (the receiver's −0.001 bias is
//!   65× the D16 step; the half-size target halves the map's fill bandwidth).
//!   The engine's `BuildShadowDirectional` matrix (`render::shadow::build_directional`)
//!   in reverse Z (`to_shadow_clip`): cleared 0 = far, tested GreaterEqual. The receiver converts
//!   its NDC z back with the −0.001 bias and reads lit when stored ≤ receiver
//!   (`gd_shadow.slang sun_shadow`).
//! - Point array: Depth16Unorm, P × P with a 2-level mip chain, P = the quality's
//!   full point-map size (`render::point_shadow::pools`). Full map i is layer i at mip 0 (P²),
//!   half map j is layer j at mip 1 (P/2)²: the half pool reuses the full pool's layers, so the
//!   array has max(full, half) layers and is recreated only on a quality change, not when lights
//!   come and go. The array's mips are never filtered: the receiver loads texels at the map's
//!   own level. D16 steps the 29.9 m paraboloid depth in 0.46 mm, far under the receiver's
//!   9 mm bias (−0.0003 of that range).
//! - Points: ONE paraboloid of the hemisphere below the light (`pLightShadowVS`,
//!   the math the original paraboloid clip wrote): clip xy = (q.x, q.z)/(q.y − 1)
//!   in the light frame rows (−1,0,0), (0,1,0), (0,0,−1), depth = 1 − (d − 0.1)/29.9
//!   (reverse of the engine's linear depth; cleared 0 = far), the engine's 1-texel viewport
//!   border inside the W×W map. Above the horizon the vertex clips (z = −1)
//!   and the fragment takes the engine's `a·(0.5 − q.y) ≥ 0.5` test. The receiver joins its
//!   env light to the map by position (`gfx::shadow::ShadowInputs::upload`). A caster is not
//!   drawn into a map it cannot reach: beyond min(range, 30 m) of the light (the paraboloid's
//!   depth clip) or entirely above the light's horizon.
//!
//! Draws: one list sorted by (alpha-test / dissolve cut, [`SUN_BAND`] slab along the sun's light, pipeline variant,
//! material, mesh): the opaque casters (no fragment stage on the sun map) come first, nearest slab to the sun first
//! so the early depth test rejects the casters behind them. Every map walks it for the casters that reach it, the
//! passes alternately forwards and backwards so a pass starts on the pipeline, material and mesh the previous one
//! ended on, and joins consecutive casters of one variant, material and mesh into one instanced draw: instance i
//! reads its caster index from the frame's index list (`build_batches`, the maps in parallel). The opaque
//! sun variant has no fragment stage; an opaque point variant has the horizon-test fragment but reads no material;
//! only the alpha-test / dissolve / wind variants read the material record. The unskinned windless variants read the
//! mesh's compact position+uv0 stream (20 B per vertex) instead of the full 68 B vertex (wind needs the vertex colour):
//! for model meshes its welded, Tipsify-ordered shadow geometry (`anvil_scene::mesh::ShadowGeometry`, built by the
//! model loader), the cut variants drawing the list welded by position + uv0, the rest the one welded by position,
//! which the loader simplified within a geometric bound (`model` module doc, `SHADOW_ERROR`).
//!
//! Sun culling: a caster is drawn into the sun map when its box meets the map's clip volume and the receiver body's
//! extrusion toward the sun (`render::shadow::SunScratch::volume`, [`VOLUME_MARGIN`]): the map's light-space
//! trapezoid is wider than that extrusion, and a caster beside it shadows nothing in the body. A reflected view reads
//! the same map, so what it shows outside the main view's body is lit by the casters of the main view only.
//!
//! Cost: the caster pass is bound by triangle setup (the vertices shaded per triangle), not by fill or fragments.
//!
//! Compile-time alternatives (Cargo features of this crate, all off by default; the receiver ones are in
//! `gd_shadow.slang`):
//! - `shadow-d32`: both map formats are Depth32Float instead of Depth16Unorm.
//! - `shadow-csm`: the sun texture has [`CASCADES`] layers, one orthographic cascade map each (`render::shadow`: the
//!   view-depth split, the texel-snapped fits); [`SunMap`] carries their matrices, the view-depth row and the cascade
//!   ends for the receiver. Each cascade is a map of the same size, drawn by its own pass over the casters its volume
//!   reaches (map-mask bit c; the point maps follow at bit [`CASCADES`] + i). A cascade no caster reaches gets no
//!   pass and a zero matrix in the receiver record, which reads lit. Costs [`CASCADES`] × the single map's memory and
//!   caster passes; the receivers' extra work is the cascade pick (three compares, no extra taps).
//! - `shadow-slope-bias`: the caster pipelines carry a rasteriser depth bias (2 steps + 2.5 × the depth slope, away from
//!   the sun), and the receivers' constant bias shrinks to −0.0002 (sun) / −0.0001 (point) from the engine's −0.001 /
//!   −0.0003.
//! - `shadow-point-cache`: each point map's stable static casters (no wind, no dissolve cut) are kept in a cache layer
//!   (a second texture shaped as the point array: twice the point maps' memory) and copied into the map each frame,
//!   after which only the other casters are drawn over the copy. A slot's cache layer is keyed by its light's position,
//!   cull range and map width and by [`StaticCasters`]' generation, so it survives a change of the lights' order (the
//!   lights are matched to the slots holding their key) and is rebuilt when the light moves, its range changes or
//!   a static row changes. A key seen for the first time is drawn the plain way for that frame and built on the
//!   next, so a moving light pays nothing for the cache; a frame with a static draw still loading builds nothing.
//!   A static caster with wind or a dissolve cut moves its depth without its row changing: it is drawn every frame
//!   with the dynamic casters.
//!
//! Casters: the visible layer-0 `GdMaterial` meshes without `NotShadowCaster` (terrain,
//! water, grass, decals, FX and the outline / no-depth-write passes carry it or write no
//! depth), lit kind only (the emissive / multiply scroll FX do not cast), skinned meshes through the same bone-palette contract
//! (joint world × inverse bindpose). The scene bounds for the LiSPSM fit
//! union those meshes' boxes with the terrain / water `SceneBlocks` in the view frustum;
//! the caster boxes union per model root for the sun-side cap. A skinned caster uses the world's
//! palette of its entity, else the main view's palette of its skeleton or one built here per
//! skeleton, laid out once in the frame arena; the parts of a skeleton share it. A skinned caster's map mask comes
//! from its posed box ([`SkinBounds`]), which takes its palette: one whose model box
//! (the box the main view culls it by) grown by [`SKIN_REACH`] reaches no map is dropped before that, so the
//! skeletons far from the view resolve no palette (deviation: the engine has no such second box).
//!
//! The caster scan, the skeletons' palettes and the per-map culling run across the task pool: the
//! casters come in no fixed order (the draws are sorted once, [`ShadowCaster::prepare`]).
//! The scene's caster, point and palette lists are [`CastScratch`]'s buffers, lent to the frame's [`CastScene`]
//! and handed back by [`CastScratch::recycle`] once the frame is recorded. A main-view skeleton's palette is the one
//! the world pass uploaded (by its [`SkinFrame`] palette index); only the skeletons it did not upload get a copy.
//!
//! Static casters (the [`StaticTransform`] scenery, unskinned) are not rescanned per frame: [`StaticCasters`] keeps
//! their casters and scene-bounds boxes in a 16 m grid, their draws pre-sorted and their records in a persistent
//! buffer, rebuilt only when one of their rows changes. Per frame the cells in view feed the scene bounds and the
//! cells reaching a map have their members culled (their [`CullBox`]es only); their draws merge into the frame's
//! dynamic ones.
//!
//! PORT: the engine orders its shadow draws per caster by depth; the slabs trade a little of that early-Z order for
//! the instanced draws.
//!
//! Wind: a caster whose material sways (`GdParams::wind.y` ≠ 0) moves its vertices by the same foliage wind as the
//! visible pass (`gd_world.slang wind_offset`, pre- or post-skin by the mode), so the shadow follows the leaves; its
//! boxes grow by 1 m for the culling, as the visible draws'.
//! The dissolve cut applies to the point maps only, as the engine's `lightShadowPS`.

use anvil_platform::math::Float as _;
use anvil_platform::slice::{SliceExt as _, SliceSort as _};
use anvil_platform::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_platform::collections::{HashSet, InsertMap};
use anvil_scene::assets::{AssetEvent, AssetId, AssetTable, Assets};
use anvil_scene::light::{NotShadowCaster, PointLight};
use anvil_scene::math::{Affine3A, Mat4, ObbClass, Vec3, Vec4};
use anvil_scene::mesh::{Mesh, Mesh3d, MeshAabbs};
use anvil_scene::primitives::Aabb;
use anvil_scene::skin::{SkinnedMesh, SkinnedMeshInverseBindposes};
use anvil_scene::transform::{GlobalTransform, StaticTransform};
use anvil_scene::visibility::{InheritedVisibility, RenderLayers, Visibility};
use anvil_tasks::{ComputeTaskPool, TaskPool};

use super::palette::{Palette, SkinGroups};
use super::shadow::{ShadowInputs, ShadowPoint, ShadowViews};
use super::skin_bounds::SkinBounds;
use super::world::{SkinDraw, SkinFrame, SkinPose};
use crate::camera::world_projection;
use crate::render::material::{FLAG_DISSOLVE, GdMaterial, GdParams, KIND_LIT};
use crate::render::point_shadow::{
    ShadowPriority, assign, in_view, lights_cast, pools, priority_casts, scissor_area,
};
#[cfg(not(feature = "shadow-csm"))]
use crate::render::shadow::build_directional;
use crate::render::shadow::{
    CASCADES, MAX_SHADOW_DISTANCE, SHADOW_SOFTNESS, SceneBlocks, ShadowScene, SunScratch,
    SunShadowSettings, map_size, to_shadow_clip,
};
#[cfg(feature = "shadow-csm")]
use crate::render::shadow::{build_cascade, cascade_ends, slice_corners};
use anvil_gfx::gpu;
use anvil_gfx::material::MeshMaterial3d;
use anvil_gfx::mesh::{GpuMesh, GpuMeshes, shadow_vertex_layout, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{Bone, DollRig, GfxView};

/// The sun's maps of a frame: one per cascade (layer c of the sun texture), one without `shadow-csm`.
#[derive(Clone, Copy)]
pub struct SunMap {
    /// Clip-from-world per cascade; zero for a cascade without a map.
    pub clip: [Mat4; CASCADES],
    /// Bit c: cascade c has a map.
    pub valid: u32,
    pub texel: f32,
    /// `shadow-csm`: view depth = dot(xyz, world position) + w, and where each cascade ends in it (the unused
    /// components +∞).
    #[cfg(feature = "shadow-csm")]
    pub depth_row: Vec4,
    #[cfg(feature = "shadow-csm")]
    pub splits: Vec4,
}

/// The map-mask bits of the sun's cascades (bit c = cascade c); point map i is bit [`CASCADES`] + i.
const SUN_MASK: u32 = (1 << CASCADES) - 1;

/// The paraboloid's depth reach (`(d − 0.1)/29.9` clips beyond it), m.
const POINT_REACH: f32 = 30.0;

/// A point light that got a map: its env position, map width and the caster cull radius.
#[derive(Clone, Copy)]
pub struct CastPoint {
    pub pos: Vec3,
    pub width: u32,
    pub range: f32,
}

#[derive(Clone, Copy)]
enum PaletteRef {
    Main(usize),
    Own(usize),
}

pub struct Caster {
    pub entity: Entity,
    pub mesh: AssetId<Mesh>,
    pub material: AssetId<GdMaterial>,
    pub world_from_local: Affine3A,
    /// The frame's bone palette (joint world × inverse bindpose); `None` on static meshes.
    palette: Option<PaletteRef>,
    actor: Entity,
    pub center: Vec3,
    pub half: Vec3,
    /// World half extents padded for floating-point transform error, for sun culling.
    sun_half: Vec3,
    /// The maps it reaches: the sun's cascades ([`SUN_MASK`]), then the point maps.
    map_mask: u32,
    pub skinned: bool,
    pub cull: u8,
    pub alpha_test: bool,
    pub dissolve: bool,
    /// The material's foliage wind moves the vertices.
    pub wind: bool,
}

pub struct CastScene<'a> {
    pub sun_size: u32,
    /// The point array's layer size (the full point-map width) and the pools: the first
    /// `point_full` maps are full size, the next `point_half` half size.
    pub point_size: u32,
    pub point_full: usize,
    pub point_half: usize,
    pub sun: Option<SunMap>,
    pub casters: Vec<Caster>,
    pub points: Vec<CastPoint>,
    main: &'a [SkinPose<'a>],
    /// The palettes of the skeletons the main view did not draw ([`PaletteRef::Own`]); `None` where a
    /// joint or the bindposes are missing.
    own: Vec<Option<Palette<'a>>>,
    /// The cached static casters with this frame's map masks; `None` when no map is drawn.
    statics: Option<&'a StaticCasters>,
    /// The sun light's travel direction (the draw order's "nearest to the sun first" axis).
    light: Vec3,
}

/// The mesh rows the caster scan reads.
pub type CastRow = (
    Entity,
    &'static Mesh3d,
    &'static GlobalTransform,
    &'static MeshMaterial3d<GdMaterial>,
    Option<&'static Aabb>,
    Option<&'static ChildOf>,
    Option<&'static RenderLayers>,
    Option<&'static Visibility>,
    Option<&'static InheritedVisibility>,
    Option<&'static SkinnedMesh>,
    Has<NotShadowCaster>,
);
/// The rows scanned every frame: what moves or is skinned.
pub type DynamicRows = Or<(Without<StaticTransform>, With<SkinnedMesh>)>;
/// The rows [`StaticCasters`] caches.
pub type StaticRows = (With<StaticTransform>, Without<SkinnedMesh>);
/// A cached row whose caster or box may have changed (a despawn shows in the row count).
/// Every component in the `Or` has the engine's summary tick (`HAS_SUMMARY_TICK`), so a table
/// without a change is skipped whole; one without it would have every static row tested every frame.
pub type StaticChanges = (
    With<StaticTransform>,
    Without<SkinnedMesh>,
    Or<(
        Changed<Mesh3d>,
        Changed<MeshMaterial3d<GdMaterial>>,
        Changed<GlobalTransform>,
        Changed<Aabb>,
        Changed<ChildOf>,
        Changed<RenderLayers>,
        Changed<Visibility>,
        Changed<InheritedVisibility>,
        Added<NotShadowCaster>,
    )>,
);

/// Edge of the static caster grid's cells, m.
const CELL: f32 = 16.0;
/// In a cell's frame mask, bit `SURE_SHIFT + c`: the whole cell is inside cascade c's volume, so its members skip
/// that cascade's test.
const SURE_SHIFT: u32 = 28;
/// A caster index (in the frame's index list) with this bit reads the static records, else the frame's.
const STATIC_BIT: u32 = 1 << 31;
/// The static draw order is re-sorted once the sun turned by more than ~1°.
const RESORT_COS: f32 = 0.999_85;
/// The draws go front to back in slabs this deep along the sun's light, m: the casters of one mesh in a slab are one
/// instanced draw. Finer slabs keep more of the early depth test's rejections and split more draws.
const SUN_BAND: f32 = 8.0;

/// How far (m) inside the view frustum a static cell must lie to skip testing its members: far above the
/// rounding of a member's own test.
const CONTAINED_MARGIN: f32 = 0.01;

/// A static caster's culling box, the only caster data the per-frame passes read.
struct CullBox {
    center: Vec3,
    /// Point-map half extents ([`Caster::half`]) and sun-map ones ([`Caster::sun_half`]).
    half: Vec3,
    sun_half: Vec3,
}

/// A cell of the static grid: the unions of its members' boxes and their ranges. A member box lies inside its
/// cell's union, so a test that rejects the union rejects every member.
struct Cell {
    /// The union of the scene-bounds boxes (`bounds` in [`StaticCasters::boxes`]).
    bound_lo: Vec3,
    bound_hi: Vec3,
    /// The unions of the casters' sun boxes (centre ± `sun_half`) and point boxes (centre ± `half`).
    sun_lo: Vec3,
    sun_hi: Vec3,
    point_lo: Vec3,
    point_hi: Vec3,
    bounds: (u32, u32),
    /// Its members' range in [`StaticCasters::casters`] (sorted by cell).
    casters: (u32, u32),
    /// The casters without a finite box sit in one cell that reaches every map.
    loose: bool,
}

/// A static caster's draw, sorted once per rebuild or sun turn: a [`CastItem`] without the frame's mask and
/// material address.
struct StaticItem {
    shape: CastVariant,
    order: u32,
    material: Option<AssetId<GdMaterial>>,
    /// Index in [`StaticCasters::materials`] (`u32::MAX`: the variant reads no material).
    slot: u32,
    mesh: AssetId<Mesh>,
    caster: u32,
}

#[derive(Default)]
struct StaticScan {
    casters: Vec<Caster>,
    bounds: Vec<(Vec3, Vec3)>,
    meshes: Vec<AssetId<Mesh>>,
    missing: bool,
}

/// The casters and scene-bounds boxes of the [`StaticTransform`] meshes, rebuilt only when one of their rows
/// changes, a mesh they use loads, a material they missed arrives or a session starts. Per frame only the grid
/// cells in view are tested and the cached draws merged in; their records live in a persistent GPU buffer
/// ([`ShadowCaster::prepare`]). Invariant: a material's caster flags (kind, depth write, outline, cull, alpha
/// test, dissolve, wind) do not change while a handle holds it; the see-through fade swaps handles.
#[derive(Default)]
pub struct StaticCasters {
    built: bool,
    dirty: bool,
    /// The static rows at the last rebuild.
    rows: usize,
    meshes: HashSet<AssetId<Mesh>>,
    /// A row's material was not loaded at the last rebuild.
    missing_material: bool,
    /// Bumped by every rebuild: the GPU records follow it.
    generation: u64,
    casters: Vec<Caster>,
    /// Per caster, its culling box.
    cull: Vec<CullBox>,
    /// Each caster's cell.
    cell_of: Vec<u32>,
    boxes: Vec<(Vec3, Vec3)>,
    cells: Vec<Cell>,
    /// Per model root: (centre, half) of its casters' boxes, for the sun-side cap.
    actors: Vec<(Vec3, Vec3)>,
    materials: Vec<AssetId<GdMaterial>>,
    items: Vec<StaticItem>,
    /// The pipeline variants of the casters ([`CastVariant::of`] bits).
    variants: u128,
    sorted_light: Vec3,
    /// This frame's maps per caster (0: none).
    masks: Vec<u32>,
    cell_masks: Vec<u32>,
    /// [`Self::update_masks`]' work list: (caster, its cell's mask, then its own).
    live: Vec<(u32, u32)>,
    scans: anvil_platform::sync::PerThread<StaticScan>,
    /// Rebuild scratch: per model root its casters' box union; per material its slot.
    // Dense: filled per frame, probed per mesh, then every box is walked once for the cull list.
    actor_boxes: anvil_platform::collections::DenseMap<Entity, (Vec3, Vec3)>,
    // Cleared per rebuild, one entry per alpha-tested caster, a few hundred materials: window-probed.
    slot_of: InsertMap<AssetId<GdMaterial>, u32>,
}

/// The cell key of a box centre (`i64::MAX` for a non-finite one).
fn cell_key(c: Vec3) -> i64 {
    if !c.is_finite() {
        return i64::MAX;
    }
    let x = (c.x / CELL).floor() as i32;
    let z = (c.z / CELL).floor() as i32;
    (i64::from(x) << 32) | i64::from(z as u32)
}

/// The draw order of a caster centred at `center`: its [`SUN_BAND`] slab along the light's travel, nearest the sun
/// first.
fn sun_order(center: Vec3, light: Vec3) -> u32 {
    let d = center.dot(light) / SUN_BAND;
    if !d.is_finite() {
        return 0;
    }
    (d.floor() as i32 as u32) ^ (1 << 31)
}

impl StaticCasters {
    /// Marks the cache stale when its rows changed since the last frame. Runs every frame before the renderer's
    /// early-outs, shadows on or not: the change filter's ticks and the material events advance every run.
    pub(super) fn note_changes(
        &mut self,
        rows: usize,
        changed: bool,
        mesh_events: &[AssetEvent<Mesh>],
        material_events: &[AssetEvent<GdMaterial>],
        new_session: bool,
    ) {
        self.dirty |= !self.built
            || new_session
            || changed
            || rows != self.rows
            || mesh_events.iter().any(|e| self.meshes.contains(&e.id()))
            || (self.missing_material
                && material_events
                    .iter()
                    .any(|e| matches!(e, AssetEvent::Added { .. })));
    }

    #[cold]
    fn rebuild(
        &mut self,
        rows: &Query<CastRow, StaticRows>,
        materials: &Assets<GdMaterial>,
        mesh_bounds: &MeshAabbs,
    ) {
        self.built = true;
        self.dirty = false;
        self.generation += 1;
        self.rows = rows.iter().len();
        let main_layer = RenderLayers::layer(0);
        let scans = &self.scans;
        rows.par_iter().for_each(
            |(e, m, gt, mat, aabb, parent, layers, vis, ivis, _, no_cast)| {
                if hidden(vis, ivis) || !layers.is_none_or(|l| l.intersects(&main_layer)) {
                    return;
                }
                scans.scope_or(StaticScan::default, |scan| {
                    scan.meshes.push(m.0.id());
                    let Some(material) = materials.get(mat.0.id()) else {
                        scan.missing = true;
                        return;
                    };
                    let (world, caster) = scan_row(
                        e,
                        m.0.id(),
                        gt,
                        mat.0.id(),
                        material,
                        aabb,
                        parent,
                        false,
                        no_cast,
                        mesh_bounds,
                    );
                    if let Some(b) = world {
                        scan.bounds.push(b);
                    }
                    if let Some(c) = caster {
                        scan.casters.push(c);
                    }
                });
            },
        );
        self.casters.clear();
        self.boxes.clear();
        self.meshes.clear();
        self.missing_material = false;
        for scan in self.scans.iter_mut() {
            self.casters.append(&mut scan.casters);
            self.boxes.append(&mut scan.bounds);
            self.meshes.extend(scan.meshes.drain(..));
            self.missing_material |= core::mem::take(&mut scan.missing);
        }
        self.casters.unstable_sort_by_key(|c| cell_key(c.center));
        self.cull.clear();
        self.cull.extend(self.casters.iter().map(|c| CullBox {
            center: c.center,
            half: c.half,
            sun_half: c.sun_half,
        }));
        self.boxes
            .unstable_sort_by_key(|(lo, hi)| cell_key((*lo + *hi) * 0.5));
        // The cells: one sweep over both key-sorted lists.
        self.cells.clear();
        self.cell_of.clear();
        let empty = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        let (mut ci, mut bi) = (0, 0);
        while ci < self.casters.len() || bi < self.boxes.len() {
            let ck = self
                .casters
                .get(ci)
                .map_or(i64::MAX, |c| cell_key(c.center));
            let bk = self
                .boxes
                .get(bi)
                .map_or(i64::MAX, |(lo, hi)| cell_key((*lo + *hi) * 0.5));
            let key = ck.min(bk);
            let cell_index = self.cells.len() as u32;
            let mut cell = Cell {
                bound_lo: empty.0,
                bound_hi: empty.1,
                sun_lo: empty.0,
                sun_hi: empty.1,
                point_lo: empty.0,
                point_hi: empty.1,
                bounds: (bi as u32, bi as u32),
                casters: (ci as u32, ci as u32),
                loose: key == i64::MAX,
            };
            while let Some((lo, hi)) = self.boxes.get(bi)
                && cell_key((*lo + *hi) * 0.5) == key
            {
                cell.bound_lo = cell.bound_lo.min(*lo);
                cell.bound_hi = cell.bound_hi.max(*hi);
                bi += 1;
            }
            cell.bounds.1 = bi as u32;
            while let Some(c) = self.casters.get(ci)
                && cell_key(c.center) == key
            {
                if !cell.loose {
                    cell.sun_lo = cell.sun_lo.min(c.center - c.sun_half);
                    cell.sun_hi = cell.sun_hi.max(c.center + c.sun_half);
                    cell.point_lo = cell.point_lo.min(c.center - c.half);
                    cell.point_hi = cell.point_hi.max(c.center + c.half);
                }
                self.cell_of.push(cell_index);
                ci += 1;
            }
            cell.casters.1 = ci as u32;
            self.cells.push(cell);
        }
        // The model roots' boxes, the material slots and the draws.
        let (actors, slots) = (&mut self.actor_boxes, &mut self.slot_of);
        actors.clear();
        slots.clear();
        self.materials.clear();
        self.items.clear();
        self.variants = 0;
        for (i, c) in self.casters.iter().enumerate() {
            if c.center.is_finite() && c.half.is_finite() {
                let (lo, hi) = (c.center - c.half, c.center + c.half);
                actors
                    .entry(c.actor)
                    .and_modify(|(a, b)| {
                        *a = a.min(lo);
                        *b = b.max(hi);
                    })
                    .or_insert((lo, hi));
            }
            let shape = CastVariant::of(c);
            self.variants |= 1 << shape.0;
            let reads = c.alpha_test || c.dissolve || c.wind;
            let slot = if reads {
                *slots.entry(c.material).or_insert_with(|| {
                    self.materials.push(c.material);
                    self.materials.len() as u32 - 1
                })
            } else {
                u32::MAX
            };
            self.items.push(StaticItem {
                shape,
                order: 0,
                material: reads.then_some(c.material),
                slot,
                mesh: c.mesh,
                caster: i as u32,
            });
        }
        self.actors.clear();
        self.actors.extend(
            actors
                .values()
                .map(|&(lo, hi)| ((lo + hi) * 0.5, (hi - lo) * 0.5)),
        );
        self.sorted_light = Vec3::NAN;
        self.masks.clear();
        self.masks.resize(self.casters.len(), 0);
        anvil_platform::debug!(
            "shadow statics rebuilt: ",
            self.rows,
            " rows, ",
            self.casters.len(),
            " casters, ",
            self.cells.len(),
            " cells"
        );
    }

    /// Unions the scene-bounds boxes in the view frustum into `bounds`.
    fn extend_bounds(
        &self,
        frustum: &anvil_scene::primitives::Frustum,
        bounds: &mut Option<(Vec3, Vec3)>,
    ) {
        let inside = |lo: Vec3, hi: Vec3| {
            frustum.intersects_obb(&Aabb::from_min_max(lo, hi), &Affine3A::IDENTITY, true, true)
        };
        for cell in &self.cells {
            if cell.bounds.0 == cell.bounds.1 {
                continue;
            }
            let (lo, hi) = (cell.bound_lo, cell.bound_hi);
            match frustum.classify_obb(
                &Aabb::from_min_max(lo, hi),
                &Affine3A::IDENTITY,
                CONTAINED_MARGIN,
                true,
                true,
            ) {
                ObbClass::Outside => continue,
                // A cell well inside the frustum passes every member: their union is the cell's bound.
                ObbClass::Contained => {
                    extend_bounds(bounds, lo, hi);
                    continue;
                }
                ObbClass::Straddling => {}
            }
            for &(lo, hi) in &self.boxes[cell.bounds.0 as usize..cell.bounds.1 as usize] {
                if inside(lo, hi) {
                    extend_bounds(bounds, lo, hi);
                }
            }
        }
    }

    /// This frame's map mask per caster: a cell the maps cannot reach skips its members; the others take
    /// [`box_mask`] as the dynamic casters.
    fn update_masks(&mut self, pool: &TaskPool, sun: Option<&SunCull<'_>>, points: &[CastPoint]) {
        let every = sun.map_or(0, |s| s.valid) | (((1u32 << points.len()) - 1) << CASCADES);
        self.cell_masks.clear();
        self.cell_masks.extend(self.cells.iter().map(|cell| {
            if cell.loose {
                return every;
            }
            if cell.sun_lo.x > cell.sun_hi.x {
                return 0;
            }
            let center = (cell.sun_lo + cell.sun_hi) * 0.5;
            // The union rebuilt from centre ± half may round inside the members: grow it by the rounding.
            let half = (cell.sun_hi - cell.sun_lo) * 0.5;
            let half = half + (center.abs() + half) * (4.0 * f32::EPSILON);
            let mut mask = 0;
            if let Some(sun) = sun {
                for (c, frustum) in sun.frusta.iter().enumerate() {
                    if sun.valid & (1 << c) == 0 {
                        continue;
                    }
                    mask |= match frustum {
                        None => (1 | (1 << SURE_SHIFT)) << c,
                        Some(f) if f.contains(center, half) => (1 | (1 << SURE_SHIFT)) << c,
                        Some(f) => u32::from(!f.rejects(center, half)) << c,
                    };
                }
            }
            if mask != 0 && sun.is_some_and(|s| s.outside_volume(center, half)) {
                mask = 0;
            }
            for (i, p) in points.iter().enumerate() {
                let nearest = p.pos.clamp(cell.point_lo, cell.point_hi);
                if cell.point_lo.y < p.pos.y && nearest.distance_squared(p.pos) <= p.range * p.range
                {
                    mask |= 1 << (CASCADES + i);
                }
            }
            mask
        }));
        // The members of the cells a map reaches, gathered first: they cluster in the cell-sorted list, and the pool
        // splits what it is given evenly.
        self.live.clear();
        for (cell, &mask) in self.cells.iter().zip(&self.cell_masks) {
            if mask != 0 {
                self.live
                    .extend((cell.casters.0..cell.casters.1).map(|i| (i, mask)));
            }
        }
        let cull = &self.cull;
        pool.par_chunks_mut(&mut self.live, MIN_MEMBERS_PER_TASK, |_, part| {
            for (i, mask) in part {
                let b = &cull[*i as usize];
                let sure = (*mask >> SURE_SHIFT) & SUN_MASK;
                *mask &= box_mask(b.center, b.sun_half, b.half, sun, sure, points);
            }
        });
        self.masks.fill(0);
        for &(i, mask) in &self.live {
            self.masks[i as usize] = mask;
        }
    }

    /// Re-sorts the draws once the sun turned (or after a rebuild): opaque first, nearest the sun first, then by
    /// pipeline, material and mesh, the order [`ShadowCaster::prepare`] merges the frame's draws in.
    fn sort_for(&mut self, light: Vec3) {
        if light.dot(self.sorted_light) >= RESORT_COS {
            return;
        }
        self.sorted_light = light;
        let cull = &self.cull;
        for item in &mut self.items {
            item.order = sun_order(cull[item.caster as usize].center, light);
        }
        self.items
            .unstable_sort_by_key(|d| (d.shape.cuts(), d.order, d.shape.0, d.material, d.mesh));
    }
}

/// One visible layer-0 row with a loaded material: its world box for the scene bounds (finite ones only) and its
/// caster, if it casts. The mesh's local box comes from the entity's Aabb or the mesh's ([`MeshAabbs`]).
fn scan_row(
    e: Entity,
    mesh: AssetId<Mesh>,
    gt: &GlobalTransform,
    material_id: AssetId<GdMaterial>,
    material: &GdMaterial,
    aabb: Option<&Aabb>,
    parent: Option<&ChildOf>,
    skinned: bool,
    no_cast: bool,
    mesh_bounds: &MeshAabbs,
) -> (Option<(Vec3, Vec3)>, Option<Caster>) {
    // The local box: the entity's Aabb (the skinned parts' conservative bound) or the mesh's own (static scenery
    // meshes carry no Aabb without computed bounds).
    let local = aabb
        .copied()
        .or_else(|| mesh_bounds.get(mesh))
        .map(|a| (Vec3::from(a.center), Vec3::from(a.half_extents)));
    let local = local.filter(|(c, h)| c.is_finite() && h.is_finite() && h.min_element() >= 0.0);
    let (c, h) = local
        .map(|(c, h)| world_box(c, h, gt))
        .unwrap_or((Vec3::NAN, Vec3::NAN));
    let world = (c.is_finite() && h.is_finite()).then(|| (c - h, c + h));
    if no_cast
        || material.params.flags.x != KIND_LIT
        || !material.states.depth_write
        || material.states.outline
    {
        return (world, None);
    }
    let affine = gt.affine();
    let wind = material.params.wind.y != 0.0;
    // Wind moves vertices beyond the mesh bounds (the visible draws' 1 m growth).
    let h = if wind { h + Vec3::ONE } else { h };
    // Static bounds need transform-error padding; skins use palette-derived bounds later.
    let sun_half = if skinned {
        Vec3::NAN
    } else {
        local.map_or(Vec3::NAN, |(local_c, local_h)| {
            let extent = local_c.abs() + local_h;
            let magnitude = Vec3::from(affine.translation.abs())
                + Vec3::from(affine.matrix3.x_axis.abs()) * extent.x
                + Vec3::from(affine.matrix3.y_axis.abs()) * extent.y
                + Vec3::from(affine.matrix3.z_axis.abs()) * extent.z;
            h + (magnitude + h + Vec3::ONE) * (32.0 * f32::EPSILON)
        })
    };
    let caster = Caster {
        entity: e,
        mesh,
        material: material_id,
        world_from_local: affine,
        palette: None,
        actor: parent.map_or(e, ChildOf::parent),
        map_mask: 0,
        center: c,
        half: h,
        sun_half,
        skinned,
        cull: material.states.cull,
        alpha_test: material.states.alpha_test,
        dissolve: material.params.flags.y & FLAG_DISSOLVE != 0,
        wind,
    };
    (world, Some(caster))
}

impl CastScene<'_> {
    fn palette(&self, c: &Caster) -> Option<&[Bone]> {
        palette_slice(self.main, &self.own, c.palette)
    }
}

fn palette_slice<'p>(
    main: &'p [SkinPose<'_>],
    own: &'p [Option<Palette<'_>>],
    palette: Option<PaletteRef>,
) -> Option<&'p [Bone]> {
    match palette? {
        PaletteRef::Main(i) => Some(&*main[i].matrices),
        PaletteRef::Own(i) => own[i].as_deref(),
    }
}

fn main_skin<'f>(frame: &'f SkinFrame<'_>, entity: Entity) -> Option<&'f SkinDraw> {
    let i = frame
        .draws
        .search_by_key(&entity.to_bits(), |d| d.entity.to_bits())
        .ok()?;
    frame.draws.get(i)
}

/// A skinned caster and its row's skin, until its maps are known.
struct SkinCaster {
    caster: Caster,
    /// The row's skin: a row of `collect`'s `meshes`, dereferenced only within the `collect` that scanned it.
    skin: *const SkinnedMesh,
}

// SAFETY: `skin` is a shared reference's pointer, only read.
unsafe impl Send for SkinCaster {}
// SAFETY: as above.
unsafe impl Sync for SkinCaster {}

#[derive(Default)]
pub struct CastScratch {
    /// Per mesh, kept across frames: its skin bounds (`None`: the mesh cannot bound a skin). An entry is made only
    /// for a loaded mesh and dropped on any event of its mesh, so an entry's mesh is loaded.
    skin_boxes: AssetTable<Mesh, Option<SkinBounds>>,
    /// The frame's caster boxes as (model root's `Entity::to_bits`, lo, hi), sorted by root so each root is one run.
    actors: Vec<(u64, Vec3, Vec3)>,
    /// `actors`' sort scratch.
    actors_scratch: Vec<(u64, Vec3, Vec3)>,
    /// Per model root, (centre, half) of its casters' boxes, then the static roots'.
    actor_list: Vec<(Vec3, Vec3)>,
    areas: Vec<(i64, usize)>,
    ids: Vec<(Vec3, f32)>,
    casters: usize,
    groups: SkinGroups,
    /// The frame's skinned casters, until their maps are known.
    skinned: Vec<SkinCaster>,
    /// The sun fit's buffers.
    sun: SunScratch,
    /// [`CastScene`]'s lists, lent per frame and returned by [`Self::recycle`]: empty between frames.
    scene_casters: Vec<Caster>,
    scene_points: Vec<CastPoint>,
    scene_own: Vec<Option<Palette<'static>>>,
    /// The per-thread scan buffers, drained and reused every frame.
    scans: anvil_platform::sync::PerThread<Scan>,
}

impl CastScratch {
    /// Take back the frame's [`CastScene`] lists, emptied, keeping their capacity.
    pub fn recycle(&mut self, scene: CastScene<'_>) {
        let CastScene {
            mut casters,
            mut points,
            own,
            ..
        } = scene;
        casters.clear();
        points.clear();
        self.scene_casters = casters;
        self.scene_points = points;
        self.scene_own = relifetime(own);
    }
}

/// An emptied palette list's allocation, for another borrow's lifetime.
fn relifetime<'b>(mut v: Vec<Option<Palette<'_>>>) -> Vec<Option<Palette<'b>>> {
    v.clear();
    let mut v = core::mem::ManuallyDrop::new(v);
    // SAFETY: the vector is empty and the two element types differ only by lifetime (same layout), so the
    // allocation is reused with no element reinterpreted.
    unsafe { Vec::from_raw_parts(v.as_mut_ptr().cast(), 0, v.capacity()) }
}

fn world_box(c: Vec3, h: Vec3, gt: &GlobalTransform) -> (Vec3, Vec3) {
    let m = gt.affine();
    let cw = m.transform_point3(c);
    let hw =
        m.matrix3.x_axis.abs() * h.x + m.matrix3.y_axis.abs() * h.y + m.matrix3.z_axis.abs() * h.z;
    (cw, Vec3::from(hw))
}

struct SunFrustum {
    planes: [[f64; 4]; 6],
    abs: [[f64; 4]; 6],
    error: [f64; 4],
}

impl SunFrustum {
    fn new(clip: Mat4) -> Option<Self> {
        let cols = clip.to_cols_array_2d();
        if !cols.iter().flatten().all(|v| v.is_finite()) {
            return None;
        }
        let row = |r: usize| cols.map(|col| f64::from(col[r]));
        let (x, y, z, w) = (row(0), row(1), row(2), row(3));
        let add =
            |a: [f64; 4], b: [f64; 4], sign: f64| core::array::from_fn(|i| a[i] + sign * b[i]);
        let planes = [
            add(w, x, 1.0),
            add(w, x, -1.0),
            add(w, y, 1.0),
            add(w, y, -1.0),
            z,
            add(w, z, -1.0),
        ];
        Some(Self {
            abs: planes.map(|p| p.map(f64::abs)),
            planes,
            // Cover rounding in the shader's world-to-clip multiply and plane comparison,
            // including cancellation between the clip coordinates.
            error: core::array::from_fn(|i| {
                (x[i].abs() + y[i].abs() + z[i].abs() + w[i].abs()) * f64::from(f32::EPSILON) * 64.0
            }),
        })
    }

    /// The box lies strictly inside every plane: no box inside it is [`Self::rejects`]ed.
    fn contains(&self, center: Vec3, half: Vec3) -> bool {
        if !center.is_finite() || !half.is_finite() || half.min_element() < 0.0 {
            return false;
        }
        let c = [
            f64::from(center.x),
            f64::from(center.y),
            f64::from(center.z),
            1.0,
        ];
        let h = [f64::from(half.x), f64::from(half.y), f64::from(half.z), 0.0];
        self.planes
            .iter()
            .zip(&self.abs)
            .all(|(p, a)| (0..4).map(|i| p[i] * c[i] - a[i] * h[i]).sum::<f64>() > 0.0)
    }

    fn rejects(&self, center: Vec3, half: Vec3) -> bool {
        if !center.is_finite() || !half.is_finite() || half.min_element() < 0.0 {
            return false;
        }
        let c = [
            f64::from(center.x),
            f64::from(center.y),
            f64::from(center.z),
            1.0,
        ];
        let h = [f64::from(half.x), f64::from(half.y), f64::from(half.z), 0.0];
        let max_of =
            |p: &[f64; 4], a: &[f64; 4]| -> f64 { (0..4).map(|i| p[i] * c[i] + a[i] * h[i]).sum() };
        // Rejected only below −error < 0: a box on the inside of every plane stays.
        if !self
            .planes
            .iter()
            .zip(&self.abs)
            .any(|(p, a)| max_of(p, a) < 0.0)
        {
            return false;
        }
        let magnitude: f64 = (0..4).map(|i| self.error[i] * (c[i].abs() + h[i])).sum();
        // A shader multiply that can overflow is not safely classifiable. The absolute
        // floor also covers subnormal intermediate values on GPUs that flush them to zero.
        if magnitude > f64::from(f32::MAX) * f64::from(f32::EPSILON) {
            return false;
        }
        let error = magnitude + f64::from(f32::MIN_POSITIVE) * 64.0;
        self.planes
            .iter()
            .zip(&self.abs)
            .any(|(p, a)| max_of(p, a) < -error)
    }
}

/// How far (m) outside the sun's caster volume a caster is still drawn: the receivers' taps reach ±0.75 texel beside
/// the body, and the body's far end is a few frames old.
const VOLUME_MARGIN: f32 = 0.5;

/// The sun's culling frusta: per cascade with a map, its clip volume (`None`: unusable matrix, every box reaches it).
struct SunCull<'a> {
    /// Bit c: cascade c has a map.
    valid: u32,
    frusta: [Option<SunFrustum>; CASCADES],
    /// The planes of the receiver body's extrusion toward the sun (`SunScratch::volume`); empty: no test.
    volume: &'a [crate::render::shadow::Plane],
}

impl<'a> SunCull<'a> {
    fn new(sun: &SunMap, volume: &'a [crate::render::shadow::Plane]) -> Self {
        Self {
            valid: sun.valid,
            frusta: core::array::from_fn(|c| {
                (sun.valid & (1 << c) != 0)
                    .then(|| SunFrustum::new(sun.clip[c]))
                    .flatten()
            }),
            volume,
        }
    }

    /// The box lies outside the sun's caster volume by more than [`VOLUME_MARGIN`]: it shadows nothing visible.
    #[inline]
    fn outside_volume(&self, center: Vec3, half: Vec3) -> bool {
        self.volume
            .iter()
            .any(|p| p.n.dot(center) + p.d + p.n.abs().dot(half) < -VOLUME_MARGIN * p.n.length())
    }
}

/// The maps a caster box reaches: the cascades in `sure` (known to reach it) and those of `sun` whose volume does
/// not reject the box (bit c), then point map i (bit [`CASCADES`] + i). A non-finite box reaches every map.
#[inline]
fn box_mask(
    center: Vec3,
    sun_half: Vec3,
    point_half: Vec3,
    sun: Option<&SunCull<'_>>,
    sure: u32,
    points: &[CastPoint],
) -> u32 {
    let mut mask = 0;
    if let Some(sun) = sun {
        for (c, frustum) in sun.frusta.iter().enumerate() {
            if sun.valid & (1 << c) != 0
                && (sure & (1 << c) != 0
                    || frustum
                        .as_ref()
                        .is_none_or(|f| !f.rejects(center, sun_half)))
            {
                mask |= 1 << c;
            }
        }
        // Inside the map's clip volume but beside the receiver body's extrusion: only the sun bits are set here.
        if mask != 0 && sun.outside_volume(center, sun_half) {
            mask = 0;
        }
    }
    let valid = center.is_finite() && point_half.is_finite() && point_half.min_element() >= 0.0;
    for (i, p) in points.iter().enumerate() {
        let outside = valid && {
            let nearest = p.pos.clamp(center - point_half, center + point_half);
            center.y - point_half.y >= p.pos.y
                || nearest.distance_squared(p.pos) > p.range * p.range
        };
        if !outside {
            mask |= 1 << (CASCADES + i);
        }
    }
    mask
}

fn hidden(vis: Option<&Visibility>, ivis: Option<&InheritedVisibility>) -> bool {
    matches!(vis, Some(Visibility::Hidden)) || ivis.is_some_and(|v| !v.get())
}

const MIN_CASTERS_PER_TASK: usize = 256;
/// The fewest static members of live cells one task tests.
const MIN_MEMBERS_PER_TASK: usize = 64;
/// The fewest skinned casters one task bounds: [`SkinBounds::world`](super::skin_bounds::SkinBounds::world) walks
/// every joint of the part.
const MIN_SKINS_PER_TASK: usize = 16;
/// How far (m) beyond its model box (the box the main view culls the model by) a skinned caster is still taken to
/// reach: a pose leaving that box by more would already drop out of the main view at the screen's edge.
const SKIN_REACH: f32 = 4.0;

struct Scan {
    statics: Vec<Caster>,
    /// The skinned casters; their palettes are resolved once the scan is done.
    skinned: Vec<SkinCaster>,
    bounds: Option<(Vec3, Vec3)>,
}

impl Scan {
    fn with_capacity(statics: usize) -> Self {
        Self {
            statics: Vec::with_capacity(statics),
            skinned: Vec::new(),
            bounds: None,
        }
    }
}

fn extend_bounds(bounds: &mut Option<(Vec3, Vec3)>, lo: Vec3, hi: Vec3) {
    *bounds = Some(match *bounds {
        Some((a, b)) => (a.min(lo), b.max(hi)),
        None => (lo, hi),
    });
}

/// The camera frustum corners at the shadow cut (near −0.001, far −`far`) in the order
/// bottom-right, top-right, top-left, bottom-left, near then far; world space.
fn frustum_corners(world_from_view: Mat4, fov: f32, aspect: f32, far: f32) -> [Vec3; 8] {
    let t = (fov * 0.5).tan();
    let a = 0.001 * t;
    let b = far * t;
    [
        Vec3::new(a * aspect, -a, -0.001),
        Vec3::new(a * aspect, a, -0.001),
        Vec3::new(-a * aspect, a, -0.001),
        Vec3::new(-a * aspect, -a, -0.001),
        Vec3::new(b * aspect, -b, -far),
        Vec3::new(b * aspect, b, -far),
        Vec3::new(-b * aspect, b, -far),
        Vec3::new(-b * aspect, -b, -far),
    ]
    .map(|c| world_from_view.transform_point3(c))
}

/// Collect the frame's shadow scene from the main world (`Last`, after `PostUpdate`): casters + scene bounds, the
/// sun's LiSPSM matrix and the point maps' assignment. `env` is the env buffer's vec4 rows.
pub fn collect<'a>(
    meshes: &Query<CastRow, DynamicRows>,
    static_rows: &Query<CastRow, StaticRows>,
    statics: &'a mut StaticCasters,
    blocks: &Query<(
        &GlobalTransform,
        &SceneBlocks,
        Option<&Visibility>,
        Option<&InheritedVisibility>,
    )>,
    lights: &Query<(
        &GlobalTransform,
        &PointLight,
        &ShadowPriority,
        Option<&RenderLayers>,
    )>,
    skeletons: &'a super::palette::Skeletons,
    bindposes: &Assets<SkinnedMeshInverseBindposes>,
    mesh_assets: &Assets<Mesh>,
    mesh_bounds: &MeshAabbs,
    mesh_events: &[AssetEvent<Mesh>],
    material_assets: &Assets<GdMaterial>,
    options: Option<&gd_game_core::options::GameOptions>,
    settings: Option<&SunShadowSettings>,
    view: &GfxView,
    env: &[[f32; 4]],
    main_skins: &'a SkinFrame<'a>,
    scratch: &mut CastScratch,
    receiver_far: Option<f32>,
) -> CastScene<'a> {
    let s = settings.copied().unwrap_or_default();
    let (point_size, point_full, point_half) = pools(s.quality);
    let mut out = CastScene {
        sun_size: map_size(s.quality),
        point_size,
        point_full,
        point_half,
        sun: None,
        casters: core::mem::take(&mut scratch.scene_casters),
        points: core::mem::take(&mut scratch.scene_points),
        main: &main_skins.palettes,
        own: relifetime(core::mem::take(&mut scratch.scene_own)),
        statics: None,
        light: env
            .first()
            .map_or(Vec3::NEG_Y, |e| -Vec3::new(e[0], e[1], e[2]))
            .normalize_or(Vec3::NEG_Y),
    };
    for event in mesh_events {
        scratch.skin_boxes.remove(event.id());
    }
    if !s.enabled {
        return out;
    }
    scratch.groups.clear();
    let frustum = super::world::view_frustum(&view.uniform);
    let wfv = view.uniform.world_from_view;
    let eye = wfv.w_axis.truncate();
    let forward = -wfv.z_axis.truncate();
    let main_layer = RenderLayers::layer(0);
    // The scene bounds: the terrain / water blocks in the view frustum plus every visible
    // layer-0 mesh's box (`GraphicsScene::CalculateSceneBounds`).
    let mut bounds: Option<(Vec3, Vec3)> = None;
    for (gt, sb, vis, ivis) in blocks.iter() {
        if hidden(vis, ivis) {
            continue;
        }
        let affine = gt.affine();
        // One test settles a mesh wholly outside or well inside the frustum (empty: its union is inverted).
        let class = if sb.blocks.is_empty() {
            ObbClass::Outside
        } else {
            frustum.classify_obb(
                &Aabb::from_min_max(sb.union.0, sb.union.1),
                &affine,
                CONTAINED_MARGIN,
                true,
                true,
            )
        };
        if class == ObbClass::Outside {
            continue;
        }
        for (lo, hi) in &sb.blocks {
            let b = Aabb::from_min_max(*lo, *hi);
            if class == ObbClass::Contained || frustum.intersects_obb(&b, &affine, true, true) {
                let (c, h) = world_box((*lo + *hi) * 0.5, (*hi - *lo) * 0.5, gt);
                if c.is_finite() && h.is_finite() {
                    extend_bounds(&mut bounds, c - h, c + h);
                }
            }
        }
    }
    let pool = ComputeTaskPool::get_or_init(TaskPool::default);
    let threads = pool.thread_num().max(1);
    let hint = scratch.casters / threads + 1;
    let scans = &scratch.scans;
    meshes.par_iter().for_each(
        |(e, m, gt, mat, aabb, parent, layers, vis, ivis, skin, no_cast)| {
            if hidden(vis, ivis) || !layers.is_none_or(|l| l.intersects(&main_layer)) {
                return;
            }
            let Some(material) = material_assets.get(mat.0.id()) else {
                return;
            };
            scans.scope_or(
                || Scan::with_capacity(hint),
                |scan| {
                    let (world, caster) = scan_row(
                        e,
                        m.0.id(),
                        gt,
                        mat.0.id(),
                        material,
                        aabb,
                        parent,
                        skin.is_some(),
                        no_cast,
                        mesh_bounds,
                    );
                    if let Some((lo, hi)) = world {
                        let held = scan.bounds.is_some_and(|(b_lo, b_hi)| {
                            lo.cmpge(b_lo).all() && hi.cmple(b_hi).all()
                        });
                        if !held
                            && frustum.intersects_obb(
                                &Aabb::from_min_max(lo, hi),
                                &Affine3A::IDENTITY,
                                true,
                                true,
                            )
                        {
                            extend_bounds(&mut scan.bounds, lo, hi);
                        }
                    }
                    match (caster, skin) {
                        (None, _) => {}
                        (Some(c), None) => scan.statics.push(c),
                        (Some(caster), Some(skin)) => {
                            scan.skinned.push(SkinCaster { caster, skin });
                        }
                    }
                },
            );
        },
    );
    scratch.skinned.clear();
    let (mut rigid, mut skins) = (0, 0);
    for scan in scratch.scans.iter_mut() {
        rigid += scan.statics.len();
        skins += scan.skinned.len();
    }
    out.casters.reserve(rigid + skins);
    scratch.skinned.reserve(skins);
    scratch.casters = rigid + skins;
    for scan in scratch.scans.iter_mut() {
        out.casters.append(&mut scan.statics);
        scratch.skinned.append(&mut scan.skinned);
        if let Some((lo, hi)) = scan.bounds.take() {
            extend_bounds(&mut bounds, lo, hi);
        }
    }
    if statics.dirty {
        statics.rebuild(static_rows, material_assets, mesh_bounds);
    }
    statics.extend_bounds(&frustum, &mut bounds);
    // The sun's LiSPSM map over the receiver body (the camera frustum cut at the farthest visible opaque pixel, at
    // 80 m below ultra).
    if env.first().is_some_and(|e| e[3] > 0.5) {
        let proj = world_projection();
        let aspect = view.viewport_size.x / view.viewport_size.y.max(1.0);
        let far = if s.quality < 4 {
            MAX_SHADOW_DISTANCE.min(proj.far)
        } else {
            proj.far
        };
        // The farthest visible opaque pixel bounds the body (`receiver_depth`); none = the plain cut.
        let far = receiver_far.map_or(far, |r| r.clamp(proj.near + 1.0, far));
        let corners = frustum_corners(wfv, proj.fov, aspect, far);
        let sun_dir = Vec3::new(env[0][0], env[0][1], env[0][2]);
        // The model roots' boxes, for the sun-side cap: the finite caster boxes sorted by root, one union per run.
        scratch.actors.clear();
        scratch.actors.extend(
            out.casters
                .iter()
                .chain(scratch.skinned.iter().map(|s| &s.caster))
                .filter(|c| c.center.is_finite() && c.half.is_finite())
                .map(|c| (c.actor.to_bits(), c.center - c.half, c.center + c.half)),
        );
        // u64 entity bits, high bytes mostly shared; hundreds of casters a frame.
        scratch
            .actors
            .radix_sort_by_key(&mut scratch.actors_scratch, |a| a.0);
        scratch.actor_list.clear();
        for run in scratch.actors.chunk_by(|a, b| a.0 == b.0) {
            let (_, mut lo, mut hi) = run[0];
            for &(_, a, b) in &run[1..] {
                lo = lo.min(a);
                hi = hi.max(b);
            }
            scratch.actor_list.push(((lo + hi) * 0.5, (hi - lo) * 0.5));
        }
        scratch.actor_list.extend_from_slice(&statics.actors);
        let shadow_scene = ShadowScene {
            eye,
            view: forward,
            light: -sun_dir,
            frustum: corners,
            scene: bounds,
            casters: &scratch.actor_list,
            limit_casters: s.quality < 4,
        };
        let texel = 0.5 * SHADOW_SOFTNESS / out.sun_size as f32;
        #[cfg(not(feature = "shadow-csm"))]
        if let Some(m) = build_directional(&shadow_scene, &mut scratch.sun) {
            out.sun = Some(SunMap {
                clip: [to_shadow_clip(m)],
                valid: 1,
                texel,
            });
        }
        // `shadow-csm`: the cascades split the depth from the nearest visible depth (the scene box's nearest corner)
        // to the cut; each is the body's slice between its two depths.
        #[cfg(feature = "shadow-csm")]
        {
            const CUT_NEAR: f32 = 0.001;
            let nearest = bounds.map_or(proj.near, |(lo, hi)| {
                forward.dot((lo + hi) * 0.5 - eye) - forward.abs().dot((hi - lo) * 0.5)
            });
            let near = nearest.max(proj.near).min((far * 0.5).max(proj.near));
            let ends = cascade_ends(near, far);
            let mut clip = [Mat4::ZERO; CASCADES];
            let mut valid = 0;
            let mut from = CUT_NEAR;
            for (c, &end) in ends.iter().enumerate() {
                let slice = ShadowScene {
                    frustum: slice_corners(&corners, CUT_NEAR, far, from, end),
                    ..shadow_scene
                };
                if let Some(m) = build_cascade(&slice, &mut scratch.sun, out.sun_size) {
                    clip[c] = to_shadow_clip(m);
                    valid |= 1 << c;
                }
                from = end;
            }
            if valid != 0 {
                let v = view.uniform.view_from_world;
                let mut splits = [f32::INFINITY; 4];
                splits[..CASCADES - 1].copy_from_slice(&ends[..CASCADES - 1]);
                out.sun = Some(SunMap {
                    clip,
                    valid,
                    texel,
                    depth_row: Vec4::new(-v.x_axis.z, -v.y_axis.z, -v.z_axis.z, -v.w_axis.z),
                    splits: Vec4::from_array(splits),
                });
            }
        }
    }
    // The point lights' map assignment (`render::point_shadow::assign`):
    // the flagged in-view lights by scissor area, the quality's full then half pools.
    if lights_cast(options) {
        let (w, h) = (view.viewport_size.x, view.viewport_size.y);
        let vfw = view.uniform.view_from_world;
        let fov = world_projection().fov;
        scratch.areas.clear();
        scratch.ids.clear();
        for (gt, l, p, layers) in lights.iter() {
            if !layers.is_none_or(|l| l.intersects(&main_layer)) {
                continue;
            }
            let pos = gt.translation();
            let k = if l.range > 0.0 {
                l.intensity / (40_000.0 * l.range)
            } else {
                0.0
            };
            let c = l.color.to_linear();
            if !priority_casts(p.0, s.quality)
                || l.range <= 0.0
                || c.red.max(c.green).max(c.blue) * k <= 0.03
                || !in_view(&frustum, pos, l.range)
            {
                continue;
            }
            let v = vfw.transform_point3(pos);
            let a = scissor_area(Vec3::new(v.x, v.y, -v.z), l.range + 1.0, fov, w, h);
            scratch.areas.push((a as i64, scratch.ids.len()));
            scratch.ids.push((pos, l.range));
        }
        for (k, width) in assign(&mut scratch.areas, s.quality) {
            let (pos, range) = scratch.ids[k];
            out.points.push(CastPoint {
                pos,
                width,
                range: range.min(POINT_REACH),
            });
        }
    }
    if out.sun.is_none() && out.points.is_empty() {
        out.casters.clear();
        return out;
    }
    // Only prepare buffers and bindings for casters used by at least one map.
    // `shadow-csm`: each cascade has a volume of its own; the clip volumes alone cull.
    #[cfg(not(feature = "shadow-csm"))]
    let volume = scratch.sun.volume();
    #[cfg(feature = "shadow-csm")]
    let volume = &[];
    let sun_cull = out.sun.as_ref().map(|s| SunCull::new(s, volume));
    let sun = sun_cull.as_ref();
    let points = &out.points;
    pool.par_chunks_mut(&mut out.casters, MIN_CASTERS_PER_TASK, |_, part| {
        for c in part {
            c.map_mask = box_mask(c.center, c.sun_half, c.half, sun, 0, points);
        }
    });
    out.casters.retain(|c| c.map_mask != 0);
    // A skinned caster's own box takes its palette. Most skeletons are nowhere near a map: the model box grown by
    // `SKIN_REACH` settles those first, and only the rest resolve a palette.
    pool.par_chunks_mut(&mut scratch.skinned, MIN_CASTERS_PER_TASK, |_, part| {
        for s in part {
            let c = &mut s.caster;
            let half = c.half + Vec3::splat(SKIN_REACH);
            c.map_mask = box_mask(c.center, half, half, sun, 0, points);
        }
    });
    scratch.skinned.retain(|s| s.caster.map_mask != 0);
    // A visible main-view skin already has the identical world-space palette; the other skeletons get one
    // palette each. A mesh's skin bounds are built the first time a caster of it gets here.
    for s in &mut scratch.skinned {
        let c = &mut s.caster;
        c.palette = Some(match main_skin(main_skins, c.entity) {
            Some(d) => PaletteRef::Main(d.palette),
            // SAFETY: `s.skin` is a row of `meshes`, scanned by this `collect`.
            None => PaletteRef::Own(scratch.groups.group(unsafe { &*s.skin })),
        });
        if scratch.skin_boxes.get(c.mesh).is_none()
            && let Some(asset) = mesh_assets.get(c.mesh)
        {
            scratch
                .skin_boxes
                .insert(c.mesh, SkinBounds::from_mesh(asset));
        }
    }
    // SAFETY: the skins grouped above are rows of `meshes`.
    unsafe { scratch.groups.palettes(skeletons, bindposes, &mut out.own) };
    let skin_boxes = &scratch.skin_boxes;
    let (main, own) = (out.main, &out.own);
    pool.par_chunks_mut(&mut scratch.skinned, MIN_SKINS_PER_TASK, |_, part| {
        for s in part {
            let c = &mut s.caster;
            // A skeleton without a complete palette casts nothing.
            let Some(palette) = palette_slice(main, own, c.palette) else {
                c.map_mask = 0;
                continue;
            };
            let bounds = skin_boxes.get(c.mesh);
            debug_assert!(bounds.is_none() || mesh_assets.contains(c.mesh));
            let (center, half) = bounds
                .and_then(|bounds| bounds.as_ref())
                .and_then(|bounds| bounds.world(palette))
                .map(|(center, half)| (center, if c.wind { half + Vec3::ONE } else { half }))
                .unwrap_or((Vec3::NAN, Vec3::NAN));
            c.map_mask = box_mask(center, half, half, sun, 0, points);
        }
    });
    out.casters.extend(
        scratch
            .skinned
            .drain(..)
            .filter(|s| s.caster.map_mask != 0)
            .map(|s| s.caster),
    );
    statics.update_masks(pool, sun, points);
    statics.sort_for(out.light);
    let statics: &'a StaticCasters = statics;
    out.statics = Some(statics);
    out
}

/// The pipeline variant, as bits: the dissolve cut, the alpha test, the cull mode (2 bits), skinned,
/// point paraboloid, wind. The numeric order is the draw order's: wind, skinned, cull, alpha test, dissolve cut.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CastVariant(u8);

impl CastVariant {
    const DISSOLVE: u8 = 1;
    const ALPHA_TEST: u8 = 2;
    const SKINNED: u8 = 16;
    const POINT: u8 = 32;
    const WIND: u8 = 64;
    const COUNT: usize = 128;

    fn of(c: &Caster) -> Self {
        let cull = if c.cull > 2 { 0 } else { c.cull };
        let mut bits = cull << 2;
        if c.dissolve {
            bits |= Self::DISSOLVE;
        }
        if c.alpha_test {
            bits |= Self::ALPHA_TEST;
        }
        if c.skinned {
            bits |= Self::SKINNED;
        }
        if c.wind {
            bits |= Self::WIND;
        }
        Self(bits)
    }

    /// The variant a map draws: the dissolve cut applies to the point maps only.
    fn for_map(self, point: bool) -> Self {
        if point {
            Self(self.0 | Self::POINT)
        } else {
            Self(self.0 & !Self::DISSOLVE)
        }
    }

    fn skinned(self) -> bool {
        self.0 & Self::SKINNED != 0
    }

    fn point(self) -> bool {
        self.0 & Self::POINT != 0
    }

    fn alpha_test(self) -> bool {
        self.0 & Self::ALPHA_TEST != 0
    }

    fn dissolve(self) -> bool {
        self.0 & Self::DISSOLVE != 0
    }

    fn wind(self) -> bool {
        self.0 & Self::WIND != 0
    }

    /// Does the variant cut fragments (the alpha test / dissolve)?
    fn cuts(self) -> bool {
        self.0 & (Self::ALPHA_TEST | Self::DISSOLVE) != 0
    }

    /// Does the variant read the full vertex (skinning, the wind's vertex colour)?
    fn full_vertex(self) -> bool {
        self.0 & (Self::SKINNED | Self::WIND) != 0
    }

    fn cull(self) -> u8 {
        (self.0 >> 2) & 3
    }

    /// Does the variant read the material (the alpha-test / dissolve cuts, the wind)?
    fn reads_material(self) -> bool {
        self.0 & (Self::ALPHA_TEST | Self::DISSOLVE | Self::WIND) != 0
    }

    /// Does the variant have a fragment stage (the cuts, and the point maps' horizon test)?
    fn has_fragment(self) -> bool {
        self.point() || self.cuts()
    }
}

/// The sun texture and the point array: the receiver views + per-map attachment views.
struct ShadowTargets {
    sun_size: u32,
    point_size: u32,
    point_full: usize,
    point_half: usize,
    views: ShadowViews,
    /// One single-layer view per cascade.
    sun_targets: [gpu::TextureView; CASCADES],
    /// One single-mip, single-layer view per point map, in pool order (full maps, then half).
    point_targets: Vec<gpu::TextureView>,
    /// `shadow-point-cache`: the static layers, a texture shaped as the point array, and their per-slot views.
    #[cfg(feature = "shadow-point-cache")]
    cache_texture: gpu::Texture,
    #[cfg(feature = "shadow-point-cache")]
    cache_targets: Vec<gpu::TextureView>,
}

impl ShadowTargets {
    fn destroy(&self, gfx: &gpu::Device) {
        gfx.destroy_texture(self.views.sun_texture);
        gfx.destroy_texture(self.views.points_texture);
        #[cfg(feature = "shadow-point-cache")]
        gfx.destroy_texture(self.cache_texture);
    }
}

#[cfg(not(feature = "shadow-d32"))]
const SUN_FORMAT: gpu::TextureFormat = gpu::TextureFormat::Depth16Unorm;
#[cfg(not(feature = "shadow-d32"))]
const POINT_FORMAT: gpu::TextureFormat = gpu::TextureFormat::Depth16Unorm;
#[cfg(feature = "shadow-d32")]
const SUN_FORMAT: gpu::TextureFormat = gpu::TextureFormat::Depth32Float;
#[cfg(feature = "shadow-d32")]
const POINT_FORMAT: gpu::TextureFormat = gpu::TextureFormat::Depth32Float;

/// The casters' rasteriser depth bias. Reverse Z: a positive bias moves toward the sun, so `shadow-slope-bias` pushes
/// the stored depth away from it by 2 steps and 2.5 × the triangle's depth slope.
#[cfg(not(feature = "shadow-slope-bias"))]
const CASTER_BIAS: gpu::DepthBiasState = gpu::DepthBiasState {
    constant: 0,
    slope_scale: 0.0,
};
#[cfg(feature = "shadow-slope-bias")]
const CASTER_BIAS: gpu::DepthBiasState = gpu::DepthBiasState {
    constant: -2,
    slope_scale: -2.5,
};

/// The (array layer, mip level) of point map `i` in a pool of `full` full-size maps.
fn point_slot(i: usize, full: usize) -> (u32, u32) {
    if i < full {
        (i as u32, 0)
    } else {
        ((i - full) as u32, 1)
    }
}

fn create_targets(
    gfx: &gpu::Device,
    sun_size: u32,
    point_size: u32,
    point_full: usize,
    point_half: usize,
) -> ShadowTargets {
    let texture = |label, size, layers, mips, format, usage| {
        gfx.create_texture(&gpu::TextureDescriptor {
            label: Some(label),
            size: gpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
            mip_level_count: mips,
            format,
            usage,
        })
    };
    let sampled = gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING;
    // The point array receives the static layers' copy.
    #[cfg(feature = "shadow-point-cache")]
    let points_usage = sampled | gpu::TextureUsages::COPY_DST;
    #[cfg(not(feature = "shadow-point-cache"))]
    let points_usage = sampled;
    let array_view = |t: gpu::Texture| {
        gfx.create_view(
            t,
            &gpu::TextureViewDescriptor {
                dimension: Some(gpu::TextureViewDimension::D2Array),
                ..Default::default()
            },
        )
    };
    let sun = texture(
        "anvil_gfx_shadow_sun",
        sun_size,
        CASCADES as u32,
        1,
        SUN_FORMAT,
        sampled,
    );
    let layers = point_full.max(point_half) as u32;
    let points = texture(
        "anvil_gfx_shadow_points",
        point_size,
        layers,
        2,
        POINT_FORMAT,
        points_usage,
    );
    let slot_views = |t: gpu::Texture| {
        (0..point_full + point_half)
            .map(|i| {
                let (layer, level) = point_slot(i, point_full);
                gfx.create_view(
                    t,
                    &gpu::TextureViewDescriptor {
                        dimension: Some(gpu::TextureViewDimension::D2),
                        base_mip_level: level,
                        mip_level_count: Some(1),
                        base_array_layer: layer,
                        array_layer_count: Some(1),
                        ..Default::default()
                    },
                )
            })
            .collect::<Vec<_>>()
    };
    let point_targets = slot_views(points);
    #[cfg(feature = "shadow-point-cache")]
    let cache_texture = texture(
        "anvil_gfx_shadow_point_cache",
        point_size,
        layers,
        2,
        POINT_FORMAT,
        gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::COPY_SRC,
    );
    ShadowTargets {
        sun_size,
        point_size,
        point_full,
        point_half,
        views: ShadowViews {
            sun: array_view(sun),
            points: array_view(points),
            sun_texture: sun,
            points_texture: points,
        },
        sun_targets: core::array::from_fn(|c| {
            gfx.create_view(
                sun,
                &gpu::TextureViewDescriptor {
                    dimension: Some(gpu::TextureViewDimension::D2),
                    base_array_layer: c as u32,
                    array_layer_count: Some(1),
                    ..Default::default()
                },
            )
        }),
        #[cfg(feature = "shadow-point-cache")]
        cache_targets: slot_views(cache_texture),
        #[cfg(feature = "shadow-point-cache")]
        cache_texture,
        point_targets,
    }
}

/// The push constants of `gd_shadow_cast.slang`: the map's view, the frame's caster records, the current
/// material record (re-pushed when the material changes) and the frame globals (the wind's time).
#[repr(C)]
#[derive(Copy, Clone)]
pub(super) struct CastPush {
    pub(super) view: u64,
    pub(super) draws: u64,
    pub(super) material: u64,
    pub(super) globals: u64,
    /// The static casters' persistent records (a caster index with [`STATIC_BIT`]).
    pub(super) statics: u64,
    /// The frame's caster index list: instance i of a batch draws caster `indices[i]`.
    pub(super) indices: u64,
}

anvil_platform::unsafe_pod!(CastPush);

/// One caster's record (in the frame arena, or the static casters' persistent buffer), read by the vertex shader
/// through the frame's caster index list. `bones` is the palette's address (unused by an unskinned caster).
#[repr(C)]
#[derive(Copy, Clone)]
pub(super) struct CastDraw {
    pub(super) world_from_local: Mat4,
    pub(super) bones: u64,
    pub(super) bone_count: u32,
    pub(super) _pad: u32,
}

anvil_platform::unsafe_pod!(CastDraw);

/// A material's persistent record: its params, the base texture (alpha test) and the detail texture (dissolve cut),
/// each with its bindless texture and sampler index.
#[repr(C)]
#[derive(Copy, Clone)]
pub(super) struct CastMaterial {
    pub(super) params: GdParams,
    pub(super) base: u32,
    pub(super) detail: u32,
    pub(super) base_smp: u32,
    pub(super) detail_smp: u32,
}

anvil_platform::unsafe_pod!(CastMaterial);

#[derive(Clone, Copy)]
struct CastItem {
    shape: CastVariant,
    /// Distance rank to the sun (nearest first), for the sun map's early-Z.
    order: u32,
    material: Option<AssetId<GdMaterial>>,
    material_addr: u64,
    mesh: AssetId<Mesh>,
    /// The maps it reaches ([`Caster::map_mask`]).
    mask: u32,
    /// The caster's entry in the frame's index list: its index in the scene (its [`CastDraw`] in the frame's
    /// records) or, with [`STATIC_BIT`], in [`StaticCasters`] (its record in the persistent buffer).
    caster: u32,
    /// `shadow-point-cache`: a static caster whose depth never changes between rebuilds of the cache (no wind, no
    /// dissolve cut), so a point map's cached layer holds it.
    #[cfg(feature = "shadow-point-cache")]
    stable: bool,
}

impl CastItem {
    /// The draw order: opaque first, nearest the sun first by slab, then by pipeline, material and mesh (a slab's
    /// instanced runs).
    #[inline]
    fn key(&self) -> (bool, u32, u8, Option<AssetId<GdMaterial>>, AssetId<Mesh>) {
        (
            self.shape.cuts(),
            self.order,
            self.shape.0,
            self.material,
            self.mesh,
        )
    }
}

/// A static material slot's address this frame, not yet resolved.
const SLOT_UNRESOLVED: u64 = u64::MAX;
/// A static material slot whose material or base texture is not loaded: its draws wait.
const SLOT_MISSING: u64 = u64::MAX - 1;

#[derive(Clone, Copy)]
struct MapPass {
    target: MapTarget,
    /// The casters' map bit ([`Caster::map_mask`]).
    bit: u32,
    view: u64,
    /// The map's range in [`ShadowCaster::batches`].
    batches: (u32, u32),
    #[cfg(feature = "shadow-point-cache")]
    kind: PassKind,
}

/// `shadow-point-cache`: which draws a pass takes.
#[cfg(feature = "shadow-point-cache")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum PassKind {
    /// Every draw reaching the map, into a cleared target.
    All,
    /// The stable static draws, into a cleared cache layer.
    Static,
    /// The other draws, over the copy of the cache layer (loaded, not cleared).
    Dynamic,
}

/// A map's depth pass: clears its own target to 0 (far); with `shadow-point-cache` a `PassKind::Dynamic` pass
/// keeps the copied static layer.
fn map_rendering(targets: &ShadowTargets, map: &MapPass) -> gpu::Rendering<'static> {
    let view = match map.target {
        MapTarget::Sun(c) => targets.sun_targets[c],
        MapTarget::Point(i) => targets.point_targets[i],
        #[cfg(feature = "shadow-point-cache")]
        MapTarget::PointCache(i) => targets.cache_targets[i],
    };
    #[cfg(feature = "shadow-point-cache")]
    let load = if map.kind == PassKind::Dynamic {
        gpu::Load::Load
    } else {
        gpu::Load::Clear(0.0)
    };
    #[cfg(not(feature = "shadow-point-cache"))]
    let load = gpu::Load::Clear(0.0);
    gpu::Rendering {
        reads: &[],
        colors: &[],
        depth: Some(gpu::DepthAttachment {
            view,
            load,
            store: true,
            read_only: false,
        }),
    }
}

/// `shadow-point-cache`: what a point slot's cache layer holds. A slot's key is the light and the static casters
/// its layer was (or will be) built for.
#[cfg(feature = "shadow-point-cache")]
#[derive(Clone, Copy, Default)]
struct CacheSlot {
    pos: Vec3,
    range: f32,
    width: u32,
    /// The [`StaticCasters::generation`] of the casters.
    generation: u64,
    /// The layer holds the key's stable static casters' depth.
    built: bool,
}

#[cfg(feature = "shadow-point-cache")]
impl CacheSlot {
    fn new(p: &CastPoint, generation: u64) -> Self {
        Self {
            pos: p.pos,
            range: p.range,
            width: p.width,
            generation,
            built: false,
        }
    }

    #[allow(clippy::float_cmp)] // the key is the light's exact position and range
    fn holds(&self, p: &CastPoint, generation: u64) -> bool {
        self.pos == p.pos
            && self.range == p.range
            && self.width == p.width
            && self.generation == generation
    }
}

/// `shadow-point-cache`: how a reached point map is drawn this frame.
#[cfg(feature = "shadow-point-cache")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum CacheMode {
    /// Its slot's key is new (or was just taken): every draw goes straight into the map, as without the cache.
    Direct,
    /// The key held last frame too: the cache layer is built now, then the map takes the copy and the rest.
    Build,
    /// The cache layer holds the key's static casters: the map takes the copy and the rest.
    Cached,
}

/// `shadow-point-cache`: a point (by scene index) and the slot it is drawn in.
#[cfg(feature = "shadow-point-cache")]
#[derive(Clone, Copy)]
struct CachePlan {
    slot: u32,
    mode: CacheMode,
}

/// The fewest batches one secondary command buffer records: below it, a map's recording stays on one thread.
const MIN_BATCHES_PER_SECONDARY: u32 = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MapTarget {
    /// Sun cascade c.
    Sun(usize),
    /// Point map i (pool order).
    Point(usize),
    /// `shadow-point-cache`: the cache layer of point slot i.
    #[cfg(feature = "shadow-point-cache")]
    PointCache(usize),
}

/// One instanced draw: `count` instances of `mesh` whose caster indices start at `first` in the frame's index list.
#[derive(Clone, Copy)]
struct Batch {
    variant: CastVariant,
    material: u64,
    mesh: AssetId<Mesh>,
    first: u32,
    count: u32,
    /// The nearest instance's distance rank to the sun.
    order: u32,
    /// The map's pipeline and material runs, counted in walk order.
    run: u32,
}

/// The caster pass: the pipelines, the shadow targets, the material records and the frame's draws.
/// [`Self::prepare`] builds the frame's [`ShadowInputs`]; [`Self::draw`] records the depth passes into the
/// frame encoder before any receiver pass.
#[derive(Default)]
pub struct ShadowCaster {
    pipelines: Vec<Option<gpu::RenderPipeline>>,
    /// The variants whose pipeline failed to build this frame (one bit each).
    failed: u128,
    targets: Option<ShadowTargets>,
    materials: super::state::MaterialTable<GdMaterial, CastMaterial>,
    /// Per-frame palettes this module laid out, by `SkinFrame::palettes` / `CastScene::own`: (address, bone count),
    /// count 0 = not laid out yet.
    main_palettes: Vec<(u64, u32)>,
    own_palettes: Vec<(u64, u32)>,
    records: Vec<CastDraw>,
    /// [`Self::upload_statics`]' staging records, reused.
    static_staging: Vec<CastDraw>,
    records_addr: u64,
    /// The static casters' records ([`StaticCasters::generation`] they were built for) and address.
    static_records: Option<(gpu::Buffer, u64)>,
    static_addr: u64,
    /// The static material slots' addresses this frame.
    slot_addrs: Vec<u64>,
    /// The frame's dynamic draws before the merge with the static ones.
    dynamic: Vec<CastItem>,
    /// The frame's batches (each map's range in [`MapPass::batches`]), their caster index list and its address.
    batches: Vec<Batch>,
    indices: Vec<u32>,
    indices_addr: u64,
    /// Per map: its batches (`first` local to its list) and indices, built in parallel.
    map_batches: Vec<(Vec<Batch>, Vec<u32>)>,
    /// The frame's [`anvil_gfx::view::Globals`] address.
    globals: u64,
    draws: Vec<CastItem>,
    maps: Vec<MapPass>,
    /// `shadow-point-cache`: per point slot, the key its cache layer holds ([`Self::plan_cache`]).
    #[cfg(feature = "shadow-point-cache")]
    cache: Vec<CacheSlot>,
    /// Per scene point, its slot and how it is drawn this frame.
    #[cfg(feature = "shadow-point-cache")]
    plan: Vec<CachePlan>,
    /// The leading [`PassKind::Static`] passes of [`Self::maps`].
    #[cfg(feature = "shadow-point-cache")]
    cache_passes: usize,
    /// The layers of the point array's two mips that take the copy of the cache layers, from layer 0.
    #[cfg(feature = "shadow-point-cache")]
    copy_layers: [u32; 2],
    /// The frame's secondary command buffers and their (map, batch range), maps in order; reused.
    secondaries: Vec<gpu::Secondary>,
    secondary_jobs: Vec<(u32, u32, u32)>,
}

impl ShadowCaster {
    /// The shadow maps; meaningful when [`ShadowInputs::maps`] was set by the last [`Self::prepare`].
    pub fn views(&self) -> Option<&ShadowViews> {
        self.targets.as_ref().map(|t| &t.views)
    }

    /// Put the maps' views, the casters' records and the palettes the world did not upload (`palettes` is its
    /// upload per [`SkinFrame`] palette) in the frame arena, update the material records, build the pipelines, and return the
    /// receiver inputs. `globals` is the frame's globals address (the wind's time).
    pub fn prepare(
        &mut self,
        gfx: &gpu::Device,
        arena: &mut gpu::FrameArena,
        globals: u64,
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<GdMaterial>,
        stamps: &super::state::Stamps<GdMaterial>,
        scene: &CastScene<'_>,
        palettes: &[Option<(u64, u32)>],
    ) -> ShadowInputs {
        self.draws.clear();
        self.dynamic.clear();
        self.maps.clear();
        self.failed = 0;
        self.globals = globals;
        let mut inputs = ShadowInputs::default();
        if scene.sun.is_none() && scene.points.is_empty() {
            self.materials.clear(gfx);
            return inputs;
        }
        self.materials
            .prune_removed(gfx, stamps, |id| materials.get(id).is_some());
        if self.pipelines.is_empty() {
            self.pipelines.resize_with(CastVariant::COUNT, || None);
        }
        if self.targets.as_ref().is_none_or(|t| {
            (t.sun_size, t.point_size, t.point_full, t.point_half)
                != (
                    scene.sun_size,
                    scene.point_size,
                    scene.point_full,
                    scene.point_half,
                )
        }) {
            if let Some(old) = self.targets.take() {
                old.destroy(gfx);
            }
            self.targets = Some(create_targets(
                gfx,
                scene.sun_size,
                scene.point_size,
                scene.point_full,
                scene.point_half,
            ));
            #[cfg(feature = "shadow-point-cache")]
            {
                self.cache.clear();
                self.cache
                    .resize(scene.point_full + scene.point_half, CacheSlot::default());
            }
        }
        inputs.maps = true;
        self.main_palettes.clear();
        self.main_palettes.resize(scene.main.len(), (0, 0));
        self.own_palettes.clear();
        self.own_palettes.resize(scene.own.len(), (0, 0));
        self.records.clear();
        self.records
            .resize(scene.casters.len(), anvil_platform::pod::zeroed());
        let mut last_material: Option<(AssetId<GdMaterial>, Option<u64>)> = None;
        for (index, c) in scene.casters.iter().enumerate() {
            if meshes.get(c.mesh).is_none() {
                continue;
            }
            let reads = c.alpha_test || c.dissolve || c.wind;
            let material_addr = if reads {
                match last_material {
                    Some((id, addr)) if id == c.material => addr,
                    _ => {
                        let addr = self.bind_material(gfx, textures, materials, stamps, c.material);
                        last_material = Some((c.material, addr));
                        addr
                    }
                }
            } else {
                Some(0)
            };
            let Some(material_addr) = material_addr else {
                continue;
            };
            let (bones, bone_count) = match c.palette {
                None => (0, 1),
                Some(palette_ref) => {
                    let shared = match palette_ref {
                        PaletteRef::Main(i) => palettes[i],
                        PaletteRef::Own(_) => None,
                    };
                    if let Some(shared) = shared {
                        shared
                    } else {
                        let (table, i) = match palette_ref {
                            PaletteRef::Main(i) => (&mut self.main_palettes, i),
                            PaletteRef::Own(i) => (&mut self.own_palettes, i),
                        };
                        if table[i].1 == 0 {
                            let Some(palette) = scene.palette(c).filter(|p| !p.is_empty()) else {
                                continue;
                            };
                            table[i] = (arena.push_slice(palette).address, palette.len() as u32);
                        }
                        table[i]
                    }
                }
            };
            if bone_count == 0 {
                continue;
            }
            let shape = CastVariant::of(c);
            if c.map_mask & SUN_MASK != 0 {
                self.ensure_pipeline(gfx, shape.for_map(false));
            }
            if c.map_mask & !SUN_MASK != 0 {
                self.ensure_pipeline(gfx, shape.for_map(true));
            }
            self.records[index] = CastDraw {
                world_from_local: Mat4::from(c.world_from_local),
                bones,
                bone_count,
                _pad: 0,
            };
            self.dynamic.push(CastItem {
                shape,
                order: sun_order(c.center, scene.light),
                material: reads.then_some(c.material),
                material_addr,
                mesh: c.mesh,
                mask: c.map_mask,
                caster: index as u32,
                #[cfg(feature = "shadow-point-cache")]
                stable: false,
            });
        }
        self.dynamic.unstable_sort_by_key(CastItem::key);
        // The static layers can be cached only when every static draw of the frame is complete.
        #[cfg(feature = "shadow-point-cache")]
        let mut complete = true;
        // The static draws, pre-sorted by the same key, merged with the dynamic ones.
        self.static_addr = 0;
        if let Some(st) = scene.statics {
            if self
                .static_records
                .is_none_or(|(_, generation)| generation != st.generation)
            {
                self.upload_statics(gfx, st);
            }
            self.static_addr = self
                .static_records
                .map_or(0, |(buffer, _)| gfx.buffer_address(buffer));
            let mut variants = st.variants;
            while variants != 0 {
                let shape = CastVariant(variants.trailing_zeros() as u8);
                variants &= variants - 1;
                if scene.sun.is_some() {
                    self.ensure_pipeline(gfx, shape.for_map(false));
                }
                if !scene.points.is_empty() {
                    self.ensure_pipeline(gfx, shape.for_map(true));
                }
            }
            self.slot_addrs.clear();
            self.slot_addrs.resize(st.materials.len(), SLOT_UNRESOLVED);
            let dynamic = core::mem::take(&mut self.dynamic);
            let mut next = 0;
            self.draws.reserve(dynamic.len() + st.items.len() / 2);
            for it in &st.items {
                let mask = st.masks[it.caster as usize];
                if mask == 0 {
                    continue;
                }
                let material_addr = if it.slot == u32::MAX {
                    0
                } else {
                    let slot = it.slot as usize;
                    if self.slot_addrs[slot] == SLOT_UNRESOLVED {
                        let id = st.materials[slot];
                        let addr = self.bind_material(gfx, textures, materials, stamps, id);
                        self.slot_addrs[slot] = addr.unwrap_or(SLOT_MISSING);
                    }
                    match self.slot_addrs[slot] {
                        SLOT_MISSING => {
                            #[cfg(feature = "shadow-point-cache")]
                            {
                                complete = false;
                            }
                            continue;
                        }
                        addr => addr,
                    }
                };
                #[cfg(feature = "shadow-point-cache")]
                if meshes.get(it.mesh).is_none() {
                    complete = false;
                }
                let item = CastItem {
                    shape: it.shape,
                    order: it.order,
                    material: it.material,
                    material_addr,
                    mesh: it.mesh,
                    mask,
                    caster: it.caster | STATIC_BIT,
                    #[cfg(feature = "shadow-point-cache")]
                    stable: !(it.shape.wind() || it.shape.dissolve()),
                };
                let key = item.key();
                while let Some(d) = dynamic.get(next)
                    && d.key() <= key
                {
                    self.draws.push(*d);
                    next += 1;
                }
                self.draws.push(item);
            }
            self.draws.extend_from_slice(&dynamic[next..]);
            self.dynamic = dynamic;
        } else {
            core::mem::swap(&mut self.draws, &mut self.dynamic);
        }
        self.records_addr = if self.records.is_empty() {
            0
        } else {
            arena.push_slice(&self.records).address
        };
        // The maps some draw reaches. A map nothing reaches stays all far (every receiver reads it lit), so it is
        // neither drawn nor bound: the receiver sees no sun map, or the light's layer −1.
        let reach = self.draws.iter().fold(0u32, |all, d| all | d.mask);
        // At most 31 point maps (the mask's bits).
        let mut views = [0u64; 32];
        for (i, p) in scene.points.iter().enumerate() {
            if reach & (1 << (CASCADES + i)) == 0 {
                continue;
            }
            let width = p.width as f32;
            let v = GfxView::new(
                Mat4::from_translation(p.pos),
                Mat4::IDENTITY,
                Vec4::new(width, width, width, width),
                0.0,
                DollRig::default(),
            );
            views[i] = arena.push(&v.uniform);
        }
        #[cfg(feature = "shadow-point-cache")]
        self.plan_cache(scene, reach, complete && self.failed == 0, &views);
        if let Some(sun) = &scene.sun
            && reach & SUN_MASK != 0
        {
            // A cascade no caster reaches gets no pass; its clip is zeroed, which the receiver reads as lit.
            let mut record = *sun;
            for c in 0..CASCADES {
                if reach & (1 << c) == 0 {
                    record.clip[c] = Mat4::ZERO;
                    continue;
                }
                let v = GfxView::new(
                    Mat4::IDENTITY,
                    sun.clip[c],
                    Vec4::new(0.0, 0.0, scene.sun_size as f32, scene.sun_size as f32),
                    0.0,
                    DollRig::default(),
                );
                let view = arena.push(&v.uniform);
                self.maps.push(MapPass {
                    target: MapTarget::Sun(c),
                    bit: 1 << c,
                    view,
                    batches: (0, 0),
                    #[cfg(feature = "shadow-point-cache")]
                    kind: PassKind::All,
                });
            }
            inputs.sun = Some(record);
        }
        for (i, p) in scene.points.iter().enumerate() {
            if reach & (1 << (CASCADES + i)) == 0 {
                continue;
            }
            #[cfg(not(feature = "shadow-point-cache"))]
            let slot = i;
            #[cfg(feature = "shadow-point-cache")]
            let slot = self.plan[i].slot as usize;
            let (layer, level) = point_slot(slot, scene.point_full);
            inputs.points[inputs.point_count] = ShadowPoint {
                pos: p.pos,
                layer,
                level,
                width: p.width,
            };
            inputs.point_count += 1;
            self.maps.push(MapPass {
                target: MapTarget::Point(slot),
                bit: 1 << (CASCADES + i),
                view: views[i],
                batches: (0, 0),
                #[cfg(feature = "shadow-point-cache")]
                kind: if self.plan[i].mode == CacheMode::Direct {
                    PassKind::All
                } else {
                    PassKind::Dynamic
                },
            });
        }
        self.build_batches(arena);
        inputs
    }

    /// `shadow-point-cache`: gives every reached point map (scene index i) a slot of its size class (the first
    /// `point_full` maps are full size) and decides how it is drawn. A slot whose key (light position, cull range,
    /// map width, [`StaticCasters::generation`]) is the map's keeps its layer however the lights' order changes. A map
    /// whose key is new is drawn straight into the map for a frame ([`CacheMode::Direct`]: a moving light never pays
    /// the cache); the next frame with the same key builds the cache layer ([`CacheMode::Build`]), and from then on
    /// the map copies it ([`CacheMode::Cached`]). `complete`: every static draw of the frame is in the lists (no
    /// material or mesh still loading), else a layer built now would miss casters and stays unbuilt.
    /// Fills [`Self::plan`], leads [`Self::maps`] with the [`PassKind::Static`] passes and sets
    /// [`Self::copy_layers`].
    #[cfg(feature = "shadow-point-cache")]
    fn plan_cache(&mut self, scene: &CastScene<'_>, reach: u32, complete: bool, views: &[u64; 32]) {
        let generation = scene.statics.map_or(0, |s| s.generation);
        let full = scene.point_full;
        let class = |i: usize| {
            if i < full {
                0..full
            } else {
                full..full + scene.point_half
            }
        };
        self.plan.clear();
        self.plan.resize(
            scene.points.len(),
            CachePlan {
                slot: u32::MAX,
                mode: CacheMode::Direct,
            },
        );
        let mut taken = 0u32;
        for (i, p) in scene.points.iter().enumerate() {
            if reach & (1 << (CASCADES + i)) == 0 {
                continue;
            }
            if let Some(s) =
                class(i).find(|&s| taken & (1 << s) == 0 && self.cache[s].holds(p, generation))
            {
                taken |= 1 << s;
                self.plan[i] = CachePlan {
                    slot: s as u32,
                    mode: if self.cache[s].built {
                        CacheMode::Cached
                    } else {
                        CacheMode::Build
                    },
                };
            }
        }
        for (i, p) in scene.points.iter().enumerate() {
            if reach & (1 << (CASCADES + i)) == 0 || self.plan[i].slot != u32::MAX {
                continue;
            }
            // Take a free slot of the class: one without a built layer first (the pools hold at least as many
            // slots as the class has maps).
            let free = |s: &usize| taken & (1 << *s) == 0;
            let s = class(i)
                .filter(free)
                .find(|&s| !self.cache[s].built)
                .or_else(|| class(i).find(free))
                .unwrap();
            taken |= 1 << s;
            self.cache[s] = CacheSlot::new(p, generation);
            self.plan[i].slot = s as u32;
        }
        self.cache_passes = 0;
        self.copy_layers = [0; 2];
        for i in 0..scene.points.len() {
            if reach & (1 << (CASCADES + i)) == 0 {
                continue;
            }
            let CachePlan { slot, mode } = self.plan[i];
            if mode == CacheMode::Direct {
                continue;
            }
            let (layer, level) = point_slot(slot as usize, full);
            let copied = &mut self.copy_layers[level as usize];
            *copied = (*copied).max(layer + 1);
            if mode == CacheMode::Build {
                self.cache[slot as usize].built = complete;
                self.maps.push(MapPass {
                    target: MapTarget::PointCache(slot as usize),
                    bit: 1 << (CASCADES + i),
                    view: views[i],
                    batches: (0, 0),
                    kind: PassKind::Static,
                });
                self.cache_passes += 1;
            }
        }
    }

    /// The maps' instanced batches: the draws reaching a map, consecutive ones of one variant, material and mesh
    /// joined into one call whose instances read their caster through the frame's index list. The maps build in
    /// parallel; every other map walks the draws backwards, so a pass starts on the pipeline, material and mesh the
    /// previous one ended on (the command buffer's bind de-duplication drops them).
    fn build_batches(&mut self, arena: &mut gpu::FrameArena) {
        let (maps, draws) = (&self.maps, &self.draws);
        if self.map_batches.len() < maps.len() {
            self.map_batches.resize_with(maps.len(), Default::default);
        }
        let pool = ComputeTaskPool::get_or_init(TaskPool::default);
        pool.par_chunks_mut(&mut self.map_batches[..maps.len()], 1, |start, part| {
            for (k, (batches, indices)) in part.iter_mut().enumerate() {
                let index = start + k;
                let map = maps[index];
                let (point, bit) = (!matches!(map.target, MapTarget::Sun(_)), map.bit);
                batches.clear();
                indices.clear();
                let mut add = |d: &CastItem| {
                    if d.mask & bit == 0 {
                        return;
                    }
                    // The cache layer takes the stable static draws, the map over its copy the rest.
                    #[cfg(feature = "shadow-point-cache")]
                    if (map.kind == PassKind::Static && !d.stable)
                        || (map.kind == PassKind::Dynamic && d.stable)
                    {
                        return;
                    }
                    let variant = d.shape.for_map(point);
                    let material = if variant.reads_material() {
                        d.material_addr
                    } else {
                        0
                    };
                    let run = match batches.last_mut() {
                        Some(b) if b.variant == variant && b.material == material => {
                            if b.mesh == d.mesh {
                                b.count += 1;
                                b.order = b.order.min(d.order);
                                indices.push(d.caster);
                                return;
                            }
                            b.run
                        }
                        Some(b) => b.run + 1,
                        None => 0,
                    };
                    batches.push(Batch {
                        variant,
                        material,
                        mesh: d.mesh,
                        first: indices.len() as u32,
                        count: 1,
                        order: d.order,
                        run,
                    });
                    indices.push(d.caster);
                };
                if index % 2 == 0 {
                    draws.iter().for_each(&mut add);
                } else {
                    draws.iter().rev().for_each(&mut add);
                }
                // Within a pipeline and material run, the batches nearest the sun first: the early depth test
                // rejects the ones behind. The run leads the key, so the runs stay where they are.
                batches.unstable_sort_by_key(|b| (b.run, b.order));
            }
        });
        self.batches.clear();
        self.indices.clear();
        for (map, (batches, indices)) in self.maps.iter_mut().zip(&self.map_batches) {
            let offset = self.indices.len() as u32;
            let first = self.batches.len() as u32;
            self.batches.extend(batches.iter().map(|b| Batch {
                first: b.first + offset,
                ..*b
            }));
            self.indices.extend_from_slice(indices);
            map.batches = (first, self.batches.len() as u32);
        }
        self.indices_addr = if self.indices.is_empty() {
            0
        } else {
            arena.push_slice(&self.indices).address
        };
    }

    /// The static casters' records in a persistent buffer, rebuilt with the cache.
    #[cold]
    fn upload_statics(&mut self, gfx: &gpu::Device, st: &StaticCasters) {
        if let Some((buffer, _)) = self.static_records.take() {
            gfx.destroy_buffer(buffer);
        }
        if st.casters.is_empty() {
            return;
        }
        self.static_staging.clear();
        self.static_staging
            .extend(st.casters.iter().map(|c| CastDraw {
                world_from_local: Mat4::from(c.world_from_local),
                bones: 0,
                bone_count: 1,
                _pad: 0,
            }));
        let buffer = gfx.create_buffer_init(&gpu::BufferInitDescriptor {
            label: Some("anvil_gfx_shadow_statics"),
            contents: anvil_platform::pod::cast_slice(&self.static_staging),
            usage: gpu::BufferUsages::COPY_DST,
        });
        self.static_records = Some((buffer, st.generation));
    }

    fn ensure_pipeline(&mut self, gfx: &gpu::Device, v: CastVariant) {
        let i = usize::from(v.0);
        if self.pipelines[i].is_some() || self.failed & (1 << i) != 0 {
            return;
        }
        match build_pipeline(gfx, v) {
            Ok(pipeline) => self.pipelines[i] = Some(pipeline),
            Err(_) => self.failed |= 1 << i,
        }
    }

    /// Make `id`'s material record current (created on first use, rewritten when its params, texture views or
    /// samplers changed) and return its address; `None` when the material or its base texture is not loaded.
    fn bind_material(
        &mut self,
        gfx: &gpu::Device,
        textures: &GpuTextures,
        materials: &Assets<GdMaterial>,
        stamps: &super::state::Stamps<GdMaterial>,
        id: AssetId<GdMaterial>,
    ) -> Option<u64> {
        if let Some(address) = self.materials.fresh(stamps, id) {
            return Some(address);
        }
        let mat = materials.get(id)?;
        let base = textures.get(mat.base.id())?;
        let detail = textures.get(mat.detail.id()).unwrap_or(base);
        let record = CastMaterial {
            params: mat.params,
            base: base.view_index,
            detail: detail.view_index,
            base_smp: base.sampler_index,
            detail_smp: detail.sampler_index,
        };
        Some(
            self.materials
                .upload(gfx, "anvil_gfx_shadow_material", id, record, stamps.frame()),
        )
    }

    /// Record the frame's depth passes (one per map, each clearing exactly its own target to
    /// 0 = far). Call before any pass that samples the shadow textures.
    ///
    /// The maps' batches are recorded across the task pool: each map in runs of at least
    /// [`MIN_BATCHES_PER_SECONDARY`], one secondary command buffer each (`gpu::Secondary`), executed in order inside
    /// the map's pass.
    pub fn draw(&mut self, encoder: &mut gpu::CommandEncoder, meshes: &GpuMeshes) {
        let Some(targets) = &self.targets else {
            return;
        };
        let pool = ComputeTaskPool::get_or_init(TaskPool::default);
        let total = self
            .maps
            .iter()
            .map(|m| m.batches.1 - m.batches.0)
            .sum::<u32>();
        let per = (total / pool.thread_num().max(1) as u32).max(MIN_BATCHES_PER_SECONDARY);
        let mut secondaries = core::mem::take(&mut self.secondaries);
        secondaries.clear();
        self.secondary_jobs.clear();
        for (index, map) in self.maps.iter().enumerate() {
            let rendering = map_rendering(targets, map);
            let (mut start, end) = map.batches;
            while start < end {
                let stop = (start + per).min(end);
                secondaries.push(encoder.secondary(&rendering));
                self.secondary_jobs.push((index as u32, start, stop));
                start = stop;
            }
        }
        let this = &*self;
        pool.par_chunks_mut(&mut secondaries, 1, |start, part| {
            for (k, secondary) in part.iter_mut().enumerate() {
                let (index, lo, hi) = this.secondary_jobs[start + k];
                let mut pass = secondary.pass();
                this.record_map(&mut pass, meshes, this.maps[index as usize].view, lo..hi);
            }
        });
        let mut next = 0;
        // The cache layers are drawn first; the point array takes their copy before the maps that draw over it.
        #[cfg(feature = "shadow-point-cache")]
        let mut copies = self.copy_layers;
        for (index, map) in self.maps.iter().enumerate() {
            #[cfg(feature = "shadow-point-cache")]
            if index == self.cache_passes {
                copy_statics(encoder, targets, core::mem::take(&mut copies));
            }
            let first = next;
            while next < self.secondary_jobs.len() && self.secondary_jobs[next].0 == index as u32 {
                next += 1;
            }
            // Nothing to add over the copy.
            #[cfg(feature = "shadow-point-cache")]
            if map.kind == PassKind::Dynamic && first == next {
                continue;
            }
            let rendering = map_rendering(targets, map);
            encoder
                .begin_rendering_secondaries(&rendering)
                .execute(&secondaries[first..next]);
        }
        #[cfg(feature = "shadow-point-cache")]
        copy_statics(encoder, targets, copies);
        self.secondaries = secondaries;
    }

    /// The batches `range` of a map (`view`), one instanced draw each; the state changes are the runs.
    fn record_map(
        &self,
        pass: &mut gpu::RenderPass<'_>,
        meshes: &GpuMeshes,
        view: u64,
        range: core::ops::Range<u32>,
    ) {
        let mut variant: Option<CastVariant> = None;
        let mut pipelined = false;
        let mut pushed = false;
        let mut material = 0u64;
        let mut gpu: Option<(AssetId<Mesh>, &GpuMesh)> = None;
        for b in &self.batches[range.start as usize..range.end as usize] {
            let v = b.variant;
            if variant != Some(v) {
                variant = Some(v);
                pipelined = match self.pipelines[usize::from(v.0)] {
                    Some(pipeline) => {
                        pass.set_pipeline(pipeline);
                        if !pushed {
                            pass.push(
                                0,
                                &CastPush {
                                    view,
                                    draws: self.records_addr,
                                    material: 0,
                                    globals: self.globals,
                                    statics: self.static_addr,
                                    indices: self.indices_addr,
                                },
                            );
                            pushed = true;
                            material = 0;
                        }
                        true
                    }
                    None => false,
                };
                gpu = None;
            }
            if !pipelined {
                continue;
            }
            if v.reads_material() && material != b.material {
                pass.push(
                    core::mem::offset_of!(CastPush, material) as u32,
                    &b.material,
                );
                material = b.material;
            }
            let mesh = match gpu {
                Some((id, mesh)) if id == b.mesh => mesh,
                _ => {
                    let Some(mesh) = meshes.get(b.mesh) else {
                        continue;
                    };
                    // The unskinned windless variants read the compact stream: the mesh's welded shadow geometry
                    // (`anvil_scene::mesh::ShadowGeometry`) when it has one.
                    if v.full_vertex() {
                        pass.set_vertex_buffer(0, mesh.vertex_buffer.range(0));
                        pass.set_index_buffer(mesh.index_buffer.range(0), mesh.index_format);
                    } else {
                        pass.set_vertex_buffer(0, mesh.shadow_buffer.range(0));
                        pass.set_index_buffer(
                            mesh.shadow_index_buffer.range(0),
                            mesh.shadow_index_format,
                        );
                    }
                    gpu = Some((b.mesh, mesh));
                    mesh
                }
            };
            // The cuts read uv0: their list keeps the uv seams; the rest weld by position alone.
            let (start, end) = if v.full_vertex() {
                (0, mesh.index_count)
            } else if v.cuts() {
                (0, mesh.shadow_cut_end)
            } else {
                mesh.shadow_solid
            };
            pass.draw_indexed(start..end, 0, b.first..b.first + b.count);
        }
    }
}

/// `shadow-point-cache`: copies the first `layers[level]` layers of each mip of the cache texture into the point
/// array (nothing for 0).
#[cfg(feature = "shadow-point-cache")]
fn copy_statics(encoder: &mut gpu::CommandEncoder, targets: &ShadowTargets, layers: [u32; 2]) {
    for (level, &n) in layers.iter().enumerate() {
        if n != 0 {
            let size = (targets.point_size >> level).max(1);
            encoder.copy_texture(
                targets.cache_texture,
                targets.views.points_texture,
                level as u32,
                gpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: n,
                },
            );
        }
    }
}

fn build_pipeline(
    gfx: &gpu::Device,
    v: CastVariant,
) -> Result<gpu::RenderPipeline, anvil_platform::string::String> {
    let defs = [
        ("SKINNED", v.skinned()),
        ("POINT", v.point()),
        ("ALPHA_TEST", v.alpha_test()),
        ("DISSOLVE", v.dissolve()),
        ("WIND", v.wind()),
    ];
    let shader = super::shader::get("gd_shadow_cast", &defs)?;
    let depth = gpu::DepthStencilState {
        format: if v.point() { POINT_FORMAT } else { SUN_FORMAT },
        depth_write_enabled: true,
        // Reverse Z: the sun's squeezed matrix and the paraboloid both hold 1 − engine depth.
        depth_compare: gpu::vk::CompareOp::GREATER_OR_EQUAL,
        bias: CASTER_BIAS,
    };
    let cull_mode = super::state::cull(v.cull());
    let vertex_buffers = [if v.full_vertex() {
        vertex_layout()
    } else {
        shadow_vertex_layout()
    }];
    Ok(pipeline::create(
        gfx,
        "anvil_gfx_shadow_cast",
        shader,
        "vertex",
        v.has_fragment().then_some("fragment"),
        &vertex_buffers,
        &[],
        Some(depth),
        gpu::PrimitiveState {
            topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
            cull_mode,
            // Indices are reversed on load (model.rs), so game front faces are CCW here.
            front_face: gpu::vk::FrontFace::COUNTER_CLOCKWISE,
        },
    ))
}
