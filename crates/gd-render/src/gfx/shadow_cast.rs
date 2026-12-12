//! The gfx layer's own shadow caster pass: renders the sun's LiSPSM map and the point lights'
//! down-hemisphere paraboloids into the two depth textures the receivers (`gd_shadow.slang`,
//! reached through the bindless indices of [`ShadowViews`]) sample.
//!
//! Layout (every pass clears and stores exactly the texels its map uses):
//! - Sun texture: `map_size` × `map_size` (`render::shadow::map_size`), one Depth16Unorm layer (the receiver's −0.001 bias is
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
//! Draws: one list sorted once by (reads the material record, nearest to the sun, pipeline variant, material,
//! mesh): the opaque casters (no fragment stage on the sun map) come first, nearest the sun first so the early depth
//! test rejects the casters behind them; every map walks it for the casters that reach it, the passes alternately
//! forwards and backwards so a pass starts on the pipeline, material and mesh the previous one ended on. The opaque
//! sun variant has no fragment stage; an opaque point variant has the horizon-test fragment but reads no material;
//! only the alpha-test / dissolve variants read the material record. The unskinned variants read the mesh's compact
//! position+uv0 stream (20 B per vertex) instead of the full 68 B vertex.
//!
//! Casters: the visible layer-0 `GdMaterial` meshes without `NotShadowCaster` (terrain,
//! water, grass, decals, FX and the outline / no-depth-write passes carry it or write no
//! depth), lit kind only (the emissive / multiply scroll FX do not cast), skinned meshes through the same bone-palette contract
//! (joint world × inverse bindpose). The scene bounds for the LiSPSM fit
//! union those meshes' boxes with the terrain / water `SceneBlocks` in the view frustum;
//! the caster boxes union per model root for the sun-side cap. A skinned caster uses the world's
//! palette of its entity, else the main view's palette of its skeleton or one built here per
//! skeleton, laid out once in the frame arena; the parts of a skeleton share it.
//!
//! The caster scan, the skeletons' palettes and the per-map culling run across the task pool: the
//! casters come in no fixed order (the draws are sorted once, [`ShadowCaster::prepare`]).
//!
//! PORT: the caster vertex is the plain (skinned) position — the foliage wind sway and the
//! snow lift of the original shadow programs are not applied
//! (sub-texel foliage movement).
//! The dissolve cut applies to the point maps only, as the engine's `lightShadowPS`.

use alloc::vec::Vec;
#[cfg(not(test))]
use anvil_platform::math::Float as _;

use anvil_ecs::prelude::*;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetEvent, AssetId, Assets};
use anvil_scene::light::{NotShadowCaster, PointLight};
use anvil_scene::math::{Affine3A, Mat4, Vec3, Vec4};
use anvil_scene::mesh::{Mesh, Mesh3d};
use anvil_scene::primitives::Aabb;
use anvil_scene::skin::{SkinnedMesh, SkinnedMeshInverseBindposes};
use anvil_scene::transform::GlobalTransform;
use anvil_scene::visibility::{InheritedVisibility, RenderLayers, Visibility};
use anvil_tasks::{ComputeTaskPool, TaskPool};
use bytemuck::Zeroable as _;

use super::palette::{Palette, SkinGroups};
use super::shadow::{ShadowInputs, ShadowPoint, ShadowViews};
use super::world::{SkinDraw, SkinFrame, SkinPose};
use crate::camera::world_projection;
use crate::model::SkinPalette;
use crate::render::material::{FLAG_DISSOLVE, GdMaterial, GdParams, KIND_LIT};
use crate::render::point_shadow::{
    ShadowPriority, assign, in_view, lights_cast, pools, priority_casts, scissor_area,
};
use crate::render::shadow::{
    MAX_SHADOW_DISTANCE, SHADOW_SOFTNESS, SceneBlocks, ShadowScene, SunShadowSettings,
    build_directional, map_size, to_shadow_clip,
};
use anvil_gfx::gpu;
use anvil_gfx::material::MeshMaterial3d;
use anvil_gfx::mesh::{GpuMesh, GpuMeshes, shadow_vertex_layout, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{DollRig, GfxView};

#[derive(Clone, Copy)]
pub struct SunMap {
    pub clip: Mat4,
    pub texel: f32,
}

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
    /// Bit 0 is the sun map; bit i+1 is point map i.
    map_mask: u32,
    pub skinned: bool,
    pub cull: u8,
    pub alpha_test: bool,
    pub dissolve: bool,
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
}

