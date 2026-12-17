//! Projectile trails (`projectileWeaponTrail` → a `WeaponTrail` record):
//! a ribbon through the recent positions of two anchor points, textured with
//! `Texture` (additive `trailadditive.ssh`: texture × vertex colour),
//! coloured by `Red/Green/Blue/Alpha256`.
//!
//! Engine.dll `TrailEffect` (`Load`, `InternalUpdate`, `ScaleSegments`, `DecrementAlpha`,
//! `CleanSegmentList`, `RenderPass`):
//! - record defaults: `TextureRepeat`, `DragUVs` and `FadeAlpha` true,
//!   `MSFadeTime` 500, colours 0, `Texture` `System/Textures/White.tex`;
//! - a segment (both anchor positions, a texture u, colour and alpha) is
//!   added once the first anchor moved 0.05 m from the newest segment; its u
//!   is the newest one's plus that distance / `TextureDistance`;
//! - every update `TrailShrinkSpeed` pulls both edges of every segment toward
//!   their midpoint by the factor 1 − dt(s) × speed, and with `FadeAlpha`
//!   each alpha drops by dt / `MSFadeTime` (from `Alpha256`, clamped at 0);
//! - the oldest segments go once faded (alpha ≤ 0.0001), or without
//!   `FadeAlpha` once collapsed (edges ≤ 0.01 m apart); at most 500 are drawn;
//! - u: with `DragUVs` or without `TextureRepeat` it is the distance from
//!   the head / `TextureDistance` (without `TextureRepeat` the ribbon turns
//!   transparent past u ≈ 1); otherwise each segment keeps its stored u.
//!
//! The anchors are the projectile mesh's `Anchor1`/`Anchor2` attach points
//! (`Anchor3`/`Anchor4` for a second trail): `ProjectileBase::CountWeaponTrails`
//! (Game.dll) makes no trail without `Anchor1`, `WeaponTrail::GetAnchorPoints`
//! (Engine.dll) reads them every update ([`Trail::with_anchors`]). PORT: a trail
//! created without anchors falls back to a camera-facing ribbon `width` wide
//! through the owner's position.
//!
//! `TrailEffect::StartFade` sets the fade flag (`TrailEffect.fading`), `Liberate` stops new segments
//! (`TrailEffect.liberated`): gameplay asks for both with `StopEmitting` on the trail entity. A let-go trail
//! destroys itself once it has fewer than two segments (`TrailEffect::UpdateSelf`). Any other trail is an attached
//! entity of its owner (`ProjectileBase::SwitchWeaponTrail`) and `ObjectManager::DestroyObjectEx` destroys it with
//! the owner, segments and all, without a fade ([`ended`]). `StartPulse` starts the alpha pulse
//! (`pulseAlphaMin` / `…Max` / `…CycleTime`, `PulseAlpha` in the update).
//!
//! Weapon trails (`Weapon::SwitchWeaponTrail`, Game.dll): the
//! weapon record's `weaponTrail` (or its weapon enchantment's), attached to
//! the weapon with its mesh's `Anchor1`/`Anchor2`; it adds segments only
//! between `Start` and `Stop` ([`Trail::start`]).
use crate::prelude::*;
use anvil_platform::collections::Deque;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::mesh::Indices;
use gd_formats::msh::Mesh as Msh;
use gd_formats::sym::Sym;

pub struct TrailsPlugin;

impl Plugin for TrailsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, dress_trails).add_systems(
            PostUpdate,
            update_trails
                .after(TransformSystems::Propagate)
                .after(crate::character::CharacterRenderStage::Pose),
        );
    }
}

const MAX_SEGMENTS: usize = 500;

#[derive(Clone, Copy)]
struct Segment {
    upper: Vec3,
    lower: Vec3,
    u: f32,
    alpha: f32,
}

