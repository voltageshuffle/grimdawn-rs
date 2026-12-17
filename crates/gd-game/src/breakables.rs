//! Breakable objects (`Destructible`: crates, barrels, urns, breakable doors and walls, the story's levers).
//! They are combat targets with the record's `maxLifeEquation` (`charLevel` = player level) or `maxLife`.
//!
//! - While intact they block pathing unless `passableWhen` is "Intact" or "Always" (`Destructible::InitialUpdate`;
//!   "Never" is unrecognised and blocks like ""). With `useBoundingBoxesForDynamicObstacles` the mesh hit boxes
//!   block (`Destructible::CreatePathObstacles`), else `NavManager::AddDynamicObstacle`'s cylinder: radius
//!   max(`actorRadius`, 0.5) × |scale vector|, height h = max(`actorHeight` × scale y, 3)
//!   (`NavMesh::AddObstacleCylinder`), from 0.5 h below the origin, 1.5 h tall.
//! - `Destructible::TakeAttack`: no defensive ability, dodge or armour; the damage values are summed raw off the life.
//! - Broken, they vanish at once and stay broken for the session; `breakEffects` play. `Destructible::Load` rolls
//!   `IGenerate(0, 100) <= lootChance` (an int, missing: 0, so even 0 passes one time in 101) once when the object
//!   loads: only on a pass does it get its `lootTable` and its gold generator (`LootContainer::LoadLootTable`), and
//!   both drop at the container level (`LootContainer::GetItemLevel`), the gold only with a `goldGeneratorChance`
//!   above 0 ([`crate::loot::container_gold`]). PORT: the roll is made when it breaks. The broken pieces are the
//!   dressing's ([`Broke`]). A story object's breakable runs its `onBroken` hook.
use crate::prelude::*;
use anvil_scene::assets::Assets;
use gd_formats::msh::Mesh as Msh;
use gd_game_actors::nav::Nav;
use gd_game_core::character::mesh_of;
use gd_game_core::combat::{Combatant, Dead};
use gd_game_core::creature::BodyCache;
use gd_game_core::data::GameData;
use gd_game_core::rules::CombatRules;
use gd_game_core::world::{Breakable, Broken};
use gd_rules::Rng;

pub struct BreakablesPlugin;

impl Plugin for BreakablesPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<Broken>()
            .add_message::<Broke>()
            .add_systems(
                Update,
                (
                    break_objects.in_set(BreakableStage::Break),
                    crate::levels::cull_level_members,
                ),
            );
        #[cfg(feature = "dev")]
        app.add_systems(Update, test_break);
    }
}

/// A breakable broke: `Destructible::BreakApart`'s direction and force. A killing blow passes the direction
/// from its attacker (else the player) to 0.5 m up the object's centre, straight up without one, and force 1;
/// a script's `Destructible:Destroy(dir, force, bool)` passes its own.
#[derive(Clone)]
pub struct Broke {
    pub record: Sym,
    pub transform: Transform,
    pub dir: Vec3,
    pub force: f32,
    pub story: Option<u32>,
}
anvil_ecs::messages!(Broke);

/// Spawns a breakable (intact, or already broken this session).
pub fn spawn_breakable(
    profiles: &mut Profiles,
    commands: &mut Commands,
    data: &GameData,
    bodies: &mut BodyCache,
    meshes: &mut Assets<Msh>,
    rules: &CombatRules,
    broken: &Broken,
    tf: Transform,
    record: &str,
    key: (usize, u32),
    player_level: i32,
) -> Option<Entity> {
    if broken.0.contains(&key) {
        return None;
    }
    let rec = data.db.get(record)?;
    let body = bodies.get(meshes, data, rec.str("mesh")?)?;
    let msh = mesh_of(meshes, &body);
    let e = commands.spawn((tf, GlobalTransform::from(tf))).id();
    if key.0 != usize::MAX {
        commands
            .entity(e)
            .put(gd_game_core::levels::LevelMember(key.0));
    }
    let life = rec
        .str("maxLifeEquation")
        .and_then(|eq| {
            gd_sim::stats::record_expr_slots(rec, "maxLifeEquation", eq, &|n| {
                n.eq_ignore_ascii_case("charLevel").then_some(0)
            })
        })
        .map(|e| e.eval_slots(&[player_level as f32]))
        .or(rec.f32("maxLife"))
        .or(rec.f32("life"))
        .unwrap_or(1.0)
        .max(1.0);
    let passable = rec
        .str("passableWhen")
        .is_some_and(|p| p.eq_ignore_ascii_case("Intact") || p.eq_ignore_ascii_case("Always"));
    let o = if passable {
        Vec::new()
    } else if rec.bool("useBoundingBoxesForDynamicObstacles") {
        gd_game_actors::obstacles::hit_box_obstacles(msh, &tf)
    } else {
        // `NavManager::AddDynamicObstacle(Entity)` / `NavMesh::AddObstacleCylinder`.
        let radius = rec
            .f32("actorRadius")
            .unwrap_or(gd_game_core::combat::ACTOR_RADIUS)
            .max(0.5)
            * tf.scale.length();
        let h = (rec.f32("actorHeight").unwrap_or(0.0) * tf.scale.y).max(3.0);
        vec![gd_sim::nav::Obstacle::Cylinder {
            base: (tf.translation - Vec3::Y * (0.5 * h)).to_array(),
            radius,
            height: 1.5 * h,
        }]
    };
    if !o.is_empty() {
        commands.entity(e).put(gd_game_actors::nav::NavObstacle(o));
    }
    if let Some(mut p) = gd_sim::actor::monster(
        data.db,
        &rules.0,
        Sym::new(rec.name),
        1,
        gd_sim::actor::Side::Monster,
    ) {
        p.sheet.life = life;
        p.sheet.defensive_ability = 0.0;
        p.sheet.dodge = 0.0;
        p.protection = 0.0;
        p.armor_regions.clear();
        commands.entity(e).insert((
            Breakable {
                record: Sym::new(rec.name),
                key,
                targetable: rec.bool("targetable"),
            },
            Combatant {
                bounds: gd_sim::bounds::Aabb::object(msh, 1.0),
                ..profiles.combatant(
                    p,
                    gd_game_core::combat::get_radius(Some(rec), gd_game_core::combat::ACTOR_RADIUS),
                )
            },
        ));
    }
    Some(e)
}