impl CastScene<'_> {
    fn palette(&self, c: &Caster) -> Option<&[Mat4]> {
        palette_slice(self.main, &self.own, c.palette)
    }
}

fn palette_slice<'p>(
    main: &'p [SkinPose<'_>],
    own: &'p [Option<Palette<'_>>],
    palette: Option<PaletteRef>,
) -> Option<&'p [Mat4]> {
    match palette? {
        PaletteRef::Main(i) => Some(&*main[i].matrices),
        PaletteRef::Own(i) => own[i].as_deref(),
    }
}

fn main_skin<'f>(frame: &'f SkinFrame<'_>, entity: Entity) -> Option<&'f SkinDraw> {
    let i = frame
        .draws
        .binary_search_by_key(&entity.to_bits(), |d| d.entity.to_bits())
        .ok()?;
    frame.draws.get(i)
}

#[derive(Default)]
pub struct CastScratch {
    skin_boxes: HashMap<AssetId<Mesh>, Option<super::skin_bounds::SkinBounds>>,
    mesh_boxes: HashMap<AssetId<Mesh>, Option<(Vec3, Vec3)>>,
    actors: HashMap<Entity, (Vec3, Vec3)>,
    actor_list: Vec<(Vec3, Vec3)>,
    areas: Vec<(i64, usize)>,
    ids: Vec<(Vec3, f32)>,
    casters: usize,
    groups: SkinGroups,
    skinned: Vec<Caster>,
    skinned_meshes: Vec<AssetId<Mesh>>,
    /// The per-thread scan buffers, drained and reused every frame.
    scans: anvil_platform::sync::PerThread<Scan>,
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

fn hidden(vis: Option<&Visibility>, ivis: Option<&InheritedVisibility>) -> bool {
    matches!(vis, Some(Visibility::Hidden)) || ivis.is_some_and(|v| !v.get())
}

const MIN_CASTERS_PER_TASK: usize = 256;

struct Scan {
    statics: Vec<Caster>,
    /// The skinned casters; their palettes are resolved once the scan is done.
    skinned: Vec<Caster>,
    bounds: Option<(Vec3, Vec3)>,
    boxes: Vec<(AssetId<Mesh>, Option<(Vec3, Vec3)>)>,
}

impl Scan {
    fn with_capacity(statics: usize) -> Self {
        Self {
            statics: Vec::with_capacity(statics),
            skinned: Vec::new(),
            bounds: None,
            boxes: Vec::new(),
        }
    }
}

fn extend_bounds(bounds: &mut Option<(Vec3, Vec3)>, lo: Vec3, hi: Vec3) {
    *bounds = Some(match *bounds {
        Some((a, b)) => (a.min(lo), b.max(hi)),
        None => (lo, hi),
    });
}

/// The camera frustum corners at the shadow cut (near −0.001, far −`far`), in
/// `Projection::get_frustum_corners` order (bottom-right, top-right, top-left, bottom-left,
/// near then far), world space.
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
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // engine system params / bundled query tuples
pub fn collect<'a>(
    meshes: &Query<(
        Entity,
        &Mesh3d,
        &GlobalTransform,
        &MeshMaterial3d<GdMaterial>,
        Option<&Aabb>,
        Option<&ChildOf>,
        Option<&RenderLayers>,
        Option<&Visibility>,
        Option<&InheritedVisibility>,
        Option<&SkinnedMesh>,
        Has<NotShadowCaster>,
    )>,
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
    joints: &Query<&GlobalTransform>,
    palettes: &'a Query<&SkinPalette>,
    bindposes: &Assets<SkinnedMeshInverseBindposes>,
    mesh_assets: &Assets<Mesh>,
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
        casters: Vec::new(),
        points: Vec::new(),
        main: &main_skins.palettes,
        own: Vec::new(),
    };
    for event in mesh_events {
        let id = event.id();
        scratch.mesh_boxes.remove(&id);
        scratch.skin_boxes.remove(&id);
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
        for (lo, hi) in &sb.0 {
            let b = Aabb::from_min_max(*lo, *hi);
            if frustum.intersects_obb(&b, &affine, true, true) {
                let (c, h) = world_box((*lo + *hi) * 0.5, (*hi - *lo) * 0.5, gt);
                if c.is_finite() && h.is_finite() {
                    extend_bounds(&mut bounds, c - h, c + h);
                }
            }
        }
    }
    let pool = ComputeTaskPool::get_or_init(TaskPool::default);
    let threads = pool.thread_num().max(1);
    let known_boxes = &scratch.mesh_boxes;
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
                    // The local box: the entity's Aabb (the skinned parts' conservative bound) or the
                    // mesh's own, cached (static scenery meshes carry no Aabb without computed bounds).
                    let local = aabb
                        .map(|a| (Vec3::from(a.center), Vec3::from(a.half_extents)))
                        .or_else(|| {
                            let id = m.0.id();
                            if let Some(&known) = known_boxes.get(&id) {
                                return known;
                            }
                            let mesh = mesh_assets.get(id)?;
                            let boxed: Option<(Vec3, Vec3)> = mesh
                                .aabb()
                                .map(|a| (a.center.into(), a.half_extents.into()));
                            scan.boxes.push((id, boxed));
                            boxed
                        });
                    let local = local
                        .filter(|(c, h)| c.is_finite() && h.is_finite() && h.min_element() >= 0.0);
                    let (c, h) = local
                        .map(|(c, h)| world_box(c, h, gt))
                        .unwrap_or((Vec3::NAN, Vec3::NAN));
                    if c.is_finite() && h.is_finite() {
                        let (lo, hi) = (c - h, c + h);
                        let held = scan.bounds.is_some_and(|(b_lo, b_hi)| {
                            lo.cmpge(b_lo).all() && hi.cmple(b_hi).all()
                        });
                        if !held
                            && frustum.intersects_obb(
                                &Aabb::from_min_max(lo, hi),
                                &anvil_scene::math::Affine3A::IDENTITY,
                                true,
                                true,
                            )
                        {
                            extend_bounds(&mut scan.bounds, lo, hi);
                        }
                    }
                    if no_cast
                        || material.params.flags.x != KIND_LIT
                        || !material.states.depth_write
                        || material.states.outline
                    {
                        return;
                    }
                    let affine = gt.affine();
                    // Static bounds need transform-error padding; skins use palette-derived bounds later.
                    let sun_half = if skin.is_some() {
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
                        mesh: m.0.id(),
                        material: mat.0.id(),
                        world_from_local: affine,
                        palette: None,
                        actor: parent.map_or(e, ChildOf::parent),
                        map_mask: 0,
                        center: c,
                        half: h,
                        sun_half,
                        skinned: skin.is_some(),
                        cull: material.states.cull,
                        alpha_test: material.states.alpha_test,
                        dissolve: material.params.flags.y & FLAG_DISSOLVE != 0,
                    };
                    match skin {
                        None => scan.statics.push(caster),
                        Some(_) => scan.skinned.push(caster),
                    }
                },
            );
        },
    );
    let mut skinned = core::mem::take(&mut scratch.skinned);
    let (mut statics, mut skins) = (0, 0);
    for scan in scratch.scans.iter_mut() {
        statics += scan.statics.len();
        skins += scan.skinned.len();
    }
    out.casters.reserve(statics + skins);
    skinned.reserve(skins);
    for scan in scratch.scans.iter_mut() {
        out.casters.append(&mut scan.statics);
        skinned.append(&mut scan.skinned);
        for (id, boxed) in scan.boxes.drain(..) {
            scratch.mesh_boxes.insert(id, boxed);
        }
        if let Some((lo, hi)) = scan.bounds.take() {
            extend_bounds(&mut bounds, lo, hi);
        }
    }
    // A visible main-view skin already has the identical world-space palette; the other
    // skeletons get one palette each (built after the loop).
    scratch.skinned_meshes.clear();
    for mut c in skinned.drain(..) {
        let skin = meshes.get(c.entity).unwrap().9.unwrap();
        c.palette = Some(match main_skin(main_skins, c.entity) {
            Some(d) => PaletteRef::Main(d.palette),
            None => PaletteRef::Own(scratch.groups.group(c.entity, skin)),
        });
        scratch.skinned_meshes.push(c.mesh);
        out.casters.push(c);
    }
    scratch.skinned = skinned;
    scratch.casters = out.casters.len();
    out.own = scratch.groups.palettes(
        |e| meshes.get(e).unwrap().9.unwrap(),
        palettes,
        joints,
        bindposes,
    );
    scratch.actors.clear();
    let own = &out.own;
    out.casters.retain(|c| {
        if let Some(PaletteRef::Own(group)) = c.palette
            && own[group].is_none()
        {
            return false;
        }
        if c.center.is_finite() && c.half.is_finite() {
            scratch
                .actors
                .entry(c.actor)
                .and_modify(|(lo, hi)| {
                    *lo = lo.min(c.center - c.half);
                    *hi = hi.max(c.center + c.half);
                })
                .or_insert((c.center - c.half, c.center + c.half));
        }
        true
    });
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
        scratch.actor_list.clear();
        scratch.actor_list.extend(
            scratch
                .actors
                .values()
                .map(|&(lo, hi)| ((lo + hi) * 0.5, (hi - lo) * 0.5)),
        );
        let sun_dir = Vec3::new(env[0][0], env[0][1], env[0][2]);
        let shadow_scene = ShadowScene {
            eye,
            view: forward,
            light: -sun_dir,
            frustum: corners,
            scene: bounds,
            casters: &scratch.actor_list,
            limit_casters: s.quality < 4,
        };
        if let Some(m) = build_directional(&shadow_scene) {
            out.sun = Some(SunMap {
                clip: to_shadow_clip(m),
                texel: 0.5 * SHADOW_SOFTNESS / out.sun_size as f32,
            });
        }
    }
    // The point lights' map assignment (`assign_point_shadows`):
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
    let sun_frustum = out.sun.and_then(|sun| SunFrustum::new(sun.clip));
    for &mesh in &scratch.skinned_meshes {
        if let Some(asset) = mesh_assets.get(mesh) {
            scratch
                .skin_boxes
                .entry(mesh)
                .or_insert_with(|| super::skin_bounds::SkinBounds::from_mesh(asset));
        }
    }
    let skin_boxes = &scratch.skin_boxes;
    let (main, own, points, sun) = (out.main, &out.own, &out.points, out.sun.is_some());
    let mask_of = |c: &Caster| -> u32 {
        let (center, half) = if c.skinned {
            mesh_assets
                .get(c.mesh)
                .and_then(|_| skin_boxes.get(&c.mesh))
                .and_then(|bounds| bounds.as_ref())
                .and_then(|bounds| {
                    palette_slice(main, own, c.palette).and_then(|palette| bounds.world(palette))
                })
                .unwrap_or((Vec3::NAN, Vec3::NAN))
        } else {
            (c.center, c.sun_half)
        };
        let mut mask = u32::from(
            sun && sun_frustum
                .as_ref()
                .is_none_or(|f| !f.rejects(center, half)),
        );
        let point_half = if c.skinned { half } else { c.half };
        let valid = center.is_finite() && point_half.is_finite() && point_half.min_element() >= 0.0;
        for (i, p) in points.iter().enumerate() {
            let outside = valid && {
                let nearest = p.pos.clamp(center - point_half, center + point_half);
                center.y - point_half.y >= p.pos.y
                    || nearest.distance_squared(p.pos) > p.range * p.range
            };
            if !outside {
                mask |= 1 << (i + 1);
            }
        }
        mask
    };
    pool.par_chunks_mut(&mut out.casters, MIN_CASTERS_PER_TASK, |_, part| {
        for c in part {
            c.map_mask = mask_of(c);
        }
    });
    out.casters.retain(|c| c.map_mask != 0);
    out
}