pub struct Trail {
    pub owner: Entity,
    pub record: Sym,
    pub width: f32,
    pub anchors: Option<(Vec3, Vec3)>,
    /// Attach point names on the owner character's posed body, used instead of `anchors` (a character's unarmed
    /// trail).
    pub points: Option<(&'static str, &'static str)>,
    resolved: Option<ResolvedPoints>,
    active: bool,
    segments: Deque<Segment>,
    state: Option<TrailState>,
}
impl anvil_ecs::component::Component for Trail {
    fn register_required_components(
        _requiree: anvil_ecs::component::ComponentId,
        r: &mut anvil_ecs::component::RequiredComponentsRegistrator,
    ) {
        r.register_required::<Visibility>(<Visibility as ::core::default::Default>::default);
    }
}

/// A trail's [`Trail::points`] as indices into the attach points of the body mesh they were resolved on;
/// re-read (by name) when a form swap replaces the mesh.
struct ResolvedPoints {
    body: AssetId<Msh>,
    a: Option<usize>,
    b: Option<usize>,
}

/// A `WeaponTrail` record's values, read once per record ([`TrailInfo::of`]).
#[derive(Clone, Copy)]
struct TrailInfo {
    texture: Sym,
    /// `trailcombine.ssh` (plain alpha blending) rather than `trailadditive.ssh`.
    combine: bool,
    fade: f32,
    fade_alpha: bool,
    drag_uvs: bool,
    repeat: bool,
    distance: f32,
    shrink: f32,
    color: [f32; 4],
    pulse: [f32; 3],
}

impl TrailInfo {
    fn of(rec: &gd_formats::arz::Record) -> gd_formats::arz::Derived<'_, Self> {
        static BAKED: gd_formats::arz::Side<TrailInfo> = gd_formats::arz::Side::new();
        BAKED.get_or_fresh(rec, || {
            let c = |k: &str| rec.i32(k).unwrap_or(0) as f32 / 255.0;
            let flag = |k: &str| rec.get(k).is_none() || rec.bool(k);
            Self {
                texture: Sym::new(rec.str("Texture").unwrap_or("System/Textures/White.tex")),
                // `Shader`: `trailadditive.ssh` (source alpha, destination ONE) or `trailcombine.ssh` (plain alpha
                // blending); the programs are identical.
                combine: rec
                    .str("Shader")
                    .or(rec.str("shader"))
                    .is_some_and(|s| s.to_ascii_lowercase().contains("trailcombine")),
                fade: rec.i32("MSFadeTime").unwrap_or(500).max(1) as f32 / 1000.0,
                fade_alpha: flag("FadeAlpha"),
                drag_uvs: flag("DragUVs"),
                repeat: flag("TextureRepeat"),
                distance: rec.f32("TextureDistance").unwrap_or(0.0).max(0.01),
                shrink: rec.f32("TrailShrinkSpeed").unwrap_or(0.0),
                color: [c("Red256"), c("Green256"), c("Blue256"), c("Alpha256")],
                pulse: [
                    rec.f32("pulseAlphaMin").unwrap_or(0.0),
                    rec.f32("pulseAlphaMax").unwrap_or(0.0),
                    (rec.f32("pulseAlphaCycleTime").unwrap_or(0.0) * 1000.0) as i32 as f32 / 1000.0,
                ],
            }
        })
    }
}

struct TrailState {
    /// Made once the ribbon first has 2+ segments (an empty `Mesh` asset makes the allocator warn every frame); the
    /// entity is hidden while fewer than 2 are left.
    mesh: Option<Handle<Mesh>>,
    cap: usize,
    /// Indices of the mesh written non-degenerate last frame (the mesh is zero past them).
    live: usize,
    fade: f32,
    fade_alpha: bool,
    drag_uvs: bool,
    repeat: bool,
    distance: f32,
    shrink: f32,
    color: [f32; 4],
    combine: bool,
    pulse: [f32; 3],
    /// A running pulse (`StartPulse`): (time left in the cycle, the cycle runs backwards).
    pulsing: Option<(f32, bool)>,
}

#[derive(Default)]
struct TrailScratch {
    pos: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    col: Vec<[f32; 4]>,
    idx: Vec<u32>,
}

