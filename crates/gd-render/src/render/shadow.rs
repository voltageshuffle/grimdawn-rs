//! The sun's shadow map as the engine builds it: one light-space perspective
//! shadow map (LiSPSM) over the visible scene. The gfx shadow caster renders it.
//!
//! Engine.dll:
//! - Map size by `shadowQuality` (`GraphicsEngine::GetShadowMapSizes`): low 1024,
//!   medium 1536, high / very high 2048, ultra 4096
//!   ([`map_size`]). `shadows = false` (`GraphicsEngine::EnableShadows`)
//!   turns the sun shadow off.
//! - `GraphicsMTRenderer::BuildShadowDirectional`, mode 1 of
//!   `GraphicsMTRenderer.shadowMode` (LiSPSM): the receiver body is the camera frustum cut at
//!   `GraphicsEngine::GetMaxShadowDistance` (`GraphicsEngine.maxShadowDistance`, 80 m from the
//!   `GraphicsEngine` ctor; `Camera::GetSubFrustum` far plane) below ultra
//!   quality, clipped by the scene bounds (`GraphicsScene::CalculateSceneBounds`:
//!   the AABB of everything drawn in the view) and extruded
//!   toward the sun (`ConvexBody::ExtrudeTowardLight`: the planes facing away from the sun plus
//!   silhouette planes). The casters are the actors in that volume
//!   (`Actor::GetVisibility` 1 or 3, `castsShadows` set: `Actor.castsShadows`, 1 from the
//!   `Actor` ctor; Game.dll clears it only for `PhysicsDecoration` and `Rubble`
//!   (their ctors) and a `Destructible`'s pieces (its record's
//!   `brokenCastShadows`, default 0); gibs (`Gib`, a plain
//!   `Actor`) cast), below ultra only those
//!   whose bounding sphere comes within 80 m of the camera's ray toward the
//!   sun; the nearest of them (`L·c − |h|·|L|`) caps the volume on the sun
//!   side (else the scene box does): the volume is clipped at that plane, so
//!   body vertices above the highest caster's top are not in the fit.
//! - `LightSpacePerspectiveShadowMapMatrix` ([`lispsm`]): light
//!   frame with z = the view direction made perpendicular to the light, y =
//!   toward the sun; sinγ = √(1 − (D·L)²), d = the body's depth along z,
//!   n = (1/sinγ + √(1/sinγ · (1/sinγ + d·sinγ))) / sinγ, f = n + d; the
//!   projection centre moves back from the camera by 10·(n − 1) along z; a
//!   perspective along z (near n, far f, x mirrored), then the body's
//!   post-projection bounds are fitted: x → [−1, 1], z → clip y, and the
//!   light axis becomes the depth, (y_max − y/z) / (y_max − y_min) ∈ [0, 1].
//! - The receiver test (deferred.ssh `directionalPS`, set up by
//!   `GraphicsDeferredRenderer::RenderDeferredDirectionalLight`):
//!   4 point taps at ±½·`shadowBluriness` (= softness 1.5 (World ctor, never
//!   set) / map size, so ±0.75 texel) in a plus pattern, each lit (¼) unless
//!   the stored depth < receiver depth + `shadowBias`
//!   (`Engine::GetDeferredDirectionalShadowBias` = −0.001, Engine ctor). The
//!   result scales the direct sun term only (ambient stays); no shadow
//!   intensity (`lightShadowIntensity` is point lights only,
//!   `SetShaderParamsForScene`; `AmbianceManager`'s shadow intensity only
//!   feeds its statistics text). The shadow pass (`shadow` technique) is the
//!   plain depth of the casters with the base-alpha test at 0.5.
//!
//! - The scene bounds are the union of the scene's renderable boxes
//!   (`GraphicsScene::AddRenderable`; `CalculateSceneBounds`
//!   skips entries whose box is not finite, as here); the terrain's renderable
//!   is one batch over its 9×9-cell blocks inside the view frustum, not the level's whole terrain;
//!   water likewise (`WaterRenderInterface::AddToScene`: its
//!   9-unit blocks in the frustum, one batch per water type).
//! - `RenderDebug` (`SetShadowDebugging`) draws, at (10, 64)
//!   and 256² each with UV 0..1 through shaders/debug/shadowmap.ssh (a plain
//!   copy), `GraphicsMTRenderer.dummyShadowTarget` = a 16² target cleared to 1 that `BuildShadows`
//!   never renders (uniform), then, when a directional map was built this
//!   frame (`GraphicsMTRenderer.sunShadowBuilt`), `GraphicsMTRenderer.sunShadowTarget` = the whole sun map (its
//!   depth view, red),
//!   then the point-light maps; the text is the point-map counts.
//!
//! PORT: ultra's sun map is 3072² (the engine's 4096²): the shadow edges stay clean at 3072². The caster pass is
//! bound by triangle setup, not fill (`gfx::shadow_cast`).
//!
//! PORT: the sun map is its own `size`² texture (reverse Z), the point maps live in
//! the caster's separate point array (`gfx::shadow_cast`).
//!
//! Feature `shadow-ortho` replaces the LiSPSM warp by a plain orthographic fit of the same body (the light frame,
//! x mirrored as the warp's, cropped to the body's bounds): uniform texel density, less near the camera.
//!
//! Feature `shadow-csm` replaces the one map by [`CASCADES`] cascades, each a layer of the sun texture (`gfx::shadow_cast`
//! draws them, `gd_shadow.slang sun_shadow` picks one by the receiver's view depth). The receiver body (above) is cut
//! into view-depth slices (`cascade_ends`: the practical split, `SPLIT_LAMBDA` between the logarithmic and the
//! uniform one, over the visible scene's depth range); each slice is fitted as its own body (`build_cascade`: the
//! slice ∩ scene box, extruded toward the sun, capped by the casters, as the single map's) by an orthographic map in a
//! light frame that depends on the light direction alone. The map's extents are rounded up to quarter-octave steps
//! and its origin is snapped to a whole texel, so a moving or turning camera slides the texel grid instead of
//! shimmering the edges. Each map carries `PAD_TEXELS` texels of margin for the receiver's filter taps. A slice the
//! scene box does not reach has no map and reads lit.
//!
//! PORT: the engine has no cascades (the LiSPSM warp is its answer to the near/far density gap); the cascades trade
//! [`CASCADES`] caster passes for an even texel density along the view.
//!
//! PORT: the scene bounds are the visible meshes' boxes (terrain / water: their blocks in the view frustum); a caster is
//! the union of the boxes of a model's shadow-casting meshes (not
//! `NotShadowCaster`, children of one root), standing in for the actor's box.
//! A receiver outside the whole map (past the 80 m cut or the scene box) is lit: the clamped edge texels
//! would stretch the casters on the map's border.
//!
//! Hook: `GD_SHADOWS=0` (as `shadows = false`).
use crate::prelude::*;
use gd_formats::options::Opt;