/// The pipeline variant, as bits: the dissolve cut, the alpha test, the cull mode (2 bits), skinned,
/// point paraboloid. The numeric order is the draw order's: skinned, cull, alpha test, dissolve cut.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CastVariant(u8);

impl CastVariant {
    const DISSOLVE: u8 = 1;
    const ALPHA_TEST: u8 = 2;
    const SKINNED: u8 = 16;
    const POINT: u8 = 32;
    const COUNT: usize = 64;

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

    fn cull(self) -> u8 {
        (self.0 >> 2) & 3
    }

    /// Does the variant's fragment read the material (the alpha-test / dissolve cuts)?
    fn reads_material(self) -> bool {
        self.0 & (Self::ALPHA_TEST | Self::DISSOLVE) != 0
    }

    /// Does the variant have a fragment stage (the cuts, and the point maps' horizon test)?
    fn has_fragment(self) -> bool {
        self.point() || self.reads_material()
    }
}

/// The sun texture and the point array: the receiver views + per-map attachment views.
struct ShadowTargets {
    sun_size: u32,
    point_size: u32,
    point_full: usize,
    point_half: usize,
    views: ShadowViews,
    sun_target: gpu::TextureView,
    /// One single-mip, single-layer view per point map, in pool order (full maps, then half).
    point_targets: Vec<gpu::TextureView>,
}

