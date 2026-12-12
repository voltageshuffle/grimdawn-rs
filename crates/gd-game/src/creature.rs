//! The creature spawning systems (the creature data is [`gd_game_core::creature`]).
use crate::prelude::*;
use anvil_ecs::system::SystemParam;
use anvil_scene::assets::Assets;
use gd_formats::msh::Mesh as Msh;
use gd_game_core::character::character_for;
use gd_game_core::creature::Slot;
use gd_game_core::creature::{
    BodyCache, BodyRequest, CreatureLook, creature_look, creature_mesh, record_scale,
};
use gd_game_core::data::GameData;

/// Files the meshes [`BodyCache::ready`] parsed in the background.
pub fn collect_body_loads(mut bodies: ResMut<BodyCache>, mut meshes: ResMut<Assets<Msh>>) {
    let bodies = &mut *bodies;
    let mut i = 0;
    while i < bodies.loading.len() {
        let Some((key, msh)) = bodies.loading[i].poll() else {
            i += 1;
            continue;
        };
        drop(bodies.loading.swap_remove(i));
        bodies.in_flight.remove(&key);
        // A spawn that could not wait may have parsed it meanwhile: keep that one.
        if bodies.cache.get(key).is_none() {
            bodies.cache.put(&mut meshes, key, msh);
        }
    }
}

/// Spawns a creature of `record` (`variant`, see [`creature_look`]) at `transform`, scaled by
/// `placed` (a level placement's scale) else by the record's.
#[allow(clippy::too_many_arguments, reason = "flat ECS params")]
pub fn spawn_creature(
    commands: &mut Commands,
    data: &GameData,
    bodies: &mut BodyCache,
    meshes: &mut Assets<Msh>,
    transform: Transform,
    record: &str,
    variant: u32,
    placed: Option<f32>,
) -> Option<(Entity, CreatureLook)> {
    let rec = data.db.get(record)?;
    let look = creature_look(data.db, record, variant)?;
    let body = bodies.get(meshes, data, look.mesh)?;
    let scale = placed.unwrap_or_else(|| record_scale(rec));
    let tf = transform.with_scale(Vec3::splat(scale));
    let e = commands.spawn((tf, GlobalTransform::from(tf))).id();
    let (right, left) = look.weapons(data.db);
    let character = character_for(
        data,
        rec,
        meshes,
        body,
        right,
        left,
        false,
        scale,
        e.to_bits(),
    );
    let worn = |slot| {
        look.item(slot)
            .map(|r| crate::combat_sounds::HeldItem::new(Sym::new(r)))
    };
    let gear = crate::combat_sounds::Held {
        right: worn(Slot::RightHand),
        left: worn(Slot::LeftHand),
        chest: worn(Slot::Chest),
    };
    commands.entity(e).insert((
        character,
        BodyRequest {
            record: Sym::new(rec.name),
            look,
        },
        gear,
    ));
    if rec.bool("hiddenFromCombat") {
        commands.entity(e).put(crate::combat::HiddenFromCombat);
    }
    if rec.bool("invincible") {
        commands.entity(e).put(crate::combat::Invincible);
    }
    if rec.str("description") == Some(gd_game_core::world::DUMMY_TAG) {
        commands.entity(e).put(gd_game_core::world::Dummy);
    }
    if let Some(r) = look
        .item(Slot::RightHand)
        .and_then(|w| gd_game_core::casting::ranged_weapon(data, w))
    {
        commands.entity(e).put(r);
    }
    Some((e, look))
}

#[derive(SystemParam)]
pub struct Spawner<'w> {
    pub data: Res<'w, GameData>,
    pub bodies: ResMut<'w, BodyCache>,
    pub meshes: ResMut<'w, Assets<Msh>>,
}

pub const SPAWNS_PER_FRAME: usize = 8;

/// How long a deferred spawner works out new records' clip lists a frame.
pub const CLIPS_BUDGET: core::time::Duration = core::time::Duration::from_millis(3);

/// Each record's clip paths by variant ([`gd_game_core::character::creature_clips`]).
pub type ClipLists = anvil_platform::collections::HashMap<(Sym, u32), Vec<Sym>>;

/// Whether a creature of `record` / `variant` spawns without loading on the game thread (each
/// `ready` starts its background load otherwise). Past `deadline` a record whose clip list is not
/// known yet waits for a later frame.
pub fn ready_to_spawn(
    s: &mut Spawner,
    anims: &mut gd_game_core::character::AnimCache,
    lists: &mut ClipLists,
    record: &str,
    variant: u32,
    deadline: anvil_platform::time::Instant,
) -> bool {
    let mut ready = true;
    if let Some(mesh) = creature_mesh(s.data.db, record, variant) {
        ready &= s.bodies.ready(&s.data, mesh);
    }
    let key = (Sym::new(record), variant);
    if !lists.contains_key(&key) {
        if anvil_platform::time::Instant::now() >= deadline {
            return false;
        }
        lists.insert(
            key,
            gd_game_core::character::creature_clips(&s.data, record, variant),
        );
    }
    let paths = &lists[&key];
    for p in paths.iter() {
        ready &= anims.ready(&s.data, *p);
    }
    ready
}

pub fn spawn(
    commands: &mut Commands,
    s: &mut Spawner,
    transform: Transform,
    record: &str,
    variant: u32,
) -> Option<Entity> {
    spawn_placed(commands, s, transform, record, variant, None)
}

/// [`spawn`] at a level placement's scale `placed`.
pub fn spawn_placed(
    commands: &mut Commands,
    s: &mut Spawner,
    transform: Transform,
    record: &str,
    variant: u32,
    placed: Option<f32>,
) -> Option<Entity> {
    spawn_creature(
        commands,
        &s.data,
        &mut s.bodies,
        &mut s.meshes,
        transform,
        record,
        variant,
        placed,
    )
    .map(|x| x.0)
}
