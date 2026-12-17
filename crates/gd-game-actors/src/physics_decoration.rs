//! Attackable physics props (`PhysicsDecoration`): the reactive metal barrel and the four wood pieces — the only 5
//! stock records of the class.
//!
//! Game.dll: `TakeAttack` accepts an attack from any `Entity`, switches the prop to physics simulation and stores
//! the direction of the attack's `PhysicsMotion` — no life is subtracted, the prop is not killed. `PhysicsSetup`
//! builds its rigid body: its collision box, the record's `physicsMass` (default 1), `physicsFriction`,
//! `physicsRestitution`. `PhysicsSync` applies the stored direction × rand(0.4..0.6) as an impulse plus a random
//! angular impulse (rand(−1..1) × rand(0.4..0.6) × 0.025 on each axis), then zeroes it. `UpdateSelf`: once hit, a
//! 5000 ms countdown runs, then a 3 s fade; when the fade completes the entity is destroyed. The ctor overrides
//! the record's `castsShadows` with false.
//!
//! The props come and go with their level ([`LevelPhysicsProps`]; no saved state).
//!
//! PORT: the prop is a life-1 [`Combatant`] — the first hit "kills" it, which tosses the whole mesh
//! ([`PropTossed`]) with that hit's impulse; the class has no `brokenMesh`, so it does not break into pieces. In the
//! engine every later hit on the tumbling body is accepted too (`TakeAttack` stores the new direction and the next
//! `PhysicsSync` applies another impulse); the port's tossed mesh is no longer an attackable entity, so later hits
//! find nothing (re-pushing a moving rigid body needs the rigid-body simulation). It blocks no pathing (the
//! engine's prop is a pushable crowd agent; the port does not simulate crowd pushing — the prop stands until hit).
use crate::prelude::*;
use crate::ragdoll::RagdollMotion;
use gd_game_core::combat::{Combatant, Dead};
use gd_game_core::creature::BodyCache;
use gd_game_core::data::GameData;
use gd_game_core::rules::CombatRules;

pub struct PhysicsDecorationPlugin;

impl Plugin for PhysicsDecorationPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<PropTossed>().add_systems(
            Update,
            (
                spawn_level_props.run_if(resource_exists::<CombatRules>),
                // The killing hit's motion is stored first.
                toss_objects
                    .in_set(PhysicsDecorationStage::Toss)
                    .after(gd_game_core::combat::CombatSet)
                    .after(crate::ragdoll::RagdollStage::Motion),
            ),
        );
    }
}

/// A stock physics prop, intact (the first hit tosses it).
pub struct PhysicsDecoration {
    pub record: Sym,
    /// Its collision box's half extents (`Actor::GetCollisionBox`: the mesh box × the scale, at least 0.1 m).
    pub half: Vec3,
}
anvil_ecs::components!(PhysicsDecoration);

/// A loaded level's `PhysicsDecoration` objects (record, transform), on its root until [`spawn_level_props`] spawns
/// them.
pub struct LevelPhysicsProps {
    pub level: usize,
    pub props: Vec<(Sym, Transform)>,
}
anvil_ecs::components!(LevelPhysicsProps);

/// A prop was hit: the dressing tosses its mesh from `transform` at `vel` (m/s), spinning at `spin` (rad/s per world
/// axis).
#[derive(Clone)]
pub struct PropTossed {
    pub record: Sym,
    pub transform: Transform,
    pub vel: Vec3,
    pub spin: Vec3,
}
anvil_ecs::messages!(PropTossed);

/// Spawns a prop (the `spawn_breakable` shape, without the pathing obstacle and the breakable marker).
pub fn spawn_physics_decoration(
    profiles: &mut Profiles,
    commands: &mut Commands,
    data: &GameData,
    bodies: &mut BodyCache,
    meshes: &mut anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
    rules: &CombatRules,
    tf: Transform,
    record: Sym,
    level: usize,
) -> Option<Entity> {
    let rec = data.db.get_sym(record)?;
    let body = bodies.get(meshes, data, rec.str("mesh")?)?;
    let msh = gd_game_core::character::mesh_of(meshes, &body);
    let mut p = gd_sim::actor::monster(data.db, &rules.0, record, 1, gd_sim::actor::Side::Monster)?;
    // Any hit activates the physics (TakeAttack subtracts no life).
    p.sheet.life = 1.0;
    p.sheet.defensive_ability = 0.0;
    p.sheet.dodge = 0.0;
    p.protection = 0.0;
    p.armor_regions.clear();
    let (lo, hi) = msh.bounding_box.unwrap_or(([0.0; 3], [0.0; 3]));
    let mesh_half = [0, 1, 2].map(|i| (hi[i] - lo[i]) * 0.5);
    let half = Vec3::from(gd_sim::drop_body::half_extents(
        mesh_half,
        tf.scale.max_element(),
    ));
    Some(
        commands
            .spawn((
                tf,
                GlobalTransform::from(tf),
                PhysicsDecoration { record, half },
                gd_game_core::levels::LevelMember(level),
                Combatant {
                    bounds: gd_sim::bounds::Aabb::object(msh, 1.0),
                    ..profiles.combatant(p, gd_game_core::combat::get_radius(Some(rec), 0.4))
                },
            ))
            .id(),
    )
}

fn spawn_level_props(
    mut profiles: ResMut<Profiles>,
    mut commands: Commands,
    data: Res<GameData>,
    mut bodies: ResMut<BodyCache>,
    mut meshes: ResMut<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    rules: Res<CombatRules>,
    levels: Query<(Entity, &LevelPhysicsProps)>,
) {
    for (root, lp) in &levels {
        commands.entity(root).try_strip::<LevelPhysicsProps>();
        for (record, tf) in &lp.props {
            spawn_physics_decoration(
                &mut profiles,
                &mut commands,
                &data,
                &mut bodies,
                &mut meshes,
                &rules,
                *tf,
                *record,
                lp.level,
            );
        }
    }
}

/// The first hit tosses the prop with its impulse (`PhysicsSync`); the combat systems forget it.
#[inline(never)]
fn toss_objects(
    mut commands: Commands,
    data: Res<GameData>,
    q: Query<
        (
            Entity,
            &Transform,
            &PhysicsDecoration,
            Option<&RagdollMotion>,
        ),
        Added<Dead>,
    >,
    mut tossed: MessageWriter<PropTossed>,
) {
    let r = |a: f32, b: f32| a + gd_game_core::rng::f32() * (b - a);
    for (e, tf, p, motion) in &q {
        let mass = data
            .db
            .get_sym(p.record)
            .and_then(|r| r.f32("physicsMass"))
            .filter(|m| *m > 0.0)
            .unwrap_or(1.0);
        let dir = motion.map_or(Vec3::ZERO, |m| m.dir);
        let vel = dir * r(0.4, 0.6) / mass;
        let k = r(0.4, 0.6) * 0.025;
        let impulse = Vec3::new(r(-1.0, 1.0), r(-1.0, 1.0), r(-1.0, 1.0)) * k;
        // The box's inertia about its axes: m (b² + c²) / 3 of the half extents.
        let h = p.half * p.half;
        let inertia = Vec3::new(h.y + h.z, h.x + h.z, h.x + h.y) * (mass / 3.0);
        tossed.write(PropTossed {
            record: p.record,
            transform: *tf,
            vel,
            spin: impulse / inertia.max(Vec3::splat(1e-4)),
        });
        commands.entity(e).try_despawn();
    }
}

/// What reacts to a toss orders after `Toss`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhysicsDecorationStage {
    Toss,
}
anvil_ecs::system_sets!(PhysicsDecorationStage { Toss });