impl ShadowTargets {
    fn destroy(&self, gfx: &gpu::Device) {
        gfx.destroy_texture(self.views.sun_texture);
        gfx.destroy_texture(self.views.points_texture);
    }
}

const SUN_FORMAT: gpu::TextureFormat = gpu::TextureFormat::Depth16Unorm;
const POINT_FORMAT: gpu::TextureFormat = gpu::TextureFormat::Depth16Unorm;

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
    let texture = |label, size, layers, mips, format| {
        gfx.create_texture(&gpu::TextureDescriptor {
            label: Some(label),
            size: gpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: layers,
            },
            mip_level_count: mips,
            format,
            usage: gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING,
        })
    };
    let array_view = |t: gpu::Texture| {
        gfx.create_view(
            t,
            &gpu::TextureViewDescriptor {
                dimension: Some(gpu::TextureViewDimension::D2Array),
                ..Default::default()
            },
        )
    };
    let sun = texture("anvil_gfx_shadow_sun", sun_size, 1, 1, SUN_FORMAT);
    let points = texture(
        "anvil_gfx_shadow_points",
        point_size,
        point_full.max(point_half) as u32,
        2,
        POINT_FORMAT,
    );
    let point_targets = (0..point_full + point_half)
        .map(|i| {
            let (layer, level) = point_slot(i, point_full);
            gfx.create_view(
                points,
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
        .collect();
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
        sun_target: gfx.create_view(
            sun,
            &gpu::TextureViewDescriptor {
                dimension: Some(gpu::TextureViewDimension::D2),
                ..Default::default()
            },
        ),
        point_targets,
    }
}

/// The push constants of `gd_shadow_cast.slang`: the map's view, the frame's caster records and the current
/// material record (re-pushed when the material changes).
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct CastPush {
    pub(super) view: u64,
    pub(super) draws: u64,
    pub(super) material: u64,
}

/// One caster's record in the frame arena, read by the vertex shader at its `firstInstance` (the caster's index in
/// the scene). `bones` is the palette's address (unused by an unskinned caster).
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct CastDraw {
    pub(super) world_from_local: Mat4,
    pub(super) bones: u64,
    pub(super) bone_count: u32,
    pub(super) _pad: u32,
}

/// A material's persistent record: its params, the base texture (alpha test) and the detail texture (dissolve cut),
/// each with its bindless texture and sampler index.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct CastMaterial {
    pub(super) params: GdParams,
    pub(super) base: u32,
    pub(super) detail: u32,
    pub(super) base_smp: u32,
    pub(super) detail_smp: u32,
}