impl Trail {
    pub fn new(owner: Entity, record: Sym, width: f32) -> Self {
        Self {
            owner,
            record,
            width,
            anchors: None,
            points: None,
            resolved: None,
            active: true,
            segments: Deque::new(),
            state: None,
        }
    }
    /// Starts adding segments again. `TrailEffect::Start` only sets `TrailEffect.emitting`: the previous swing's
    /// segments stay, still fading, and the new ribbon joins on to them.
    pub fn start(&mut self) {
        self.active = true;
    }
    pub fn stop(&mut self) {
        self.active = false;
    }
    pub fn has_segments(&self) -> bool {
        !self.segments.is_empty()
    }
    pub fn stopped(mut self) -> Self {
        self.active = false;
        self
    }
    pub fn with_anchors(mut self, anchors: (Vec3, Vec3)) -> Self {
        self.anchors = Some(anchors);
        self
    }
    /// Attach points of the owner character's posed body as the ribbon's edges (`WeaponTrail::GetAnchorPoints`
    /// reads the actor's attach point coords every update).
    pub fn with_points(
        mut self,
        meshes: &Assets<Msh>,
        body: &Handle<Msh>,
        a: &'static str,
        b: &'static str,
    ) -> Self {
        let mesh = gd_game_core::character::mesh_of(meshes, body);
        self.resolved = Some(ResolvedPoints {
            body: body.id(),
            a: mesh.attach_index(a),
            b: mesh.attach_index(b),
        });
        self.points = Some((a, b));
        self
    }
}

/// Whether the trail's entity goes (module doc): a let-go one (`StopEmitting`) once fewer than two segments are left,
/// any other one together with its owner.
fn ended(owner_alive: bool, let_go: bool, segments: usize) -> bool {
    if let_go { segments < 2 } else { !owner_alive }
}