pub fn break_objects(
    mut commands: Commands,
    q: Query<
        (
            Entity,
            &Transform,
            &Breakable,
            Option<&gd_game_actors::combat::KilledBy>,
            Option<&gd_game_core::story::StoryActor>,
        ),
        Added<Dead>,
    >,
    places: Query<&Transform, Without<Breakable>>,
    mut broken: ResMut<Broken>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    world: Res<gd_game_core::levels::Levels>,
    nav: Res<Nav>,
    data: Res<GameData>,
    mut broke: MessageWriter<Broke>,
    players: Query<&Transform, With<gd_game_core::player::Player>>,
    mut loot: crate::loot::ContainerLoot,
    mut bodies: ResMut<BodyCache>,
    mut meshes: ResMut<Assets<Msh>>,
) {
    let player = players.single().map(|p| p.translation);
    for (e, tf, b, by, story) in &q {
        // The killing blow's attacker, else the player.
        let dir = by
            .and_then(|k| places.get(k.0).ok())
            .map(|t| t.translation)
            .or(player)
            .and_then(|a| (tf.translation + Vec3::Y * 0.5 - a).try_normalize())
            .unwrap_or(Vec3::Y);
        broken.0.insert(b.key);
        let Some(rec) = data.db.get_sym(b.record) else {
            continue;
        };
        // A fresh entity for the broken mesh, so the combat systems forget the old one.
        commands.entity(e).try_despawn();
        broke.write(Broke {
            record: b.record,
            transform: *tf,
            dir,
            force: 1.0,
            story: story.map(|a| a.0),
        });
        let mut rng = Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
        let player_level = progress.as_ref().map_or(1, |p| p.progress.level);
        let difficulty = loot.session.mode().difficulty;
        let at = tf.translation;
        let limits = world.level_limits(Some(b.key.0), at, difficulty);
        let level = gd_sim::items::loot::container_level(rec, player_level, difficulty, limits, 0);
        let idb = data.db;
        // `Destructible::Load`: no pass, no loot table and no gold generator.
        let loaded = (rng.next() % 101) as i32 <= rec.i32("lootChance").unwrap_or(0);
        let (drops, gold) = if loaded {
            (
                loot.drops(
                    idb,
                    b.record.as_str(),
                    level,
                    player_level as u32,
                    Some(at),
                    &mut rng,
                ),
                crate::loot::container_gold(data.db, rec, level, &mut rng),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        debug!(
            "broke ",
            b.record.as_str().rsplit('/').next().unwrap_or(""),
            " at ",
            at.x,
            ",",
            at.z,
            " (level ",
            level,
            "): ",
            drops.len(),
            " items, gold ",
            Join(&gold, "+")
        );
        // `Destructible::GetLootDropCoords` / `GetLootDropRadius`.
        let body = rec
            .str("mesh")
            .and_then(|m| bodies.get(&mut meshes, &data, m));
        let drop = crate::loot::fixed_drop_point(
            &nav,
            at,
            tf.rotation,
            body.as_ref().map(|h| mesh_of(&meshes, h)),
        );
        crate::loot::drop_loot_by(
            &mut commands,
            idb,
            drop,
            drops.iter().map(|d| d.to_item()),
            &gold,
            crate::loot::Dropper::all_at_once(
                rec.f32("actorRadius")
                    .unwrap_or(gd_game_core::combat::ACTOR_RADIUS),
            ),
        );
    }
}

#[cfg(feature = "dev")]
pub fn test_break(
    hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    time: Res<Time>,
    mut timer: Local<f32>,
    mut players: Query<
        (
            &Transform,
            &mut Combatant,
            &mut gd_game_core::player_orders::PrimaryUse,
        ),
        (With<gd_game_core::player::Player>, Without<Breakable>),
    >,
    q: Query<(Entity, &GlobalTransform), (With<Breakable>, With<Combatant>, Without<Dead>)>,
) {
    let Some(mode) = hooks.gameplay.break_mode.as_deref() else {
        return;
    };
    let Some((tf, mut cb, mut primary)) = players.single_mut() else {
        return;
    };
    let nearest = q
        .iter()
        .map(|(e, gt)| (e, gt.translation().distance(tf.translation)))
        .filter(|(_, d)| *d < 20.0)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(e, _)| e);
    if mode == "now" {
        *timer -= time.delta_secs();
        if *timer <= 0.0
            && let Some(e) = nearest
        {
            *timer = 3.0;
            gd_game_actors::combat::kill_me(&mut commands, e);
        }
    } else if cb.target.is_none() {
        cb.target = nearest;
        primary.0 = nearest.is_some();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum BreakableStage {
    Break,
}
anvil_ecs::system_sets!(BreakableStage { Break });
