//! The ribbons of a channelled beam skill (`Skill_AttackSpellBeam`: Aether Ray), and of reflect links and tethers: a
//! `LineEffect2` record's entity ([`draw_links`]).
//!
//! Engine.dll `LineEffect2` (`Load`, `Generate`, `UpdateSelf`, `RenderPass`) and Game.dll
//! `Skill_AttackSpellBeam::UpdateBeams`:
//! a camera-facing ribbon `lineWidth` wide along a 4-point polyline from the start to the end (`P1` and `P2` a tenth
//! of the length, at most `fadeDistance`, in from the ends); texture v = the path length / `textureLength` + a
//! scroll that moves `-textureSpeed` repeats per second; vertex alpha `endAlpha` at both ends and 1 inside; the blend
//! is the record's shader (`trailcombine` alpha blend, else additive). The rays themselves (the node's life, the
//! `beamNumber` / `beamAngle` fan, the emit point, each ray's direction and length) are
//! `gd_game_core::casting::SpellBeams`'; each ray is its own `LineEffect2` with its own end (`endEffect`, while the ray is
//! at its end) and ground (`groundEffect`, while it meets a surface) effects at its far end, the start effect
//! (`startEffect`, one per node) at `emit + heading * retract` until the stop; each is removed when stopped
//! (`ActivateNow`, `Update`, `PlaceEffects`, `StartEndEffects`, `DestroyBeams`). The beam, start and end names are the
//! node's (`BeamNode::effects`: a modifier's `fxChanges` replaces them). Each node's drawing and each link ribbon is an
//! entity [`VisualOf`] its caster.
use crate::gfx::weather_ribbon::RibbonMaterial;
use crate::model::BodyPoint;
use crate::prelude::*;
use anvil_scene::mesh::Indices;
use gd_formats::sym::Sym;
use gd_game_core::casting::{BeamNode, SpellBeams};
use gd_game_core::visuals::EffectSpec;

pub struct BeamsPlugin;

impl Plugin for BeamsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (draw_beams, draw_links)
                .after(TransformSystems::Propagate)
                .before(crate::fx::FxSystems),
        );
    }
}

/// A beam visual's gameplay owner. The relationship is removed when the owner despawns, so a visual without it is
/// an orphan and its system drops it (stopping its effects first, which `linked_spawn` would not).
#[derive(Component)]
#[relationship(relationship_target = Visuals)]
pub(crate) struct VisualOf(pub(crate) Entity);

#[derive(Component)]
#[relationship_target(relationship = VisualOf)]
pub(crate) struct Visuals(Vec<Entity>);

struct Ray {
    entity: Entity,
    mesh: Option<Handle<Mesh>>,
    end_fx: Option<Entity>,
    ground_fx: Option<Entity>,
}

/// The drawing of one beam node ([`gd_game_core::casting::BeamNode`]) on its own root entity: its rays (children) and
/// start effect.
#[derive(Component)]
struct Drawn {
    id: u64,
    rays: Vec<Ray>,
    start_fx: Option<Entity>,
    stopped: bool,
    scroll: f32,
    ribbon: Ribbon,
    /// The skill's `groundEffect` and the node's `endEffect`.
    ground: Option<Sym>,
    end: Option<Sym>,
}

#[derive(Clone, Copy)]
struct Ribbon {
    width: f32,
    tex_len: f32,
    end_alpha: f32,
    fade: f32,
    color: [f32; 3],
    speed: f32,
}

/// A `LineEffect2` record's ribbon, texture and blend, read once per record ([`RibbonInfo::of`]).
struct RibbonInfo {
    ribbon: Ribbon,
    texture: Sym,
    additive: bool,
}

impl RibbonInfo {
    fn of(beam: &gd_formats::arz::Record) -> gd_formats::arz::Derived<'_, Self> {
        static BAKED: gd_formats::arz::Side<RibbonInfo> = gd_formats::arz::Side::new();
        BAKED.get_or_fresh(beam, || {
            let (texture, additive) = ribbon_look(beam);
            Self {
                ribbon: Ribbon::of(beam),
                texture,
                additive,
            }
        })
    }
}

/// A skill record's `groundEffect` ([`GroundInfo::of`]).
struct GroundInfo(Option<Sym>);