pub const MAX_SHADOW_DISTANCE: f32 = 80.0;
pub const SHADOW_SOFTNESS: f32 = 1.5;

/// The sun map's layers: the cascades of `shadow-csm` (2 to 4), else the one map.
#[cfg(feature = "shadow-csm")]
pub const CASCADES: usize = 3;
#[cfg(not(feature = "shadow-csm"))]
pub const CASCADES: usize = 1;
// The receiver record holds at most four cascade matrices.
const _: () = assert!(CASCADES - 1 < 4);

/// `shadow-csm`: the weight of the logarithmic split in [`cascade_ends`] (0 = uniform, 1 = logarithmic).
#[cfg(feature = "shadow-csm")]
pub const SPLIT_LAMBDA: f32 = 0.75;
/// `shadow-csm`: the margin of a cascade's map around its slice, in texels (the receiver's filter taps reach about one).
#[cfg(feature = "shadow-csm")]
pub const PAD_TEXELS: f32 = 6.0;
/// `shadow-csm`: the depth range's margin around a cascade's body on both sides, m.
#[cfg(feature = "shadow-csm")]
const DEPTH_PAD: f32 = 0.5;

pub struct SunShadowPlugin;

impl Plugin for SunShadowPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, apply_options);
    }
}

/// Engine shadow quality index of the option text (`Options` file reader
/// `Options::LoadFile`: low 0, medium 1 (anything else), high 2, very high 3,
/// ultra 4).
pub fn quality_index(text: &str) -> u32 {
    match text {
        "low" => 0,
        "high" => 2,
        "very high" => 3,
        "ultra" => 4,
        _ => 1,
    }
}