fn update_trails(
    mut commands: Commands,
    time: Res<Time>,
    mut trails: Query<(
        Entity,
        &mut Trail,
        &mut Visibility,
        Has<gd_game_core::visuals::StopEmitting>,
        Has<gd_game_core::visuals::StartPulse>,
    )>,
    owners: Query<&GlobalTransform>,
    chars: Query<(
        &gd_game_core::character::Character,
        &gd_game_core::character::CharPose,
    )>,
    cams: Query<&GlobalTransform, With<gd_game_core::camera::GameCamera>>,
    mut assets: crate::character::CharAssets,
    mut scratch: Local<TrailScratch>,
) {
    let dt = time.delta_secs();
    let cam = cams.iter().next().map(|c| c.translation());
    for (e, mut t, mut vis, stopped, pulse) in &mut trails {
        let t = &mut *t;
        if t.state.is_none() {
            let Some(rec) = assets.data.db.get_sym(t.record) else {
                commands.entity(e).try_despawn();
                continue;
            };
            let info = TrailInfo::of(rec);
            let mat = crate::beams::ribbon_material(info.texture, !info.combine, &mut assets);
            commands.entity(e).insert((
                MeshMaterial3d(mat),
                crate::gfx::weather_ribbon::Ribbon,
                Transform::IDENTITY,
                GlobalTransform::IDENTITY,
                anvil_scene::light::NotShadowCaster,
                anvil_scene::visibility::NoFrustumCulling,
            ));
            t.state = Some(TrailState {
                mesh: None,
                cap: 0,
                live: 0,
                fade: info.fade,
                fade_alpha: info.fade_alpha,
                drag_uvs: info.drag_uvs,
                repeat: info.repeat,
                distance: info.distance,
                shrink: info.shrink,
                color: info.color,
                combine: info.combine,
                pulse: info.pulse,
                pulsing: None,
            });
        }
        // `StopEmitting` (`TrailEffect::StartFade` + `Liberate`): no more segments, and the ones there fade whatever
        // `FadeAlpha` says.
        if stopped {
            t.active = false;
            if let Some(s) = &mut t.state {
                s.fade_alpha = true;
            }
        }
        // `StartPulse` (once): the cycle timer full, running forwards.
        if pulse
            && let Some(s) = &mut t.state
            && s.pulsing.is_none()
        {
            s.pulsing = Some((s.pulse[2], false));
        }
        let Some(s) = &t.state else { continue };
        if s.shrink > 0.0 {
            let f = (1.0 - dt * s.shrink).max(0.0);
            for g in t.segments.iter_mut() {
                let mid = (g.upper + g.lower) * 0.5;
                g.upper = mid + (g.upper - mid) * f;
                g.lower = mid + (g.lower - mid) * f;
            }
        }
        if s.fade_alpha {
            let d = dt / s.fade;
            for g in t.segments.iter_mut() {
                g.alpha = (g.alpha - d).max(0.0);
            }
        }
        // `TrailEffect::PulseAlpha`, after `DecrementAlpha`, while not fading: the
        // cycle counts down; every segment's alpha = min + (max − min) × left / cycle (clamped 0..1; 1 − that
        // on a backwards cycle), ≥ 0; at 0 the cycle restarts the other way.
        let fading = s.fade_alpha;
        if let Some(st) = t.state.as_mut()
            && !fading
            && let Some((left, back)) = st.pulsing.as_mut()
        {
            *left -= dt;
            let cycle = st.pulse[2];
            let k = if cycle > 0.0 {
                (*left / cycle).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let k = if *back { 1.0 - k } else { k };
            let a = (st.pulse[0] + (st.pulse[1] - st.pulse[0]) * k).max(0.0);
            for g in t.segments.iter_mut() {
                g.alpha = a;
            }
            if *left <= 0.0 {
                *left = cycle;
                *back = !*back;
            }
        }
        let Some(s) = &t.state else { continue };
        while t.segments.back().is_some_and(|g| {
            if s.fade_alpha {
                g.alpha <= 0.0001
            } else {
                g.upper.distance(g.lower) <= 0.01
            }
        }) {
            t.segments.pop_back();
        }
        let owner = owners.get(t.owner);
        if ended(owner.is_ok(), stopped, t.segments.len()) {
            commands.entity(e).try_despawn();
            continue;
        }
        match owner {
            Ok(_) if !t.active => {}
            Ok(g) => 'add: {
                let posed = t.points.and_then(|(a, b)| {
                    let (c, pose) = chars.get(t.owner).ok()?;
                    let body = c.mesh(&assets.msh);
                    if t.resolved.as_ref().is_none_or(|r| r.body != c.body.id()) {
                        t.resolved = Some(ResolvedPoints {
                            body: c.body.id(),
                            a: body.attach_index(a),
                            b: body.attach_index(b),
                        });
                    }
                    let r = t.resolved.as_ref()?;
                    let abs = pose.posed(body);
                    let upper = Vec3::from(body.attach[r.a?].coords_in(abs).origin);
                    let lower = r.b.map_or(Vec3::ZERO, |i| {
                        Vec3::from(body.attach[i].coords_in(abs).origin)
                    });
                    Some((upper, lower))
                });
                let (upper, lower) = match posed.or(t.anchors) {
                    Some((a, b)) => (g.transform_point(a), g.transform_point(b)),
                    None if t.points.is_some() => break 'add,
                    None => {
                        let head = g.translation();
                        let dir = t.segments.front().map_or(Vec3::X, |p| {
                            (head - (p.upper + p.lower) * 0.5).normalize_or(Vec3::X)
                        });
                        let view = cam.map_or(Vec3::Y, |c| (c - head).normalize_or(Vec3::Y));
                        let side = dir.cross(view).normalize_or(Vec3::Z) * (0.5 * t.width);
                        (head + side, head - side)
                    }
                };
                let moved = t.segments.front().map(|p| p.upper.distance(upper));
                if moved.is_none_or(|m| m >= 0.05) && t.segments.len() < MAX_SEGMENTS {
                    let u = t
                        .segments
                        .front()
                        .map_or(0.0, |p| p.u + moved.unwrap_or(0.0) / s.distance);
                    t.segments.push_front(Segment {
                        upper,
                        lower,
                        u,
                        alpha: s.color[3],
                    });
                }
            }
            Err(_) => {}
        }
        if t.segments.len() < 2 {
            vis.set_if_neq(Visibility::Hidden);
            continue;
        }
        vis.set_if_neq(Visibility::Inherited);
        let n = t.segments.len();
        let cap = {
            let st = t.state.as_mut().unwrap();
            if st.mesh.is_none() || st.cap < n {
                let cap = n.next_power_of_two().max(8);
                let m = Mesh {
                    positions: vec![[0.0; 3]; cap * 2],
                    normals: vec![[0.0, 1.0, 0.0]; cap * 2],
                    uv0: vec![[0.0; 2]; cap * 2],
                    colors: vec![[0.0; 4]; cap * 2],
                    indices: Indices::U32(vec![0; cap * 6]),
                    ..Mesh::new()
                };
                let h = assets.meshes.add(m);
                commands.entity(e).insert(Mesh3d(h.clone()));
                st.mesh = Some(h);
                st.cap = cap;
                st.live = 0;
            }
            st.cap
        };
        let s = t.state.as_ref().unwrap();
        let live = s.live;
        let scratch = &mut *scratch;
        scratch.pos.clear();
        scratch.uv.clear();
        scratch.col.clear();
        scratch.idx.clear();
        let (mut u_acc, mut step) = (0.0, 0.0);
        for i in 0..n {
            let g = t.segments[i];
            scratch.pos.push(g.upper.to_array());
            scratch.pos.push(g.lower.to_array());
            let dragged = s.drag_uvs || !s.repeat;
            let alpha = if s.repeat || u_acc + step <= 0.99 {
                g.alpha
            } else {
                0.0
            };
            let u = if dragged { u_acc } else { g.u };
            if dragged && i + 1 < n {
                step = g.upper.distance(t.segments[i + 1].upper) / s.distance;
                u_acc += step;
            }
            scratch.uv.push([u, 0.0]);
            scratch.uv.push([u, 1.0]);
            // Additive: fading = darkening the colour; combine (alpha blend): fading = the vertex alpha.
            let c = if s.combine {
                [s.color[0], s.color[1], s.color[2], alpha]
            } else {
                [
                    s.color[0] * alpha,
                    s.color[1] * alpha,
                    s.color[2] * alpha,
                    1.0,
                ]
            };
            scratch.col.push(c);
            scratch.col.push(c);
        }
        for i in 0..(n - 1) as u32 {
            let a = i * 2;
            scratch
                .idx
                .extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
        }
        // Only the live prefix is written. The indices past it are degenerate (zeroed where last frame's were live),
        // so the stale uv / colour there is never read; the unused positions keep the last position so the AABB
        // stays on the ribbon.
        let last = scratch.pos[n * 2 - 1];
        if let Some(mesh) = assets.meshes.get_mut(s.mesh.as_ref().unwrap()) {
            mesh.positions[..n * 2].copy_from_slice(&scratch.pos);
            mesh.positions[n * 2..cap * 2].fill(last);
            mesh.uv0[..n * 2].copy_from_slice(&scratch.uv);
            mesh.colors[..n * 2].copy_from_slice(&scratch.col);
            if let Indices::U32(a) = &mut mesh.indices {
                a[..scratch.idx.len()].copy_from_slice(&scratch.idx);
                if live > scratch.idx.len() {
                    a[scratch.idx.len()..live].fill(0);
                }
            }
            t.state.as_mut().unwrap().live = scratch.idx.len();
        }
    }
}

fn dress_trails(
    mut commands: Commands,
    new: Query<
        (Entity, &gd_game_core::visuals::TrailRequest),
        Added<gd_game_core::visuals::TrailRequest>,
    >,
) {
    for (e, r) in &new {
        let mut t = Trail::new(r.owner, r.record, r.width);
        if let Some(a) = r.anchors {
            t = t.with_anchors(a);
        }
        commands
            .entity(e)
            .put(t)
            .try_strip::<gd_game_core::visuals::TrailRequest>();
    }
}