struct MaterialRecord {
    buffer: gpu::Buffer,
    uploaded: CastMaterial,
}

struct CastItem {
    shape: CastVariant,
    /// Distance rank to the sun (nearest first), for the sun map's early-Z.
    order: u32,
    material: Option<AssetId<GdMaterial>>,
    material_addr: u64,
    mesh: AssetId<Mesh>,
    /// Bit 0 is the sun map; bit i+1 is point map i.
    mask: u32,
    /// The caster's index in the scene: its [`CastDraw`] record and the draw's `firstInstance`.
    caster: u32,
}

#[derive(Clone, Copy)]
struct MapPass {
    layer: usize,
    view: u64,
}

/// The caster pass: the pipelines, the shadow targets, the material records and the frame's draws.
/// [`Self::prepare`] builds the frame's [`ShadowInputs`]; [`Self::draw`] records the depth passes into the
/// frame encoder before any receiver pass.
#[derive(Default)]
pub struct ShadowCaster {
    pipelines: Vec<Option<gpu::RenderPipeline>>,
    /// The variants whose pipeline failed to build this frame (one bit each).
    failed: u64,
    targets: Option<ShadowTargets>,
    materials: HashMap<AssetId<GdMaterial>, MaterialRecord>,
    seen_materials: HashMap<AssetId<GdMaterial>, u64>,
    /// Per-frame palettes this module laid out, by `SkinFrame::palettes` / `CastScene::own`: (address, bone count),
    /// count 0 = not laid out yet.
    main_palettes: Vec<(u64, u32)>,
    own_palettes: Vec<(u64, u32)>,
    records: Vec<CastDraw>,
    records_addr: u64,
    draws: Vec<CastItem>,
    maps: Vec<MapPass>,
}