pub fn map_size(quality: u32) -> u32 {
    match quality {
        0 => 1024,
        1 => 1536,
        2 | 3 => 2048,
        _ => 3072,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct SunShadowSettings {
    pub enabled: bool,
    pub quality: u32,
}
anvil_ecs::resources!(SunShadowSettings);

impl Default for SunShadowSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            quality: 1,
        }
    }
}

fn apply_options(
    options: Res<gd_game_core::options::GameOptions>,
    settings: Option<Res<SunShadowSettings>>,
    mut commands: Commands,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
) {
    if settings.is_some() && !options.is_changed() {
        return;
    }
    let quality = quality_index(options.quality(Opt::ShadowQuality));
    let enabled = options.flag(Opt::Shadows);
    #[cfg(feature = "dev")]
    let enabled = enabled && !hooks.render.no_shadows;

    let s = SunShadowSettings { enabled, quality };
    if settings.as_deref() != Some(&s) {
        commands.insert_resource(s);
    }
}

/// A mesh that enters the scene bounds as its blocks inside the view frustum
/// (local AABBs, min / max): the terrain and water render batches. `union` is the box of all of them, so a
/// mesh wholly outside or inside the frustum takes one test.
#[derive(Clone, Default)]
pub struct SceneBlocks {
    pub blocks: Vec<(Vec3, Vec3)>,
    pub union: (Vec3, Vec3),
}
anvil_ecs::components!(SceneBlocks);