impl GroundInfo {
    fn of(skill: &gd_formats::arz::Record) -> gd_formats::arz::Derived<'_, Self> {
        static BAKED: gd_formats::arz::Side<GroundInfo> = gd_formats::arz::Side::new();
        BAKED.get_or_fresh(skill, || Self(skill.str("groundEffect").map(Sym::new)))
    }
}

impl Ribbon {
    fn of(beam: &gd_formats::arz::Record) -> Self {
        Ribbon {
            width: beam.f32("lineWidth").unwrap_or(1.0),
            tex_len: beam.f32("textureLength").unwrap_or(5.0).max(0.01),
            end_alpha: beam.f32("endAlpha").unwrap_or(0.0),
            fade: beam.f32("fadeDistance").unwrap_or(0.0),
            color: [
                beam.f32("color.r").unwrap_or(1.0),
                beam.f32("color.g").unwrap_or(1.0),
                beam.f32("color.b").unwrap_or(1.0),
            ],
            speed: beam.f32("textureSpeed").unwrap_or(1.0),
        }
    }

    /// `LineEffect2::UpdateSelf`: the scroll slides the texture from the start to the end.
    fn scroll(&self, scroll: &mut f32, dt: f32) {
        *scroll -= dt * self.speed;
        if *scroll <= -1.0 {
            *scroll += 1.0;
        }
    }
}

fn start_effect(commands: &mut Commands, record: Option<Sym>, at: Vec3) -> Option<Entity> {
    let r = record?;
    gd_game_core::visuals::notify(commands, r.as_str());
    let mut spec = EffectSpec::record(r);
    spec.despawn_when_complete = true;
    Some(commands.spawn((spec, Transform::from_translation(at))).id())
}

/// `EffectEntity::StopEmitting` + `SetSelfRemove(true)`.
fn stop_effect(commands: &mut Commands, e: &mut Option<Entity>) {
    if let Some(e) = e.take() {
        commands
            .entity(e)
            .try_put(gd_game_core::visuals::StopEmitting);
    }
}

fn place(
    fx: &mut Query<(&mut Transform, &mut GlobalTransform), FxOnly>,
    e: Option<Entity>,
    at: Vec3,
) {
    if let Some((mut tf, mut gt)) = e.and_then(|e| fx.get_mut(e).ok()) {
        tf.translation = at;
        // After Propagate: write the global frame too so the effect follows this frame's pose.
        *gt = GlobalTransform::from_translation(at);
    }
}

type FxOnly = (
    Without<gd_game_core::character::Character>,
    Without<gd_game_core::camera::GameCamera>,
);

const RIBBON_IDX: [u32; 18] = [0, 1, 2, 1, 3, 2, 2, 3, 4, 3, 5, 4, 4, 5, 6, 5, 7, 6];

fn spawn_ribbon(commands: &mut Commands, mat: Handle<RibbonMaterial>) -> Entity {
    commands
        .spawn((
            MeshMaterial3d(mat),
            crate::gfx::weather_ribbon::Ribbon,
            Transform::IDENTITY,
            Visibility::default(),
            anvil_scene::light::NotShadowCaster,
            anvil_scene::visibility::NoFrustumCulling,
        ))
        .id()
}

/// Sets a ribbon entity's mesh: a persistent 8-vertex mesh made on first use, then rewritten in place.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn set_ribbon(
    commands: &mut Commands,
    assets: &mut crate::character::CharAssets,
    entity: Entity,
    slot: &mut Option<Handle<Mesh>>,
    emit: Vec3,
    dir: Vec3,
    len: f32,
    scroll: f32,
    ribbon: &Ribbon,
    fwd: Vec3,
) {
    let (pos, uv, col) = ribbon_data(emit, dir, len, scroll, ribbon, fwd);
    match slot {
        Some(h) => {
            if let Some(mesh) = assets.meshes.get_mut(&*h) {
                mesh.positions.copy_from_slice(&pos);
                mesh.uv0.copy_from_slice(&uv);
                mesh.colors.copy_from_slice(&col);
            }
        }
        None => {
            let m = Mesh {
                positions: pos.to_vec(),
                normals: vec![[0.0, 1.0, 0.0]; 8],
                uv0: uv.to_vec(),
                colors: col.to_vec(),
                indices: Indices::U32(RIBBON_IDX.to_vec()),
                ..Mesh::new()
            };
            let h = assets.meshes.add(m);
            commands.entity(entity).try_insert(Mesh3d(h.clone()));
            *slot = Some(h);
        }
    }
}