impl ShadowCaster {
    /// The shadow maps; meaningful when [`ShadowInputs::maps`] was set by the last [`Self::prepare`].
    pub fn views(&self) -> Option<&ShadowViews> {
        self.targets.as_ref().map(|t| &t.views)
    }

    /// Put the maps' views, the casters' records and the palettes the world did not upload (`palettes` is its
    /// per-entity table) in the frame arena, update the material records, build the pipelines, and return the
    /// receiver inputs.
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn prepare(
        &mut self,
        gfx: &gpu::Device,
        arena: &mut gpu::FrameArena,
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        materials: &Assets<GdMaterial>,
        scene: &CastScene<'_>,
        palettes: &HashMap<Entity, (u64, u32)>,
    ) -> ShadowInputs {
        self.draws.clear();
        self.maps.clear();
        self.seen_materials.clear();
        self.failed = 0;
        let mut inputs = ShadowInputs::default();
        if scene.sun.is_none() && scene.points.is_empty() {
            for (_, m) in self.materials.drain() {
                gfx.destroy_buffer(m.buffer);
            }
            return inputs;
        }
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
        }
        inputs.maps = true;
        inputs.sun = scene.sun.map(|m| (m.clip, m.texel));
        self.main_palettes.clear();
        self.main_palettes.resize(scene.main.len(), (0, 0));
        self.own_palettes.clear();
        self.own_palettes.resize(scene.own.len(), (0, 0));
        self.records.clear();
        self.records.resize(scene.casters.len(), CastDraw::zeroed());
        let sun_clip = scene.sun.map(|s| s.clip);
        let mut last_material: Option<(AssetId<GdMaterial>, Option<u64>)> = None;
        for (index, c) in scene.casters.iter().enumerate() {
            if meshes.get(c.mesh).is_none() {
                continue;
            }
            let cuts = c.alpha_test || c.dissolve;
            let material_addr = if cuts {
                match last_material {
                    Some((id, addr)) if id == c.material => addr,
                    _ => {
                        let addr = match self.seen_materials.get(&c.material) {
                            Some(&addr) => Some(addr),
                            None => self.bind_material(gfx, textures, materials, c.material),
                        };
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
                    let (table, i) = match palette_ref {
                        PaletteRef::Main(i) => (&mut self.main_palettes, i),
                        PaletteRef::Own(i) => (&mut self.own_palettes, i),
                    };
                    if let Some(&shared) = palettes.get(&c.entity) {
                        shared
                    } else {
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
            if c.map_mask & 1 != 0 {
                self.ensure_pipeline(gfx, shape.for_map(false));
            }
            if c.map_mask > 1 {
                self.ensure_pipeline(gfx, shape.for_map(true));
            }
            self.records[index] = CastDraw {
                world_from_local: Mat4::from(c.world_from_local),
                bones,
                bone_count,
                _pad: 0,
            };
            let order = sun_clip.map_or(0, |m| {
                let p = m * c.center.extend(1.0);
                if p.w > 0.0 {
                    ((1.0 - (p.z / p.w).clamp(0.0, 1.0)) * 1_048_576.0) as u32
                } else {
                    0
                }
            });
            self.draws.push(CastItem {
                shape,
                order,
                material: cuts.then_some(c.material),
                material_addr,
                mesh: c.mesh,
                mask: c.map_mask,
                caster: index as u32,
            });
        }
        let seen = &self.seen_materials;
        self.materials.retain(|id, m| {
            let keep = seen.contains_key(id);
            if !keep {
                gfx.destroy_buffer(m.buffer);
            }
            keep
        });
        self.records_addr = if self.records.is_empty() {
            0
        } else {
            arena.push_slice(&self.records).address
        };
        if let Some(sun) = &scene.sun {
            let v = GfxView::new(
                Mat4::IDENTITY,
                sun.clip,
                Vec4::new(0.0, 0.0, scene.sun_size as f32, scene.sun_size as f32),
                0.0,
                DollRig::default(),
            );
            self.maps.push(MapPass {
                layer: 0,
                view: arena.push(&v.uniform),
            });
        }
        for (i, p) in scene.points.iter().enumerate() {
            let (layer, level) = point_slot(i, scene.point_full);
            inputs.points.push(ShadowPoint {
                pos: p.pos,
                layer,
                level,
                width: p.width,
            });
            let width = p.width as f32;
            let v = GfxView::new(
                Mat4::from_translation(p.pos),
                Mat4::IDENTITY,
                Vec4::new(width, width, width, width),
                0.0,
                DollRig::default(),
            );
            self.maps.push(MapPass {
                layer: i + 1,
                view: arena.push(&v.uniform),
            });
        }
        // One sort for every map: the maps filter the order by their mask bit. The key is precomputed.
        self.draws.sort_unstable_by_key(|d| {
            (
                d.shape.reads_material(),
                d.order,
                d.shape.0,
                d.material,
                d.mesh,
            )
        });
        inputs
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
    /// samplers change) and return its address; `None` when the material or its base texture is not loaded.
    fn bind_material(
        &mut self,
        gfx: &gpu::Device,
        textures: &GpuTextures,
        materials: &Assets<GdMaterial>,
        id: AssetId<GdMaterial>,
    ) -> Option<u64> {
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
        let held = self.materials.entry(id).or_insert_with(|| MaterialRecord {
            buffer: gfx.create_buffer_init(&gpu::BufferInitDescriptor {
                label: Some("anvil_gfx_shadow_material"),
                contents: bytemuck::bytes_of(&record),
                usage: gpu::BufferUsages::COPY_DST,
            }),
            uploaded: record,
        });
        if bytemuck::bytes_of(&held.uploaded) != bytemuck::bytes_of(&record) {
            gfx.write_buffer(held.buffer, 0, bytemuck::bytes_of(&record));
            held.uploaded = record;
        }
        let addr = gfx.buffer_address(held.buffer);
        self.seen_materials.insert(id, addr);
        Some(addr)
    }

    /// Record the frame's depth passes (one per map, each clearing exactly its own target to
    /// 0 = far). Call before any pass that samples the shadow textures.
    pub fn draw(&self, encoder: &mut gpu::CommandEncoder, meshes: &GpuMeshes) {
        let Some(targets) = &self.targets else {
            return;
        };
        for (pass_index, map) in self.maps.iter().enumerate() {
            let target = match map.layer {
                0 => targets.sun_target,
                i => targets.point_targets[i - 1],
            };
            let mut pass = encoder.begin_rendering(&gpu::Rendering {
                reads: &[],
                colors: &[],
                depth: Some(gpu::DepthAttachment {
                    view: target,
                    load: gpu::Load::Clear(0.0),
                    store: true,
                    read_only: false,
                }),
            });
            // Every other pass walks the list backwards: the last pipeline, material and mesh a pass
            // bound are the first the next one wants, which the command buffer's bind de-duplication
            // drops.
            if pass_index % 2 == 0 {
                self.record_map(&mut pass, meshes, *map, self.draws.iter());
            } else {
                self.record_map(&mut pass, meshes, *map, self.draws.iter().rev());
            }
        }
    }

    /// The draws that reach `map`, in the order `draws` walks the sorted list: the state
    /// changes are the runs.
    fn record_map<'d>(
        &self,
        pass: &mut gpu::RenderPass<'_>,
        meshes: &GpuMeshes,
        map: MapPass,
        draws: impl Iterator<Item = &'d CastItem>,
    ) {
        let point = map.layer != 0;
        let bit = 1u32 << map.layer;
        let mut variant: Option<CastVariant> = None;
        let mut pipelined = false;
        let mut pushed = false;
        let mut material = 0u64;
        let mut gpu: Option<(AssetId<Mesh>, &GpuMesh)> = None;
        for d in draws {
            if d.mask & bit == 0 {
                continue;
            }
            let v = d.shape.for_map(point);
            if variant != Some(v) {
                variant = Some(v);
                pipelined = match self.pipelines[usize::from(v.0)] {
                    Some(pipeline) => {
                        pass.set_pipeline(pipeline);
                        if !pushed {
                            pass.push(
                                0,
                                &CastPush {
                                    view: map.view,
                                    draws: self.records_addr,
                                    material: 0,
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
            if v.reads_material() && material != d.material_addr {
                pass.push(
                    core::mem::offset_of!(CastPush, material) as u32,
                    &d.material_addr,
                );
                material = d.material_addr;
            }
            let mesh = match gpu {
                Some((id, mesh)) if id == d.mesh => mesh,
                _ => {
                    let Some(mesh) = meshes.get(d.mesh) else {
                        continue;
                    };
                    // The unskinned variants read the compact position+uv0 stream.
                    let buffer = if v.skinned() {
                        mesh.vertex_buffer
                    } else {
                        mesh.shadow_buffer
                    };
                    pass.set_vertex_buffer(0, buffer.range(0));
                    pass.set_index_buffer(mesh.index_buffer.range(0), mesh.index_format);
                    gpu = Some((d.mesh, mesh));
                    mesh
                }
            };
            pass.draw_indexed(0..mesh.index_count, 0, d.caster..d.caster + 1);
        }
    }
}

fn build_pipeline(
    gfx: &gpu::Device,
    v: CastVariant,
) -> Result<gpu::RenderPipeline, alloc::string::String> {
    let defs = [
        ("SKINNED", v.skinned()),
        ("POINT", v.point()),
        ("ALPHA_TEST", v.alpha_test()),
        ("DISSOLVE", v.dissolve()),
    ];
    let shader = super::shader::get("gd_shadow_cast", &defs)?;
    let depth = gpu::DepthStencilState {
        format: if v.point() { POINT_FORMAT } else { SUN_FORMAT },
        depth_write_enabled: true,
        // Reverse Z: the sun's squeezed matrix and the paraboloid both hold 1 − engine depth.
        depth_compare: gpu::vk::CompareOp::GREATER_OR_EQUAL,
        bias: gpu::DepthBiasState::default(),
    };
    let cull_mode = match v.cull() {
        1 => gpu::vk::CullModeFlags::FRONT,
        2 => gpu::vk::CullModeFlags::BACK,
        _ => gpu::vk::CullModeFlags::NONE,
    };
    let vertex_buffers = [if v.skinned() {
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