impl SceneBlocks {
    pub fn new(blocks: Vec<(Vec3, Vec3)>) -> Self {
        let union = blocks.iter().fold(
            (Vec3::INFINITY, Vec3::NEG_INFINITY),
            |(lo, hi), (b_lo, b_hi)| (lo.min(*b_lo), hi.max(*b_hi)),
        );
        Self { blocks, union }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Plane {
    pub n: Vec3,
    pub d: f32,
}

impl Plane {
    fn through(n: Vec3, p: Vec3) -> Self {
        Self { n, d: -n.dot(p) }
    }
    fn dist(&self, p: Vec3) -> f32 {
        self.n.dot(p) + self.d
    }
}

/// The inside planes of a frustum from its corners (near: bottom-right,
/// top-right, top-left, bottom-left, then the same for the far plane, as
/// `gfx::shadow_cast`'s `frustum_corners` returns them).
///
/// No plane is spanned by two near corners: a near plane 1 mm from the eye puts them 0.3 mm apart, below the `f32`
/// step of a world position a few km from the origin. A side is spanned by its far edge and a near-to-far edge;
/// the near plane is the far one turned around.
pub fn frustum_planes(c: [Vec3; 8]) -> [Plane; 6] {
    let centre = c.iter().copied().sum::<Vec3>() / 8.0;
    let towards_centre = |n: Vec3, through: Vec3| {
        let p = Plane::through(n, through);
        if p.dist(centre) < 0.0 {
            Plane::through(-n, through)
        } else {
            p
        }
    };
    // The side through the far corners `a`, `b` and the near corner under `a`.
    let side = |a: Vec3, b: Vec3, near: Vec3| {
        towards_centre((b - a).cross(a - near).normalize_or_zero(), a)
    };
    let far = towards_centre((c[5] - c[4]).cross(c[6] - c[4]).normalize_or_zero(), c[4]);
    [
        Plane::through(-far.n, c[0]), // near
        far,                          // far
        side(c[4], c[5], c[0]),       // right
        side(c[6], c[7], c[2]),       // left
        side(c[5], c[6], c[1]),       // top
        side(c[7], c[4], c[3]),       // bottom
    ]
}

pub fn box_planes(min: Vec3, max: Vec3) -> [Plane; 6] {
    [
        Plane {
            n: Vec3::X,
            d: -min.x,
        },
        Plane {
            n: -Vec3::X,
            d: max.x,
        },
        Plane {
            n: Vec3::Y,
            d: -min.y,
        },
        Plane {
            n: -Vec3::Y,
            d: max.y,
        },
        Plane {
            n: Vec3::Z,
            d: -min.z,
        },
        Plane {
            n: -Vec3::Z,
            d: max.z,
        },
    ]
}

/// The vertices of the convex polytope bounded by `planes`: every triple intersection
/// `p = (bc·−a.d − ac·−b.d + ab·−c.d) / (a.n · bc)` (`xy` = the cross product of the two normals, triples with
/// `|det| < 1e-6` skipped) inside all planes within `1e-3·(1 + max |p|)`, in triple order.
///
/// Eight `k` of an `(i, j)` pair go through AVX2 lanes at once with the scalar formula's operation order (no
/// FMA), so the points are the scalar ones bit for bit; a lane leaves once a plane rejects it.
///
/// The vertices replace `out`'s contents; `soa` is the working buffer ([`SunScratch`] keeps both across frames).
pub fn polytope_vertices(planes: &[Plane], soa: &mut Vec<f32>, out: &mut Vec<Vec3>) {
    // SAFETY: AVX2 is the baseline (x86-64-v3).
    unsafe { polytope_vertices_avx2(planes, soa, out) }
}

#[target_feature(enable = "avx,avx2")]
fn polytope_vertices_avx2(planes: &[Plane], soa: &mut Vec<f32>, out: &mut Vec<Vec3>) {
    use anvil_platform::arch::*;
    let n = planes.len();
    // `n` rounded up to whole lanes: the padding lanes are masked off.
    let stride = n.div_ceil(8) * 8;
    // SoA: the planes (`[nx | ny | nz | d]`, `stride` each), then the normals' cross products
    // `[x | y | z]` (`n · stride` each): `cross[i * stride + j]` for i < j, shared by every triple holding the pair.
    soa.clear();
    soa.resize(4 * stride + 3 * n * stride, 0.0f32);
    let (pl, cr) = soa.split_at_mut(4 * stride);
    for (k, p) in planes.iter().enumerate() {
        pl[k] = p.n.x;
        pl[stride + k] = p.n.y;
        pl[2 * stride + k] = p.n.z;
        pl[3 * stride + k] = p.d;
    }
    let plane_n = n * stride;
    for i in 0..n {
        for j in i + 1..n {
            let c = planes[i].n.cross(planes[j].n);
            cr[i * stride + j] = c.x;
            cr[plane_n + i * stride + j] = c.y;
            cr[2 * plane_n + i * stride + j] = c.z;
        }
    }
    let (pl, cr) = (&*pl, &*cr);
    out.clear();
    // The plane that rejected the last lanes: neighbouring triples mostly fall outside the same plane, so it is
    // tested first (the verdict is the same in any order).
    let mut last = 0;
    {
        // `cr` ends where the buffer does.
        let end = cr.as_ptr_range().end;
        let load = |base: &[f32], at: usize| {
            debug_assert!(base.as_ptr().wrapping_add(at + 8) <= end);
            let at = base.as_ptr().wrapping_add(at);
            // SAFETY: a load at `k0 < n` of row `r < n` (the planes: one of four) ends by `r·stride + n + 7`, inside
            // the next row, the cross products or the buffer's last row; lanes past `n` are masked.
            unsafe { _mm256_loadu_ps(at) }
        };
        let lanes = |v: __m256| {
            // SAFETY: `__m256` is eight `f32`s.
            unsafe { core::mem::transmute::<__m256, [f32; 8]>(v) }
        };
        let lane = _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7);
        let abs_mask = _mm256_castsi256_ps(_mm256_set1_epi32(0x7fff_ffff));
        for i in 0..n {
            let a = planes[i];
            let (ax, ay, az) = (
                _mm256_set1_ps(a.n.x),
                _mm256_set1_ps(a.n.y),
                _mm256_set1_ps(a.n.z),
            );
            let nad = _mm256_set1_ps(-a.d);
            for (j, b) in planes.iter().enumerate().skip(i + 1) {
                let nbd = _mm256_set1_ps(-b.d);
                let ab = i * stride + j;
                let (abx, aby, abz) = (
                    _mm256_set1_ps(cr[ab]),
                    _mm256_set1_ps(cr[plane_n + ab]),
                    _mm256_set1_ps(cr[2 * plane_n + ab]),
                );
                let mut k0 = j + 1;
                while k0 < n {
                    let (jk, ik) = (j * stride + k0, i * stride + k0);
                    let (bcx, bcy, bcz) = (
                        load(cr, jk),
                        load(cr, plane_n + jk),
                        load(cr, 2 * plane_n + jk),
                    );
                    // −(a × c), as the scalar formula negates it.
                    let neg = _mm256_set1_ps(-0.0);
                    let (acx, acy, acz) = (
                        _mm256_xor_ps(load(cr, ik), neg),
                        _mm256_xor_ps(load(cr, plane_n + ik), neg),
                        _mm256_xor_ps(load(cr, 2 * plane_n + ik), neg),
                    );
                    let ncd = _mm256_xor_ps(load(pl, 3 * stride + k0), neg);
                    let det = _mm256_add_ps(
                        _mm256_add_ps(_mm256_mul_ps(ax, bcx), _mm256_mul_ps(ay, bcy)),
                        _mm256_mul_ps(az, bcz),
                    );
                    let coord = |bc: __m256, ac: __m256, ab: __m256| {
                        _mm256_div_ps(
                            _mm256_add_ps(
                                _mm256_add_ps(_mm256_mul_ps(bc, nad), _mm256_mul_ps(ac, nbd)),
                                _mm256_mul_ps(ab, ncd),
                            ),
                            det,
                        )
                    };
                    let (px, py, pz) = (
                        coord(bcx, acx, abx),
                        coord(bcy, acy, aby),
                        coord(bcz, acz, abz),
                    );
                    let m = _mm256_max_ps(
                        _mm256_and_ps(px, abs_mask),
                        _mm256_max_ps(_mm256_and_ps(py, abs_mask), _mm256_and_ps(pz, abs_mask)),
                    );
                    let ntol = _mm256_xor_ps(
                        _mm256_mul_ps(_mm256_set1_ps(1e-3), _mm256_add_ps(_mm256_set1_ps(1.0), m)),
                        neg,
                    );
                    // Live lanes: in range and `!(|det| < 1e-6)`.
                    let in_range = _mm256_castsi256_ps(_mm256_cmpgt_epi32(
                        _mm256_set1_epi32((n - k0) as i32),
                        lane,
                    ));
                    let solvable = _mm256_cmp_ps::<_CMP_NLT_UQ>(
                        _mm256_and_ps(det, abs_mask),
                        _mm256_set1_ps(1e-6),
                    );
                    let mut live = _mm256_movemask_ps(_mm256_and_ps(in_range, solvable)) as u32;
                    let inside = |q: usize| {
                        let dist = _mm256_add_ps(
                            _mm256_add_ps(
                                _mm256_add_ps(
                                    _mm256_mul_ps(_mm256_set1_ps(pl[q]), px),
                                    _mm256_mul_ps(_mm256_set1_ps(pl[stride + q]), py),
                                ),
                                _mm256_mul_ps(_mm256_set1_ps(pl[2 * stride + q]), pz),
                            ),
                            _mm256_set1_ps(pl[3 * stride + q]),
                        );
                        _mm256_movemask_ps(_mm256_cmp_ps::<_CMP_GE_OQ>(dist, ntol)) as u32
                    };
                    if live != 0 {
                        live &= inside(last);
                    }
                    let mut q = 0;
                    while live != 0 && q < n {
                        let keep = live & inside(q);
                        if keep != live {
                            last = q;
                        }
                        live = keep;
                        q += 1;
                    }
                    if live != 0 {
                        let (xs, ys, zs) = (lanes(px), lanes(py), lanes(pz));
                        while live != 0 {
                            let l = live.trailing_zeros() as usize;
                            live &= live - 1;
                            out.push(Vec3::new(xs[l], ys[l], zs[l]));
                        }
                    }
                    k0 += 8;
                }
            }
        }
    }
}

/// The body's planes extruded toward the sun (`light` = the direction the
/// light travels), `ConvexBody::ExtrudeTowardLight`: the planes the sweep does not cross plus,
/// for each of them and each plane it does cross, the plane through their
/// intersection line parallel to the light (oriented to keep `inside`). The planes replace `out`'s contents.
pub fn extrude_toward_light(planes: &[Plane], light: Vec3, inside: Vec3, out: &mut Vec<Plane>) {
    out.clear();
    for (i, a) in planes.iter().enumerate() {
        if a.n.dot(light) >= 0.0 {
            continue;
        }
        out.push(*a);
        for (j, b) in planes.iter().enumerate() {
            if i == j || b.n.dot(light) < 0.0 {
                continue;
            }
            let dir = a.n.cross(b.n);
            let len2 = dir.length_squared();
            if len2 < 1e-10 {
                continue;
            }
            // A point on both planes.
            let p = (b.n.cross(dir) * -a.d + dir.cross(a.n) * -b.d) / len2;
            let n = dir.normalize().cross(-light).normalize_or_zero();
            if n == Vec3::ZERO {
                continue;
            }
            let q = Plane::through(n, p);
            out.push(if q.dist(inside) < 0.0 {
                Plane::through(-n, p)
            } else {
                q
            });
        }
    }
}

fn aabb_touches(planes: &[Plane], c: Vec3, h: Vec3) -> bool {
    planes.iter().all(|p| p.dist(c) + h.dot(p.n.abs()) >= 0.0)
}

/// `LightSpacePerspectiveShadowMapMatrix`: the D3D clip-from-world matrix
/// (column vectors; depth 0 nearest the sun) fitted to `points`, for a
/// camera at `eye` looking along `view`, the light travelling along `light`.
pub fn lispsm(eye: Vec3, view: Vec3, light: Vec3, points: &[Vec3]) -> Option<Mat4> {
    if points.is_empty() {
        return None;
    }
    let up = -light; // toward the sun: the light-space y (depth) axis
    let z = (view - light * light.dot(view)).normalize_or_zero();
    if z == Vec3::ZERO {
        return None;
    }
    let x = up.cross(z).normalize();
    let frame = |e: Vec3| {
        Mat4::from_cols(
            Vec4::new(x.x, up.x, z.x, 0.0),
            Vec4::new(x.y, up.y, z.y, 0.0),
            Vec4::new(x.z, up.z, z.z, 0.0),
            Vec4::new(-x.dot(e), -up.dot(e), -z.dot(e), 1.0),
        )
    };
    // `shadow-ortho`: no perspective, the light frame with x mirrored (the same handedness as the warp's).
    #[cfg(feature = "shadow-ortho")]
    let pv = {
        let mirror = Mat4::from_cols(
            Vec4::new(-1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 1.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        );
        mirror * frame(eye)
    };
    #[cfg(not(feature = "shadow-ortho"))]
    let pv = {
        let v0 = frame(eye);
        let (mut zmin, mut zmax) = (f32::INFINITY, f32::NEG_INFINITY);
        for p in points {
            let q = v0.transform_point3(*p);
            zmin = zmin.min(q.z);
            zmax = zmax.max(q.z);
        }
        let d = (zmax - zmin).abs();
        let sin_g = (1.0 - view.dot(light).powi(2)).max(0.0).sqrt().max(1e-3);
        let zn = 1.0 / sin_g;
        let n = ((zn * (d * sin_g + zn)).sqrt() + zn) / sin_g;
        let f = n + d;
        let v = frame(eye + z * ((n - 1.0) * -10.0));
        let (a, b) = ((f + n) / (f - n), -2.0 * f * n / (f - n));
        // Perspective along z: x mirrored, w = z.
        let p = Mat4::from_cols(
            Vec4::new(-1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 1.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, a, 1.0),
            Vec4::new(0.0, 0.0, b, 0.0),
        );
        p * v
    };
    let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for q in points {
        let c = pv * q.extend(1.0);
        if c.w <= 1e-6 {
            continue;
        }
        let s = c.truncate() / c.w;
        lo = lo.min(s);
        hi = hi.max(s);
    }
    if !(hi.cmpgt(lo).all()) {
        return None;
    }
    Some(crop(pv, lo, hi))
}

/// `pv` followed by the crop of the box `lo..hi` (in `pv`'s space): x' → clip x, z' → clip y,
/// y' → depth (y_max − y') / (y_max − y_min).
fn crop(pv: Mat4, lo: Vec3, hi: Vec3) -> Mat4 {
    let (dx, dy, dz) = (hi.x - lo.x, hi.y - lo.y, hi.z - lo.z);
    let crop = Mat4::from_cols(
        Vec4::new(2.0 / dx, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 0.0, -1.0 / dy, 0.0),
        Vec4::new(0.0, 2.0 / dz, 0.0, 0.0),
        Vec4::new(-(lo.x + hi.x) / dx, -(lo.z + hi.z) / dz, hi.y / dy, 1.0),
    );
    crop * pv
}

/// `shadow-csm`: the view depth where each cascade ends, for a body from `near` to `far` (the last ends at `far`).
#[cfg(feature = "shadow-csm")]
pub fn cascade_ends(near: f32, far: f32) -> [f32; CASCADES] {
    core::array::from_fn(|i| {
        if i + 1 == CASCADES {
            return far;
        }
        let t = (i + 1) as f32 / CASCADES as f32;
        SPLIT_LAMBDA * near * (far / near).powf(t)
            + (1.0 - SPLIT_LAMBDA) * (near + (far - near) * t)
    })
}

/// `shadow-csm`: the corners of the camera frustum `c` (`frustum_planes` order; its planes at view depth `near` and
/// `far`) cut to the view depths `from..to`; each edge is linear in depth.
#[cfg(feature = "shadow-csm")]
pub fn slice_corners(c: &[Vec3; 8], near: f32, far: f32, from: f32, to: f32) -> [Vec3; 8] {
    let a = (from - near) / (far - near);
    let b = (to - near) / (far - near);
    core::array::from_fn(|i| {
        if i < 4 {
            c[i] + (c[i + 4] - c[i]) * a
        } else {
            c[i - 4] + (c[i] - c[i - 4]) * b
        }
    })
}

/// `shadow-csm`: an orthographic map of `points` in a light frame fixed by the light alone, `size` texels wide. The
/// frame's x is mirrored as [`lispsm`]'s. Each extent is padded by [`PAD_TEXELS`] and rounded up to a quarter octave;
/// the map's origin is a multiple of its texel, so the texel grid stays put while the camera moves.
#[cfg(feature = "shadow-csm")]
fn ortho_snapped(light: Vec3, points: &[Vec3], size: u32) -> Option<Mat4> {
    if points.is_empty() {
        return None;
    }
    let up = -light;
    let reference = if light.y.abs() < 0.9 {
        Vec3::Y
    } else {
        Vec3::X
    };
    let z = (reference - light * light.dot(reference)).normalize_or_zero();
    if z == Vec3::ZERO {
        return None;
    }
    let x = up.cross(z).normalize();
    let pv = Mat4::from_cols(
        Vec4::new(-x.x, up.x, z.x, 0.0),
        Vec4::new(-x.y, up.y, z.y, 0.0),
        Vec4::new(-x.z, up.z, z.z, 0.0),
        Vec4::new(0.0, 0.0, 0.0, 1.0),
    );
    let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for p in points {
        let q = pv.transform_point3(*p);
        lo = lo.min(q);
        hi = hi.max(q);
    }
    if !(hi.cmpgt(lo).all()) {
        return None;
    }
    let size = size as f32;
    let snap = |lo: f32, hi: f32| {
        let e = hi - lo;
        let padded = e * (1.0 + PAD_TEXELS / size);
        let step = (padded.log2() * 4.0).ceil() * 0.25;
        let rounded = step.exp2();
        let texel = rounded / size;
        let a = ((lo - (rounded - e) * 0.5) / texel).floor() * texel;
        (a, a + rounded)
    };
    let (lx, hx) = snap(lo.x, hi.x);
    let (lz, hz) = snap(lo.z, hi.z);
    Some(crop(
        pv,
        Vec3::new(lx, lo.y - DEPTH_PAD, lz),
        Vec3::new(hx, hi.y + DEPTH_PAD, hz),
    ))
}

pub struct ShadowScene<'a> {
    pub eye: Vec3,
    pub view: Vec3,
    pub light: Vec3,
    pub frustum: [Vec3; 8],
    pub scene: Option<(Vec3, Vec3)>,
    pub casters: &'a [(Vec3, Vec3)],
    pub limit_casters: bool,
}

/// The casters' cap on the sun side of the volume (`L·c − |h|·|L|`, the
/// least over the casters in it) and the index of the caster that sets it.
pub fn caster_cap(s: &ShadowScene, volume: &[Plane]) -> (f32, Option<usize>) {
    let l = s.light;
    let l_abs = l.abs();
    let mut cap = (f32::INFINITY, None);
    for (i, (c, h)) in s.casters.iter().enumerate() {
        // Only a caster below the cap so far can lower it: the cheap test goes first.
        let v = l.dot(*c) - h.dot(l_abs);
        let lowers = v < cap.0;
        if !lowers || !aabb_touches(volume, *c, *h) {
            continue;
        }
        if s.limit_casters {
            let r = h.length();
            let to_eye = s.eye - *c;
            let along = l.dot(to_eye).max(0.0);
            if (to_eye - l * along).length_squared() >= (r + MAX_SHADOW_DISTANCE).powi(2) {
                continue;
            }
        }
        cap = (v, Some(i));
    }
    cap
}

/// The buffers [`build_directional`] works in, kept across frames (cleared and refilled, never reallocated once
/// they have grown).
#[derive(Default)]
pub struct SunScratch {
    /// [`polytope_vertices`]' SoA working buffer.
    soa: Vec<f32>,
    /// The receiver body's planes: the camera frustum and the scene box.
    planes: Vec<Plane>,
    /// The body's vertices ([`shadow_volume`]).
    body: Vec<Vec3>,
    /// The body's planes extruded toward the sun, then the cap plane.
    volume: Vec<Plane>,
    /// The planes of `volume` before the cap.
    extruded: usize,
    /// The vertices of the capped volume.
    cut: Vec<Vec3>,
}

impl SunScratch {
    /// The planes of the last fit's caster volume (the receiver body extruded toward the sun, without the cap),
    /// inside where `n·p + d ≥ 0`: a point outside one of them shadows nothing in the body.
    pub fn volume(&self) -> &[Plane] {
        &self.volume[..self.extruded]
    }
}

/// Fills `sc.body` (the receiver body's vertices) and `sc.volume` (its extrusion toward the sun); `false` when the
/// body is empty.
pub fn shadow_volume(s: &ShadowScene, sc: &mut SunScratch) -> bool {
    let SunScratch {
        soa,
        planes,
        body,
        volume,
        extruded,
        ..
    } = sc;
    planes.clear();
    planes.extend(frustum_planes(s.frustum));
    if let Some((min, max)) = s.scene {
        planes.extend(box_planes(min, max));
    }
    polytope_vertices(planes, soa, body);
    if body.is_empty() {
        return false;
    }
    let inside = body.iter().copied().sum::<Vec3>() / body.len() as f32;
    extrude_toward_light(planes, s.light, inside, volume);
    *extruded = volume.len();
    true
}

/// The receiver body's points for the map fit, capped on the sun side: `Some(true)` when they are `sc.cut`,
/// `Some(false)` when they are `sc.body` (no cap), `None` when the body is empty.
fn receiver_points(s: &ShadowScene, sc: &mut SunScratch) -> Option<bool> {
    if !shadow_volume(s, sc) {
        return None;
    }
    let l = s.light;
    let (mut cap, _) = caster_cap(s, &sc.volume);
    if !cap.is_finite()
        && let Some((min, max)) = s.scene
    {
        cap = l.dot((min + max) * 0.5) - ((max - min) * 0.5).dot(l.abs());
    }
    if !cap.is_finite() {
        return Some(false);
    }
    // The extruded volume clipped at the cap plane (`L·p ≥ cap`): body
    // vertices above the highest caster's top go, the cut and the
    // extrusion's end on the cap plane come in.
    sc.volume.push(Plane { n: l, d: -cap });
    polytope_vertices(&sc.volume, &mut sc.soa, &mut sc.cut);
    Some(true)
}

/// `BuildShadowDirectional`: the D3D clip-from-world matrix of the sun map.
pub fn build_directional(s: &ShadowScene, sc: &mut SunScratch) -> Option<Mat4> {
    let capped = receiver_points(s, sc)?;
    lispsm(
        s.eye,
        s.view,
        s.light,
        if capped { &sc.cut } else { &sc.body },
    )
}

/// `shadow-csm`: the D3D clip-from-world matrix of one cascade, a `size`² map over `s`'s body (the slice's frustum).
#[cfg(feature = "shadow-csm")]
pub fn build_cascade(s: &ShadowScene, sc: &mut SunScratch, size: u32) -> Option<Mat4> {
    let capped = receiver_points(s, sc)?;
    ortho_snapped(s.light, if capped { &sc.cut } else { &sc.body }, size)
}

/// Clip matrix of an engine map in reverse Z (0 = far): the map fills its whole texture.
pub fn to_shadow_clip(m: Mat4) -> Mat4 {
    let r = m.transpose(); // rows
    Mat4::from_cols(r.x_axis, r.y_axis, r.w_axis - r.z_axis, r.w_axis).transpose()
}