/// `ActivateNow` .. `DestroyBeams`: every node of every caster's [`SpellBeams`] drawn; a node gone (retracted, or
/// its caster gone) stops its effects and its drawing goes.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn draw_beams(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<gd_game_core::data::GameData>,
    cams: Query<&GlobalTransform, With<gd_game_core::camera::GameCamera>>,
    casters: Query<(Entity, &SpellBeams, Option<&Visuals>)>,
    mut fx: Query<(&mut Transform, &mut GlobalTransform), FxOnly>,
    mut drawn: Query<(Entity, &mut Drawn, Option<&VisualOf>)>,
    mut assets: crate::character::CharAssets,
) {
    let dt = time.delta_secs();
    let cam_fwd = cams.iter().next().map(|c| c.forward().as_vec3());
    for (root, mut d, owner) in &mut drawn {
        let node = owner
            .and_then(|o| casters.get(o.0).ok())
            .and_then(|(_, b, _)| b.0.iter().find(|n| n.id == d.id));
        match (node, cam_fwd) {
            (Some(node), Some(fwd)) => {
                update_node(&mut commands, &mut assets, &mut fx, &mut d, node, dt, fwd)
            }
            (Some(_), None) => {}
            (None, _) => {
                stop_effect(&mut commands, &mut d.start_fx);
                for r in &mut d.rays {
                    stop_effect(&mut commands, &mut r.end_fx);
                    stop_effect(&mut commands, &mut r.ground_fx);
                }
                commands.entity(root).despawn();
            }
        }
    }
    let Some(fwd) = cam_fwd else {
        return;
    };
    for (owner, beams, visuals) in &casters {
        for node in &beams.0 {
            let shown = visuals.is_some_and(|v| {
                v.0.iter()
                    .any(|e| drawn.get(*e).is_ok_and(|(_, d, _)| d.id == node.id))
            });
            if shown {
                continue;
            }
            let [beam_name, start_name, end_name] = node.effects;
            let (Some(rec), Some(beam)) = (
                data.db.get_sym(node.skill),
                beam_name.and_then(|b| data.db.get_sym(b)),
            ) else {
                continue;
            };
            // `ActivateNow` / `PlaceEffects`: the node's ribbons and its start effect at the emit point.
            let look = RibbonInfo::of(beam);
            if !assets.textures.ready(&data, look.texture) {
                continue;
            }
            let mat = ribbon_material(look.texture, look.additive, &mut assets);
            let root = commands
                .spawn((Transform::IDENTITY, Visibility::default()))
                .id();
            let mut d = Drawn {
                id: node.id,
                rays: (0..node.dirs.len())
                    .map(|_| Ray {
                        entity: {
                            let e = spawn_ribbon(&mut commands, mat.clone());
                            commands.entity(e).insert(ChildOf(root));
                            e
                        },
                        mesh: None,
                        end_fx: None,
                        ground_fx: None,
                    })
                    .collect(),
                start_fx: start_effect(&mut commands, start_name, node.emit),
                stopped: false,
                scroll: 0.0,
                ribbon: look.ribbon,
                ground: GroundInfo::of(rec).0,
                end: end_name,
            };
            update_node(&mut commands, &mut assets, &mut fx, &mut d, node, dt, fwd);
            commands.entity(root).insert((d, VisualOf(owner)));
        }
    }
}

fn update_node(
    commands: &mut Commands,
    assets: &mut crate::character::CharAssets,
    fx: &mut Query<(&mut Transform, &mut GlobalTransform), FxOnly>,
    d: &mut Drawn,
    node: &BeamNode,
    dt: f32,
    fwd: Vec3,
) {
    let start = node.emit + node.heading * node.beam.retract;
    if node.beam.stopped() && !d.stopped {
        d.stopped = true;
        stop_effect(commands, &mut d.start_fx);
    }
    place(fx, d.start_fx, start);
    let Drawn {
        rays,
        scroll,
        ribbon,
        ground,
        end,
        ..
    } = d;
    ribbon.scroll(scroll, dt);
    for (k, ray) in rays.iter_mut().enumerate() {
        let (a, b) = node.segment(k);
        if node.beam.shown() {
            // `StartEndEffects`: the end effect while the ray is at its end, the ground one while it meets a
            // surface.
            if node.beam.end_on[k] && ray.end_fx.is_none() {
                ray.end_fx = start_effect(commands, *end, b);
            } else if !node.beam.end_on[k] {
                stop_effect(commands, &mut ray.end_fx);
            }
            if node.surface[k] && ray.ground_fx.is_none() {
                ray.ground_fx = start_effect(commands, *ground, b);
            } else if !node.surface[k] {
                stop_effect(commands, &mut ray.ground_fx);
            }
            place(fx, ray.end_fx, b);
            place(fx, ray.ground_fx, b);
        }
        let len = node.beam.lens[k] - node.beam.retract;
        if !node.beam.shown() || len <= 0.1 {
            if ray.mesh.take().is_some() {
                commands.entity(ray.entity).try_strip::<Mesh3d>();
            }
            continue;
        }
        set_ribbon(
            commands,
            assets,
            ray.entity,
            &mut ray.mesh,
            a,
            node.dirs[k],
            len,
            *scroll,
            ribbon,
            fwd,
        );
    }
}

/// A `LineEffect2` / `ChaosBeam` record's ribbon texture and whether it blends additively (`trailcombine` is alpha
/// blended).
pub(crate) fn ribbon_look(beam: &gd_formats::arz::Record) -> (Sym, bool) {
    let texture = beam
        .str("texture")
        .or(beam.str("Texture"))
        .unwrap_or("FX/Textures/beam.tex");
    let combine = beam
        .str("shader")
        .or(beam.str("Shader"))
        .is_some_and(|s| s.to_ascii_lowercase().contains("trailcombine"));
    (Sym::new(texture), !combine)
}

/// The shared ribbon material of `texture` ([`crate::textures::Textures::ribbon_material`]).
pub(crate) fn ribbon_material(
    texture: Sym,
    additive: bool,
    assets: &mut crate::character::CharAssets,
) -> Handle<RibbonMaterial> {
    assets.textures.ribbon_material(
        &assets.data,
        texture,
        additive,
        &mut assets.images,
        &mut assets.materials,
    )
}

/// `LineEffect2::Generate` + `RenderPass`: the ribbon's vertex data (8 vertices)
/// from `emit` along `dir` for `len` metres.
fn ribbon_data(
    emit: Vec3,
    dir: Vec3,
    len: f32,
    scroll: f32,
    r: &Ribbon,
    fwd: Vec3,
) -> ([[f32; 3]; 8], [[f32; 2]; 8], [[f32; 4]; 8]) {
    // `Generate`: P0 = start, P1 / P2 = `f` in from the ends, P3 = end.
    let f = (len * 0.1).min(r.fade);
    let pts = [0.0, f, len - f, len];
    let side = dir.cross(fwd).normalize_or(Vec3::X) * r.width * 0.5;
    let col = r.color;
    let mut pos = [[0.0; 3]; 8];
    let mut uv = [[0.0; 2]; 8];
    let mut colors = [[0.0; 4]; 8];
    for (i, d) in pts.iter().enumerate() {
        let p = emit + dir * *d;
        let a = if i == 0 || i == 3 { r.end_alpha } else { 1.0 };
        let v = *d / r.tex_len + scroll;
        pos[i * 2] = (p + side).to_array();
        pos[i * 2 + 1] = (p - side).to_array();
        uv[i * 2] = [1.0, v];
        uv[i * 2 + 1] = [0.0, v];
        colors[i * 2] = [col[0], col[1], col[2], a];
        colors[i * 2 + 1] = [col[0], col[1], col[2], a];
    }
    (pos, uv, colors)
}

#[derive(Component)]
struct LinkRibbon {
    target: Entity,
    tether: bool,
    mesh: Option<Handle<Mesh>>,
    scroll: f32,
    ribbon: Ribbon,
    /// The skill's `emitPointName` (default `FXCentered`) on the caster's and the target's bodies, and its `endEffect`.
    emit: [BodyPoint; 2],
    end_effect: Option<Sym>,
    start_fx: Option<Entity>,
    end_fx: Option<Entity>,
}

/// Reflect-link and tether ribbons (`Skill_AttackSpellReflectLink::Update`, `SkillSecondary_Tether::Update`):
/// a `LineEffect2` (`linkName` / `tetherName`) from the caster's `emitPointName` (default `FXCentered`) to the same
/// point of the linked character, re-read every frame on the posed bodies. The start effect (`startEffect`) emits at
/// the caster's point from the link's start; the ribbon shows after the delay (`linkDelay` for the main player,
/// `tetherDelay`) with the end effect (`endEffect`) at the target's point; when the link ends both effects stop and
/// the ribbon goes.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn draw_links(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<gd_game_core::data::GameData>,
    cams: Query<&GlobalTransform, With<gd_game_core::camera::GameCamera>>,
    // Only entities that can carry a link: an unfiltered all-optional query walks every entity in the
    // world every frame (decoration, UI, FX included).
    casters: Query<
        (
            Entity,
            Option<&gd_game_core::reflect_link::ReflectLinks>,
            Option<&gd_game_core::secondary::Tethers>,
            Option<&Visuals>,
        ),
        Or<(
            With<gd_game_core::reflect_link::ReflectLinks>,
            With<gd_game_core::secondary::Tethers>,
            With<Visuals>,
        )>,
    >,
    mut ribbons: Query<(Entity, &mut LinkRibbon, Option<&VisualOf>)>,
    // The link's end points read `GlobalTransform`, the effects at them write it: one after the other.
    mut pf: ParamSet<(
        Query<(
            &GlobalTransform,
            Option<(
                &gd_game_core::character::Character,
                &gd_game_core::character::CharPose,
            )>,
        )>,
        Query<(&mut Transform, &mut GlobalTransform), FxOnly>,
    )>,
    mut assets: crate::character::CharAssets,
) {
    let fwd = cams.iter().next().map(|c| c.forward().as_vec3());
    let dt = time.delta_secs();
    // `Actor::GetAttachPointCoords`: the point on the posed body, every frame.
    fn ends(
        points: &Query<(
            &GlobalTransform,
            Option<(
                &gd_game_core::character::Character,
                &gd_game_core::character::CharPose,
            )>,
        )>,
        meshes: &anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
        emit: &mut [BodyPoint; 2],
        a: Entity,
        b: Entity,
    ) -> Option<(Vec3, Vec3)> {
        let [from, to] = emit;
        let point = |at: &mut BodyPoint, e: Entity| -> Option<Vec3> {
            let (gt, ch) = points.get(e).ok()?;
            let local = ch
                .and_then(|(c, p)| at.posed(c, p, meshes))
                .unwrap_or(Vec3::Y);
            Some(gt.transform_point(local))
        };
        Some((point(from, a)?, point(to, b)?))
    }
    // The link's skill and whether its ribbon shows (`linkDelay` / `tetherDelay` passed).
    let link = |caster: Entity, target: Entity, tether: bool| -> Option<(Sym, bool)> {
        let (_, links, tethers, _) = casters.get(caster).ok()?;
        if tether {
            let t = tethers?.0.iter().find(|t| t.target == target)?;
            Some((t.skill, t.delay <= 0.0))
        } else {
            let l = links?.0.iter().find(|l| l.target == target)?;
            Some((l.skill, l.shown()))
        }
    };
    for (e, mut r, owner) in &mut ribbons {
        let Some((caster, shown)) =
            owner.and_then(|o| link(o.0, r.target, r.tether).map(|(_, s)| (o.0, s)))
        else {
            stop_effect(&mut commands, &mut r.start_fx);
            stop_effect(&mut commands, &mut r.end_fx);
            commands.entity(e).despawn();
            continue;
        };
        let target = r.target;
        let (Some(fwd), Some((a, b))) = (
            fwd,
            ends(&pf.p0(), &assets.msh, &mut r.emit, caster, target),
        ) else {
            continue;
        };
        update_link(
            &mut commands,
            &mut assets,
            &mut pf.p1(),
            e,
            &mut r,
            a,
            b,
            shown,
            dt,
            fwd,
        );
    }
    let Some(fwd) = fwd else {
        return;
    };
    for (caster, links, tethers, visuals) in &casters {
        let all = links
            .map(|l| l.0.as_slice())
            .unwrap_or_default()
            .iter()
            .map(|l| (l.target, false))
            .chain(
                tethers
                    .map(|t| t.0.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .map(|t| (t.target, true)),
            );
        for (target, tether) in all {
            let drawn = visuals.is_some_and(|v| {
                v.0.iter().any(|e| {
                    ribbons
                        .get(*e)
                        .is_ok_and(|(_, r, _)| r.target == target && r.tether == tether)
                })
            });
            if drawn {
                continue;
            }
            let Some((skill, shown)) = link(caster, target, tether) else {
                continue;
            };
            let Some(rec) = data.db.get_sym(skill) else {
                continue;
            };
            let info = LinkInfo::of(rec);
            let Some(beam) =
                (if tether { info.tether } else { info.link }).and_then(|b| data.db.get_sym(b))
            else {
                continue;
            };
            let mut emit = [BodyPoint::new(info.emit), BodyPoint::new(info.emit)];
            let Some((a, b)) = ends(&pf.p0(), &assets.msh, &mut emit, caster, target) else {
                continue;
            };
            let look = RibbonInfo::of(beam);
            if !assets.textures.ready(&data, look.texture) {
                continue;
            }
            let mat = ribbon_material(look.texture, look.additive, &mut assets);
            let e = spawn_ribbon(&mut commands, mat);
            let mut r = LinkRibbon {
                target,
                tether,
                mesh: None,
                scroll: 0.0,
                ribbon: look.ribbon,
                emit,
                end_effect: info.end,
                start_fx: start_effect(&mut commands, info.start, a),
                end_fx: None,
            };
            update_link(
                &mut commands,
                &mut assets,
                &mut pf.p1(),
                e,
                &mut r,
                a,
                b,
                shown,
                dt,
                fwd,
            );
            commands.entity(e).insert((r, VisualOf(caster)));
        }
    }
}

/// A reflect-link or tether skill record's ribbon records, emit point and effects, read once ([`LinkInfo::of`]).
struct LinkInfo {
    link: Option<Sym>,
    tether: Option<Sym>,
    emit: &'static str,
    start: Option<Sym>,
    end: Option<Sym>,
}

impl LinkInfo {
    fn of(skill: &gd_formats::arz::Record) -> gd_formats::arz::Derived<'_, Self> {
        static BAKED: gd_formats::arz::Side<LinkInfo> = gd_formats::arz::Side::new();
        BAKED.get_or_fresh(skill, || Self {
            link: skill.str("linkName").map(Sym::new),
            tether: skill.str("tetherName").map(Sym::new),
            emit: skill.str("emitPointName").unwrap_or("FXCentered"),
            start: skill.str("startEffect").map(Sym::new),
            end: skill.str("endEffect").map(Sym::new),
        })
    }
}

#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn update_link(
    commands: &mut Commands,
    assets: &mut crate::character::CharAssets,
    fx: &mut Query<(&mut Transform, &mut GlobalTransform), FxOnly>,
    e: Entity,
    r: &mut LinkRibbon,
    a: Vec3,
    b: Vec3,
    shown: bool,
    dt: f32,
    fwd: Vec3,
) {
    place(fx, r.start_fx, a);
    if !shown {
        return;
    }
    if r.end_fx.is_none() {
        r.end_fx = start_effect(commands, r.end_effect, b);
    }
    place(fx, r.end_fx, b);
    r.ribbon.scroll(&mut r.scroll, dt);
    let d = b - a;
    let len = d.length();
    // The ends together: no ribbon, rather than last frame's left where it was.
    if len <= 0.1 {
        if r.mesh.take().is_some() {
            commands.entity(e).try_strip::<Mesh3d>();
        }
        return;
    }
    set_ribbon(
        commands,
        assets,
        e,
        &mut r.mesh,
        a,
        d / len,
        len,
        r.scroll,
        &r.ribbon,
        fwd,
    );
}
