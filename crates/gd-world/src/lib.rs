//! World streaming: levels of `world001.map` near the camera target are parsed
//! on a background thread; their GPU assets are instantiated on the main thread a
//! bounded slice per frame ([`spawn_levels`]). A level counts as loaded only once
//! fully spawned, so [`StreamedMap::area_ready`] waits for it. Far levels despawn
//! at the end of the frame (`gd_game_core::levels::Unload`).
//!
//! PORT: a level's object meshes all start loading in the background when its build lands;
//! [`spawn_levels`] spawns its objects in order as their models are built, then clips its decals,
//! within [`SPAWN_BUDGET`] a frame, at least one object or decal and one new level root a frame (more roots
//! while the slice has time, and a wider slice outside gameplay, [`gd_render::model::LoadFast`]).
//! While it spawns, the level holds every model already built ([`SpawnJob`]`::held`): the model cache
//! only keeps its last `gd_game_core::weak_cache::RECENT` models warm. Retextured objects and decals
//! wait for their textures and override shader in the background.
//!
//! An unloaded level's models and terrain layers linger ([`Lingering`]): held for [`LINGER`], at most
//! [`LINGER_LEVELS`] levels. PORT: the engine releases a resource 5 s after its last user.
//! Cleared at session end and when the mounted mod changes.
//!
//! Coordinates: Y-up, ~1 unit = 1 m, world = region origin +
//! level-local position; entity rotation rows are the object's local axes.
#![allow(clippy::type_complexity)] // engine query tuples
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]

#[cfg(test)]
anvil_platform::test_entry!();

/// The ECS-core surface this crate uses (see `gd_game_core::prelude`); meshes/lights come from `anvil-scene`,
/// not the render stack.
pub mod prelude {
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_gfx::material::MeshMaterial3d;
    pub use anvil_platform::log::{debug, info, warn};
    pub use anvil_platform::math::Float as _;
    pub use anvil_platform::prelude::*;
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::prelude::*;
    pub use anvil_scene::transform::prelude::*;
}

pub mod decoration_anim;

use crate::prelude::*;
use anvil_platform::collections::ArrayVec;
use anvil_platform::collections::{DenseMap, HashSet, IdSet};
use anvil_platform::time::Duration;
use anvil_platform::time::Instant;
use anvil_scene::assets::AssetId;
use anvil_scene::math::Affine3A;
use anvil_tasks::Job;
use gd_formats::map::{Level, MapFile, RegionInfo};
use gd_formats::msh::Mesh as Msh;
use gd_formats::sym::Sym;
use gd_game_actors::nav::Nav;
use gd_game_core::character::mesh_of;
use gd_game_core::data::GameData;
use gd_game_core::levels::{LOAD_RADIUS, Levels, StreamFocus, UNLOAD_RADIUS, region_origin};
use gd_game_core::save::MapLayout;
use gd_render::character::CharAssets;
use gd_render::model::{self, ModelCache};
use gd_render::render::lights::{
    LightCpu, LightRand, light_from_record, spawn_light, update_fire_lights,
};
use gd_render::render::terrain::{LayerBag, TerrainLayers};
use gd_render::textures::Textures;

pub type TerrainMaterial = gd_render::render::terrain::GdTerrainMaterial;

pub struct WorldPlugin;

impl Plugin for WorldPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(gd_render::decal::DecalPlugin)
            .init_default::<LightRand>()
            .init_default::<TravelPreload>()
            .init_default::<Lingering>()
            .add_systems(Startup, open_world)
            .add_systems(
                Last,
                linger_unloaded.before(gd_game::levels::despawn_unloaded),
            )
            // Nothing streams behind the main menu.
            .add_systems(
                Update,
                (
                    (
                        stream_levels
                            .run_if(resource_exists::<gd_game_core::session::SessionReady>),
                        finish_levels,
                        spawn_levels,
                    )
                        .chain(),
                    build_patrol_groups,
                    update_fire_lights,
                ),
            );
    }
}

/// The streamed world's bookkeeping; the map itself is [`gd_game_core::save::MapLayout`].
pub struct StreamedMap {
    // The four job tables are swept every frame (poll, retain, cancel) and hold a few levels: Dense.
    /// Levels being read and parsed in the background.
    reading: DenseMap<usize, Job<anvil_platform::error::Result<Parsed>>>,
    /// Levels being built in the background (their terrain layers decode meanwhile, [`TerrainLayers::ensure`]).
    building: DenseMap<usize, Job<anvil_platform::error::Result<LevelCpu>>>,
    /// Built levels waiting for their terrain layers to decode.
    composing: DenseMap<usize, LevelCpu>,
    failed: IdSet<usize>,
    spawning: DenseMap<usize, SpawnJob>,
}
anvil_ecs::resources!(StreamedMap);

/// A level read from the map: what its build needs.
struct Parsed {
    level: Level,
    region: RegionInfo,
    /// The `TerrainType` records of the level's terrain layers.
    layers: ArrayVec<Sym, 16>,
}

/// A teleport's destination, loaded while the player is still at the start (`gd_game_actors::teleport::TeleportActivity`):
/// levels stream around it as around [`StreamFocus`] and none near it unloads. Set and cleared by
/// `doors::travel_screen`. PORT: the levels within [`LOAD_RADIUS`] (the engine's: the regions in the view frustum).
#[derive(Default)]
pub struct TravelPreload(pub Option<Vec3>);
anvil_ecs::resources!(TravelPreload);

const LINGER: Duration = Duration::from_secs(45);
/// At most this many unloaded levels linger; the oldest goes first.
const LINGER_LEVELS: usize = 8;

#[derive(Default)]
pub struct Lingering {
    /// The levels unloaded this frame, taken by [`linger_unloaded`] before their roots despawn (a cancelled
    /// spawn may have no root yet).
    unloaded: Vec<(Option<Entity>, Vec<Handle<model::ModelAsset>>)>,
    levels: ArrayVec<Linger, LINGER_LEVELS>,
    released: u64,
}
anvil_ecs::resources!(Lingering);

struct Linger {
    until: Duration,
    _models: Vec<Handle<model::ModelAsset>>,
}

impl Lingering {
    pub fn released(&self) -> u64 {
        self.released
    }
}

/// `Last`: takes the models of the level roots unloaded this frame into [`Lingering`], and lets go the
/// lingering levels past [`LINGER`] or beyond [`LINGER_LEVELS`] (all of them when the mounted mod changed).
fn linger_unloaded(
    mut lingering: ResMut<Lingering>,
    children: Query<&Children>,
    parts: Query<&model::ModelRef>,
    time: Res<RealTime>,
    mut mod_changed: MessageReader<gd_game_core::data::ModChanged>,
) {
    let now = time.elapsed();
    if mod_changed.read().count() > 0 {
        let l = &mut *lingering;
        l.released += l.levels.len() as u64;
        l.levels.clear();
        l.unloaded.clear();
    }
    for (root, mut models) in core::mem::take(&mut lingering.unloaded) {
        let mut seen: HashSet<AssetId<model::ModelAsset>> = models.iter().map(Handle::id).collect();
        if let Some(root) = root {
            children.for_each_in_tree(root, |e| {
                if let Ok(m) = parts.get(e)
                    && seen.insert(m.0.id())
                {
                    models.push(m.0.clone());
                }
            });
        }
        if lingering.levels.is_full() {
            // The oldest goes first.
            lingering.levels.remove(0);
            lingering.released += 1;
        }
        lingering.levels.push(Linger {
            until: now + LINGER,
            _models: models,
        });
    }
    let l = &mut *lingering;
    let expired = l.levels.iter().take_while(|f| f.until <= now).count();
    l.levels.remove_range(..expired);
    l.released += expired as u64;
}

impl StreamedMap {
    /// Whether a level build is in flight for region `i`.
    fn in_flight(&self, i: usize) -> bool {
        self.reading.contains_key(&i)
            || self.building.contains_key(&i)
            || self.composing.contains_key(&i)
    }

    /// Every level that streams in around `p` is in (none still loading; failed ones do not count).
    pub fn area_ready(&self, map: &MapFile, levels: &Levels, p: Vec3) -> bool {
        map.regions.iter().enumerate().all(|(i, r)| {
            r.level_size == 0
                || self.failed.contains(&i)
                || gd_game_core::levels::region_distance(r, p) >= LOAD_RADIUS
                || (levels.is_loaded(i) && !self.in_flight(i))
        })
    }

    pub fn busy(&self) -> bool {
        !(self.reading.is_empty()
            && self.building.is_empty()
            && self.composing.is_empty()
            && self.spawning.is_empty())
    }
}

/// The session's map. `gd_map` (`GD_MAP`, dev builds) selects another map resource.
fn open_world_map(
    data: &GameData,
    gd_map: Option<&str>,
    choice: &gd_game_core::session::Choice,
) -> anvil_platform::error::Result<MapFile> {
    // A Crucible arena or a custom game's map, else `GD_MAP`, else the campaign's world.
    let res = (choice.game_mode() != 0)
        .then(|| choice.map_path())
        .or(gd_map)
        .map(gd_formats::vfs::normalize)
        .filter(|m| data.vfs.exists(m))
        .unwrap_or_else(|| "levels/world001.map".into());
    MapFile::open_resource(data.vfs, &res)
}

pub fn open_world(world: &mut World) {
    #[cfg(feature = "dev")]
    let gd_map = world
        .resource::<gd_game_core::hooks::Hooks>()
        .session
        .map
        .clone();
    #[cfg(not(feature = "dev"))]
    let gd_map: Option<String> = None;
    let choice = world.resource::<gd_game_core::session::Choice>();
    // The install's (or a mod's) map file: missing or corrupt ends the process in every build.
    let map = open_world_map(world.resource::<GameData>(), gd_map.as_deref(), choice).or_abort();
    install_world(world, map);
}

fn install_world(world: &mut World, mut map: MapFile) {
    info!(
        "world: ",
        map.regions.len(),
        " regions, ",
        map.spawn_points.len(),
        " spawn points"
    );
    let later = map
        .sector_data
        .tail_layers()
        .map(|t| t.later.clone())
        .unwrap_or_else(|e| {
            warn!("sector level limits / challenge areas: ", e);
            Default::default()
        });
    info!(
        later.level_limits.len(),
        " area level limits, ",
        later.challenge.len(),
        " challenge areas"
    );
    world.insert_resource(gd_game::unique::InstanceGroups(core::mem::take(
        &mut map.instance_groups,
    )));
    let layout = MapLayout(map);
    let focus = layout.spawn_point().unwrap_or(Vec3::ZERO);
    world.insert_resource(layout);
    // The builds of the old world are dropped with its `StreamedMap`.
    if let Some(mut layers) = world.get_resource_mut::<TerrainLayers>() {
        layers.cancel_all();
    }
    let streamed = StreamedMap {
        reading: DenseMap::default(),
        building: DenseMap::default(),
        composing: DenseMap::default(),
        failed: IdSet::default(),
        spawning: DenseMap::default(),
    };
    world.insert_resource(StreamFocus(focus));
    world.insert_resource(Levels::new(later.level_limits));
    let mut levels = world.resource_mut::<Levels>();
    levels.challenges = later.challenge;
    levels.damages = later.damage;
    // `build_patrol_groups` reads the instance groups again from the new map.
    world.insert_resource(gd_game_actors::patrol::PatrolGroups::default());
    world.insert_resource(streamed);
}

#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn stream_levels(
    mut world: ResMut<StreamedMap>,
    mut levels: ResMut<Levels>,
    focus: Res<StreamFocus>,
    preload: Res<TravelPreload>,
    data: Res<GameData>,
    layout: Res<MapLayout>,
    mut commands: Commands,
    mut nav: ResMut<Nav>,
    mut coll: ResMut<gd_game_actors::collision::WorldCollision>,
    mut receivers: ResMut<gd_render::decal::DecalReceivers>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut lingering: ResMut<Lingering>,
) {
    // Streaming follows the focus, the travel preload and the loaded set: nothing moved, nothing to do. The system
    // only runs with a session, so changes made before it are still seen on its first run.
    if !(focus.is_changed() || preload.is_changed() || levels.is_changed()) {
        return;
    }
    #[cfg(feature = "dev")]
    if hooks.session.testworld.is_some() {
        return;
    }
    let p = focus.0;
    let StreamedMap {
        reading,
        building,
        composing,
        failed,
        spawning,
    } = &mut *world;
    let map = &layout.0;
    let dist = |i: usize| {
        let r = &map.regions[i];
        gd_game_core::levels::region_distance(r, p).min(
            preload
                .0
                .map_or(f32::MAX, |t| gd_game_core::levels::region_distance(r, t)),
        )
    };
    // Only the regions in the radius look at the bookkeeping.
    for (i, r) in map.regions.iter().enumerate() {
        if r.level_size == 0
            || dist(i) >= LOAD_RADIUS
            || levels.is_loaded(i)
            || reading.contains_key(&i)
            || building.contains_key(&i)
            || composing.contains_key(&i)
            || failed.contains(&i)
            || spawning.contains_key(&i)
        {
            continue;
        }
        let (name, region, data) = (map.name.clone(), r.clone(), *data);
        reading.insert(i, Job::spawn(move || read_parsed(&data, &name, region)));
    }
    // Dropping a build still in flight cancels it.
    reading.retain(|i, _| dist(i) <= UNLOAD_RADIUS);
    building.retain(|i, _| dist(i) <= UNLOAD_RADIUS);
    composing.retain(|i, _| dist(i) <= UNLOAD_RADIUS);
    // Cancel an unwanted spawn in flight (its partial root despawns in `Last`).
    let cancel: Vec<usize> = spawning
        .keys()
        .filter(|&i| dist(i) > UNLOAD_RADIUS)
        .collect();
    for i in cancel {
        if let Some(job) = spawning.remove(&i) {
            if let Some(root) = job.root {
                commands.entity(root).try_put(gd_game_core::levels::Unload);
            }
            lingering.unloaded.push((job.root, job.held));
            nav.0.remove(i as u64);
            // Its decal receivers may be registered already.
            receivers.remove_level(i);
        }
    }
    // Read through `Deref` first: `remove` through `ResMut` marks `Levels` changed (`cull_monsters` walks every
    // level entity on a change).
    let mut far: Vec<usize> = levels
        .loaded
        .keys()
        .copied()
        .filter(|&i| dist(i) > UNLOAD_RADIUS)
        .collect();
    far.unstable_sort();
    for i in far {
        if let Some(e) = levels.remove(i) {
            // Despawned in `Last`.
            commands.entity(e).try_put(gd_game_core::levels::Unload);
            lingering.unloaded.push((Some(e), Vec::new()));
            nav.0.remove(i as u64);
            coll.remove_level(i);
            receivers.remove_level(i);
        }
    }
}

pub struct LevelCpu {
    index: usize,
    origin: Vec3,
    terrain: Option<gd_render::render::terrain::TerrainCpu>,
    terrain_mat: Option<Handle<TerrainMaterial>>,
    objects: Vec<ObjectCpu>,
    /// The scenery records the objects use, one per record placed.
    scenery: Vec<SceneryRecord>,
    nav: Vec<gd_sim::nav::NavLayer>,
    sectors: Option<(Vec3, gd_formats::map::sector::SectorLayers)>,
    lights: Vec<LightCpu>,
    decals: Vec<DecalCpu>,
    water: Vec<gd_render::water::WaterSurface>,
    effects: Vec<gd_render::fx::PlacedEffect>,
    proxies: Vec<gd_game::monsters::ProxyCpu>,
    npcs: Vec<(u32, Sym, Transform)>,
    chests: Vec<(u32, Sym, Transform)>,
    set_pieces: Vec<(u32, Sym, Vec3, f32, Option<[u32; 4]>)>,
    doors: Vec<(Sym, Transform, Option<[u32; 4]>)>,
    breakables: Vec<(u32, Sym, Transform)>,
    /// `PhysicsDecoration` props: (record, transform).
    physics_props: Vec<(Sym, Transform)>,
    blockers: Vec<(Sym, Vec3)>,
    waypoints: Vec<(Sym, Vec3, [u32; 4])>,
    shrines: Vec<(Sym, Transform, [u32; 4])>,
    sounds: Vec<(Sym, Vec3)>,
    patrol_points: Vec<(Sym, Vec3, [u32; 4])>,
    placed: Vec<(u32, Sym, Transform)>,
    /// Map nuggets of objects nothing else spawns: `AreaOfInterest`s and
    /// static scenery with a `mapNuggetType` (record, transform).
    map_points: Vec<(Sym, Transform)>,
    heights: Option<(u32, u32, Vec<f32>)>,
    ground: gd_sim::surface::Ground,
}

impl LevelCpu {
    pub fn origin(&self) -> Vec3 {
        self.origin
    }

    pub fn take_sectors(&mut self) -> Option<(Vec3, gd_formats::map::sector::SectorLayers)> {
        self.sectors.take()
    }
}

/// A level `Decal` entity: its record, frame and terrain faces (a static decal: box half-extent
/// max(width, height) × 0.5); `spawn_level` adds the mesh faces once the level's receivers are registered.
struct DecalCpu {
    patch: gd_render::decal::DecalPatch,
    rec: gd_render::decal::DecalRecord,
    centre: Vec3,
    axis: Vec3,
    width: f32,
    height: f32,
}

/// A placed scenery object: its record's index in `LevelCpu::scenery`, and what the placement decides.
struct ObjectCpu {
    scenery: u32,
    transform: Affine3A,
    /// A `TerrainDecoration`'s painted terrain: (paint, `maxPaintableAngle`, rounded region-local x / z).
    patch: Option<(gd_formats::map::level::TerrainPatch, f32, Vec2)>,
}

/// Static scenery classes. Everything else is either gameplay (instantiated by gameplay code) or an
/// editor helper with a placeholder mesh.
///
/// Left out: `PlayerSpawnPoint` (`PlayerSpawnPoint::InitialUpdate` hides it outside the editor);
/// `GridEntrance` / `GridEntranceDynamic` / `GridSystem`, `NpcWanderPoint`, `LightOfRaMarker` /
/// `CerberusGeyserMarker` (placed in no stock map).
fn is_scenery_class(class: &str) -> bool {
    matches!(
        class,
        "Decoration"
            | "TerrainDecoration"
            | "Destructible"
            | "Prop"
            | "WeatherDecoration"
            | "Floater"
    )
}

fn build_decal(
    rec: &gd_formats::arz::Record,
    e: &gd_formats::map::level::Entity,
    t: &gd_formats::map::terrain::Terrain,
    origin: Vec3,
) -> Option<DecalCpu> {
    let dec = gd_render::decal::DecalRecord::from_record(rec)?;
    // A timed decal (any timing field set, `life` included) keeps the record's timing:
    // `spawn_level_decals` gives its layers a `DecalFade`, which fades it
    // (`Decal::GetOpacity`) and removes it at its `life` (`Decal::UpdateSelf`),
    // level decals too; a timeless one keeps the shared material and static batching.
    // PORT: the entity's scale stretches the decal.
    let s = Vec3::from(e.scale);
    let (w, h) = (
        dec.width * s.x.abs().max(1e-3),
        dec.height * s.z.abs().max(1e-3),
    );
    let r = e.rotation;
    let c = origin + Vec3::from(e.position);
    let height = |x: i32, z: i32| {
        (x >= 0 && z >= 0 && (x as u32) < t.width && (z as u32) < t.height)
            .then(|| t.height_at_vertex(x as u32, z as u32))
    };
    let mut patch = gd_render::decal::DecalPatch::default();
    patch.gather_terrain(origin, height, c, gd_render::decal::extent(w, h, false));
    Some(DecalCpu {
        patch,
        rec: dec,
        centre: c,
        axis: Vec3::new(r[6], r[7], r[8]),
        width: w,
        height: h,
    })
}

enum Placement {
    /// Nothing (a story NPC, an `Npc` subclass's other records, an unknown proxy).
    Skip,
    Npc,
    Proxy,
    /// Loot containers without story hooks, lore notes placed as items and the food crates (`FixedItemShrine`).
    Chest,
    SetPiece,
    Door,
    /// A breakable / a physics prop with the record's `scale`.
    Breakable(f32),
    PhysicsProp(f32),
    Blocker,
    Waypoint,
    Shrine,
    Altar,
    Sound,
    Patrol,
    AreaOfInterest,
    Placed,
    /// Anything else: a light / decal candidate (by its path) or scenery; `nugget`: static scenery with its own
    /// map icon (`Actor::AppendDetailMapData`).
    Other {
        nugget: bool,
        light: bool,
        decal: bool,
        scenery: Option<u32>,
    },
}

struct SceneryRecord {
    mesh: &'static str,
    scale: f32,
    /// `Actor::Load`'s texture overrides (`baseTexture` / `bumpTexture` for every msh material, else `baseTextures[i]` /
    /// `bumpTextures[i]`; empty = keep), `shader` and `glowTexture`; `None` without any.
    retex: Option<gd_render::character::TexOverride>,
    solid: bool,
    decals: bool,
    see_through: Option<f32>,
    casts_shadows: bool,
    periodic: Option<gd_game_core::world::PeriodicSound>,
    anims: Option<crate::decoration_anim::DecorationAnims>,
    floater: Option<crate::decoration_anim::Floater>,
    described: Option<gd_game_core::world::Described>,
    paintable: Option<f32>,
}

impl SceneryRecord {
    fn from_record(rec: &gd_formats::arz::Record) -> Option<Self> {
        if !is_scenery_class(rec.class) {
            return None;
        }
        // `Actor::InitialUpdate` → `Entity::SetPhysicsSimulation(1)` only when `IsStatic()` (`Decoration`:
        // `!allowPathing`) and `GetIsPartOfLevel()` (no `description`): only a `Decoration` gets a body.
        let solid = rec.class == "Decoration"
            && !rec.bool("allowPathing")
            && rec.str("description").is_none_or(str::is_empty);
        Some(Self {
            mesh: rec.str("mesh")?,
            scale: rec.f32("scale").unwrap_or(1.0),
            retex: Some(gd_render::character::TexOverride::from_record(rec))
                .filter(gd_render::character::TexOverride::any),
            solid,
            decals: gd_render::decal::receives_decals(rec.class, rec.bool("allowPathing")),
            see_through: gd_render::see_through::max_transparency(rec),
            casts_shadows: rec.i32("castsShadows") != Some(0),
            periodic: gd_game_core::world::PeriodicSound::from_record(rec),
            anims: crate::decoration_anim::DecorationAnims::from_record(rec),
            floater: crate::decoration_anim::Floater::from_record(rec),
            described: gd_game_core::world::Described::from_record(rec),
            paintable: (rec.class == "TerrainDecoration").then(|| {
                rec.f32("maxPaintableAngle")
                    .unwrap_or(gd_render::render::terrain::MAX_PAINTABLE_ANGLE)
            }),
        })
    }

    /// It animates or bobs: what its mesh creates is attached to it and follows its posed bones.
    fn moves(&self) -> bool {
        self.anims.is_some() || self.floater.is_some()
    }
}

fn classify(data: &GameData, sym: Sym, scenery: &mut Vec<SceneryRecord>) -> Placement {
    // Interned names are lower case already.
    let lower = sym.as_str();
    let rec = data.db.get_sym(sym);
    let story = |r: &gd_formats::arz::Record| gd_game::story_world::is_story_record(r);
    // NPCs without story hooks, and every other creature placed as a `Monster`: gd-game makes them monsters at
    // their record's level that fight by faction; `defaultTeamMajor` is not read by the game. Other records
    // under `records/creatures/` (breakables) go on below.
    let npc_dir = lower.starts_with("records/creatures/npcs/");
    if npc_dir || lower.starts_with("records/creatures/") {
        if rec.is_some_and(|r| {
            (r.class == "Monster" || (npc_dir && r.class.starts_with("Npc"))) && !story(r)
        }) {
            return Placement::Npc;
        }
        if npc_dir {
            return Placement::Skip;
        }
    }
    // `ProxyEndless`: dormant until the generator activates them.
    if lower.starts_with("records/proxies/") || lower.starts_with("records/endlessdungeon/proxies/")
    {
        return if rec.is_some_and(|r| matches!(r.class, "Proxy" | "ProxyAmbush" | "ProxyEndless")) {
            Placement::Proxy
        } else {
            Placement::Skip
        };
    }
    let Some(r) = rec else {
        return Placement::Other {
            nugget: false,
            light: false,
            decal: false,
            scenery: None,
        };
    };
    let class = r.class;
    match class {
        "FixedItemContainer" | "ItemNote" | "FixedItemShrine" if !story(r) => Placement::Chest,
        "SetPiece" => Placement::SetPiece,
        "FixedDoor" | "FixedItemDoor" | "DungeonEntrance" if !story(r) => Placement::Door,
        "Destructible" if !story(r) => Placement::Breakable(r.f32("scale").unwrap_or(1.0)),
        "PhysicsDecoration" if !story(r) => Placement::PhysicsProp(r.f32("scale").unwrap_or(1.0)),
        "NavBlocker" if !story(r) => Placement::Blocker,
        _ if gd_game::riftgates::waypoint_kind(class).is_some() || class == "DynamicTeleporter" => {
            Placement::Waypoint
        }
        "StaticShrine" | "MonsterShrine" => Placement::Shrine,
        "AscendantAltar" => Placement::Altar,
        "SoundObject" => Placement::Sound,
        "PatrolPoint" => Placement::Patrol,
        "AreaOfInterest" => Placement::AreaOfInterest,
        _ if gd_game::monsters::placed_class(class) && !story(r) => Placement::Placed,
        _ => Placement::Other {
            nugget: is_scenery_class(class)
                && class != "Destructible"
                && r.str("mapNuggetType")
                    .is_some_and(|t| !t.is_empty() && t != "None")
                && !story(r),
            light: lower.contains("light"),
            decal: lower.contains("decal") && class == "Decal",
            scenery: SceneryRecord::from_record(r).map(|s| {
                scenery.push(s);
                scenery.len() as u32 - 1
            }),
        },
    }
}

fn entity_affine(e: &gd_formats::map::level::Entity, origin: Vec3, scale: Vec3) -> Affine3A {
    let r = e.rotation;
    let basis = Mat3::from_cols(
        Vec3::new(r[0], r[1], r[2]),
        Vec3::new(r[3], r[4], r[5]),
        Vec3::new(r[6], r[7], r[8]),
    );
    Affine3A::from_mat3_translation(
        basis * Mat3::from_diagonal(scale),
        origin + Vec3::from(e.position),
    )
}

fn entity_transform(e: &gd_formats::map::level::Entity, origin: Vec3, scale: Vec3) -> Transform {
    Transform::from_matrix(Mat4::from(entity_affine(e, origin, scale)))
}

fn placed_scale(e: &gd_formats::map::level::Entity, record: f32) -> Vec3 {
    let s = Vec3::from(e.scale);
    if s == Vec3::ONE {
        Vec3::splat(record)
    } else {
        s
    }
}

/// Reads region `region`'s level of the map resource `name` and finds the terrain layers it needs.
fn read_parsed(
    data: &GameData,
    name: &str,
    region: RegionInfo,
) -> anvil_platform::error::Result<Parsed> {
    let level = gd_formats::map::read_level(data.vfs, name, &region)?;
    let layers = level
        .terrain
        .as_ref()
        .map_or_else(ArrayVec::new, gd_render::render::terrain::layer_keys);
    Ok(Parsed {
        level,
        region,
        layers,
    })
}

/// Builds the level `level` of `region`. Its terrain gets its layer textures from `layers` (decoding the ones it
/// lacks) here, or, without, from [`finish_levels`] once [`TerrainLayers`] has decoded them.
pub fn build_level(
    level: Level,
    region: &RegionInfo,
    data: &GameData,
    layers: Option<&mut LayerBag>,
    high: bool,
) -> anvil_platform::error::Result<LevelCpu> {
    let index = region.index;
    let origin = region_origin(region);
    let terrain = match &level.terrain {
        Some(t) => {
            let mut cpu = gd_render::render::terrain::build(t, data, high)?;
            if let Some(bag) = layers {
                cpu.compose(data, bag);
            }
            Some(cpu)
        }
        None => None,
    };
    let mut objects = Vec::new();
    let mut scenery = Vec::new();
    let mut lights = Vec::new();
    let mut decals = Vec::new();
    // By the level's record index (`Entity::record`), classified on first use.
    let mut placements: Vec<Option<Placement>> = Vec::new();
    placements.resize_with(level.records.len(), || None);
    let mut proxies = Vec::new();
    let mut npcs = Vec::new();
    let mut chests = Vec::new();
    let mut set_pieces = Vec::new();
    let mut doors = Vec::new();
    let mut breakables = Vec::new();
    let mut physics_props = Vec::new();
    let mut blockers = Vec::new();
    let mut waypoints = Vec::new();
    let mut shrines = Vec::new();
    let mut sounds = Vec::new();
    let mut patrol_points = Vec::new();
    let mut placed_objects = Vec::new();
    let mut map_points = Vec::new();
    for (ei, e) in level.entities.iter().enumerate() {
        let rec = level.record_sym(e);
        let at = origin + Vec3::from(e.position);
        let placement =
            placements[e.record as usize].get_or_insert_with(|| classify(data, rec, &mut scenery));
        match placement {
            Placement::Skip => {}
            Placement::Npc => {
                let r = e.rotation;
                let x = Vec3::new(r[0], r[1], r[2]).normalize_or(Vec3::X);
                let z = Vec3::new(r[6], r[7], r[8]).normalize_or(Vec3::Z);
                let rot = Quat::from_mat3(&Mat3::from_cols(x, Vec3::Y, z));
                npcs.push((
                    ei as u32,
                    rec,
                    Transform::from_translation(at)
                        .with_rotation(rot)
                        .with_scale(Vec3::splat(e.scale[1])),
                ));
            }
            Placement::Proxy => proxies.push(gd_game::monsters::ProxyCpu {
                entity: ei as u32,
                record: rec,
                position: at,
                uid: e.uid,
            }),
            Placement::Placed => {
                placed_objects.push((ei as u32, rec, entity_transform(e, origin, Vec3::ONE)))
            }
            Placement::AreaOfInterest => {
                map_points.push((rec, entity_transform(e, origin, Vec3::ONE)))
            }
            Placement::Patrol => {
                if let Some(uid) = e.uid {
                    patrol_points.push((rec, at, uid));
                }
            }
            Placement::Sound => sounds.push((rec, at)),
            Placement::Altar => shrines.push((
                rec,
                entity_transform(e, origin, Vec3::ONE),
                e.uid.unwrap_or_default(),
            )),
            Placement::Shrine => {
                if let Some(uid) = e.uid {
                    shrines.push((rec, entity_transform(e, origin, Vec3::ONE), uid));
                }
            }
            Placement::Waypoint => {
                if let Some(uid) = e.uid {
                    waypoints.push((rec, at, uid));
                }
            }
            Placement::Blocker => blockers.push((rec, at)),
            Placement::Breakable(s) => {
                let tf = entity_transform(e, origin, placed_scale(e, *s));
                breakables.push((ei as u32, rec, tf));
            }
            Placement::PhysicsProp(s) => {
                physics_props.push((rec, entity_transform(e, origin, placed_scale(e, *s))));
            }
            Placement::Door => doors.push((rec, entity_transform(e, origin, Vec3::ONE), e.uid)),
            Placement::SetPiece => {
                let yaw = e.rotation[6].atan2(e.rotation[8]);
                set_pieces.push((ei as u32, rec, at, yaw, e.uid));
            }
            Placement::Chest => {
                chests.push((ei as u32, rec, entity_transform(e, origin, Vec3::ONE)))
            }
            Placement::Other {
                nugget,
                light,
                decal,
                scenery: scenery_index,
            } => {
                if *nugget {
                    map_points.push((rec, entity_transform(e, origin, Vec3::ONE)));
                }
                if *light
                    && let Some(rec) = data.db.get_sym(rec)
                    && let Some(l) = light_from_record(rec, at)
                {
                    lights.push(l);
                    continue;
                }
                if *decal && let Some(t) = &level.terrain {
                    if let Some(rec) = data.db.get_sym(rec)
                        && let Some(d) = build_decal(rec, e, t, origin)
                    {
                        decals.push(d);
                    }
                    continue;
                }
                let Some(si) = *scenery_index else { continue };
                let s = &scenery[si as usize];
                // `TerrainPatch::CreateGeometry`: the paint's texel grid is
                // centred on floor(position + ½) in x / z.
                let patch = s.paintable.and_then(|angle| {
                    let p = e.terrain_patch()?;
                    let c = Vec2::new(e.position[0], e.position[2]) + Vec2::splat(0.5);
                    Some((p, angle, c.floor()))
                });
                objects.push(ObjectCpu {
                    scenery: si,
                    transform: entity_affine(e, origin, placed_scale(e, s.scale)),
                    patch,
                });
            }
        }
    }
    let nav = match &level.pathing {
        Some(p) => {
            let ch = gd_sim::nav::NavWorld::cell_height(p.tiles.iter().flatten());
            p.tiles
                .iter()
                .flatten()
                .filter_map(|t| gd_sim::nav::NavLayer::from_tile(t, ch))
                .collect()
        }
        None => Vec::new(),
    };
    let extent = level
        .terrain
        .as_ref()
        .map(|t| Vec3::new((t.width - 1) as f32, 0.0, (t.height - 1) as f32))
        .unwrap_or(Vec3::from(region.bbox.half) * 2.0);
    let water = level
        .water
        .as_ref()
        .map(|w| gd_render::water::build(w, level.terrain.as_ref(), origin))
        .unwrap_or_default();
    let effects = gd_render::fx::collect_placed(&level, data, origin);
    let surface_of = |record: &str| {
        data.db
            .get(record)
            .and_then(|r| r.str("surfaceType").map(gd_sim::surface::surface_type))
            .unwrap_or(gd_sim::surface::NO_SURFACE)
    };
    let ground =
        gd_sim::surface::Ground::new(level.terrain.as_ref(), level.water.as_ref(), surface_of);
    let sectors = level.sector_layers.map(|s| (extent, s));
    let heights = level.terrain.map(|t| (t.width, t.height, t.heights));
    Ok(LevelCpu {
        index,
        origin,
        terrain,
        terrain_mat: None,
        heights,
        ground,
        objects,
        scenery,
        nav,
        sectors,
        lights,
        decals,
        water,
        effects,
        proxies,
        npcs,
        chests,
        set_pieces,
        doors,
        breakables,
        physics_props,
        blockers,
        waypoints,
        shrines,
        sounds,
        patrol_points,
        placed: placed_objects,
        map_points,
    })
}

/// Polls the background level builds; a finished one's nav is in at once, its meshes start loading
/// and its GPU spawn is queued for [`spawn_levels`].
fn finish_levels(
    mut world: ResMut<StreamedMap>,
    mut nav: ResMut<Nav>,
    data: Res<GameData>,
    mut layers: ResMut<TerrainLayers>,
    grass: Res<gd_render::render::grass::GrassQuality>,
    mut cache: ResMut<ModelCache>,
    bodies: Res<gd_game_core::creature::BodyCache>,
) {
    layers.poll();
    if world.reading.is_empty() && world.building.is_empty() && world.composing.is_empty() {
        return;
    }
    let world = &mut *world;
    let mut parsed = Vec::new();
    world.reading.retain(|i, job| match job.poll() {
        Some(r) => {
            parsed.push((i, r));
            false
        }
        None => true,
    });
    // A parsed level builds at once while its terrain layers decode, each once however many levels need it.
    for (i, r) in parsed {
        match r {
            Ok(Parsed {
                level,
                region,
                layers: keys,
            }) => {
                layers.ensure(&data, &keys);
                let (data, high) = (*data, grass.0);
                world.building.insert(
                    i,
                    Job::spawn(move || build_level(level, &region, &data, None, high)),
                );
            }
            Err(e) => {
                warn!("level ", i, ": ", e);
                world.failed.insert(i);
            }
        }
    }
    let done: Vec<(usize, anvil_platform::error::Result<LevelCpu>)> = world
        .building
        .iter_mut()
        .filter_map(|(i, t)| t.poll().map(|r| (i, r)))
        .collect();
    for (i, r) in done {
        world.building.remove(&i);
        match r {
            Ok(cpu) => {
                world.composing.insert(i, cpu);
            }
            Err(e) => {
                warn!("level ", i, ": ", e);
                world.failed.insert(i);
            }
        }
    }
    // A built level whose layers are all in copies them into its terrain arrays and is final.
    let ready: Vec<usize> = world
        .composing
        .iter()
        .filter(|(_, cpu)| {
            cpu.terrain
                .as_ref()
                .is_none_or(|t| layers.ready(t.layer_keys()))
        })
        .map(|(i, _)| i)
        .collect();
    for i in ready {
        let mut cpu = world.composing.remove(&i).unwrap();
        if let Some(t) = &mut cpu.terrain {
            let keys: ArrayVec<Sym, 16> = t.layer_keys().collect();
            let mut bag = layers.lend(&keys, i as u32);
            t.compose(&data, &mut bag);
            layers.restore(bag);
        }
        nav.0.add(i as u64, core::mem::take(&mut cpu.nav));
        let (mut held, mut loading) = (Vec::new(), Vec::new());
        let mut requested = HashSet::default();
        for o in cpu
            .objects
            .iter()
            .filter(|o| requested.insert(cpu.scenery[o.scenery as usize].mesh.as_ptr()))
        {
            let mesh = cpu.scenery[o.scenery as usize].mesh;
            match cache.model_ready(&data, &bodies, mesh) {
                model::Ready::Done(m) => held.push(m),
                model::Ready::Loading => loading.push(mesh),
                model::Ready::Failed => {}
            }
        }
        drop(requested);
        let sectors = cpu.sectors.take();
        world.spawning.insert(
            i,
            SpawnJob {
                cpu,
                sectors,
                root: None,
                cursor: 0,
                acc: SpawnAcc::default(),
                decals: None,
                held,
                loading,
                textures: Vec::new(),
            },
        );
    }
}

/// Debug switches: `GD_NO_DECALS` / `GD_NO_TERRAIN` leave the decals / the terrain out (constant `false`
/// without `dev`); `terrain_ultra`: the terrain material's quality 3 (`gd_render::render::terrain::is_ultra`, false
/// without options).
#[derive(Clone, Copy, Default)]
pub struct LevelOpts {
    pub terrain_ultra: bool,
    #[cfg(feature = "dev")]
    no_decals: bool,
    #[cfg(feature = "dev")]
    no_terrain: bool,
}

impl LevelOpts {
    pub fn new(
        terrain_ultra: bool,
        #[cfg(feature = "dev")] h: &gd_game_core::hooks::RenderHooks,
    ) -> Self {
        Self {
            terrain_ultra,
            #[cfg(feature = "dev")]
            no_decals: h.no_decals,
            #[cfg(feature = "dev")]
            no_terrain: h.no_terrain,
        }
    }

    #[inline]
    pub fn no_decals(&self) -> bool {
        #[cfg(feature = "dev")]
        return self.no_decals;
        #[cfg(not(feature = "dev"))]
        false
    }

    #[inline]
    pub fn no_terrain(&self) -> bool {
        #[cfg(feature = "dev")]
        return self.no_terrain;
        #[cfg(not(feature = "dev"))]
        false
    }
}

/// Spawns a built level under a new root. `gameplay`: the world's levels (gameplay content goes to
/// gd-game through `LevelProxies`); without it only what is drawn (the main menu's scene).
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
pub fn spawn_level(
    mut cpu: LevelCpu,
    gameplay: bool,
    commands: &mut Commands,
    a: &mut CharAssets,
    terrain_mats: &mut Assets<TerrainMaterial>,
    decal_mats: &mut gd_render::decal::DecalMats,
    coll: &mut gd_game_actors::collision::WorldCollision,
    receivers: &mut gd_render::decal::DecalReceivers,
    opts: LevelOpts,
) -> Entity {
    let root = spawn_level_root(
        &mut cpu,
        gameplay,
        commands,
        &a.data,
        &mut a.meshes,
        &mut a.images,
        terrain_mats,
        &mut a.mats,
        &mut a.textures,
        opts,
    );
    if gameplay {
        attach_gameplay(commands, root, &mut cpu);
    }
    let mut acc = SpawnAcc::default();
    let terrain = cpu.terrain_mat.as_ref().map(|h| (h, cpu.origin));
    for o in &cpu.objects {
        let s = &cpu.scenery[o.scenery as usize];
        if let Some(m) = a.model(s.mesh) {
            spawn_object(
                o,
                s,
                &m,
                (&*a.models, &*a.msh),
                root,
                commands,
                &a.data,
                &mut a.meshes,
                &mut a.images,
                &mut a.mats,
                &mut a.textures,
                &mut acc,
                terrain,
                terrain_mats,
            );
        }
    }
    receivers.add_level(
        cpu.index,
        acc.receiving
            .iter()
            .map(|(p, m, tf)| (*p, mesh_of(&a.msh, m), *tf)),
    );
    let all = core::mem::take(&mut cpu.decals);
    let mut decals = if opts.no_decals() { Vec::new() } else { all }.into_iter();
    let far = Instant::now() + Duration::from_secs(3600);
    spawn_level_decals(
        &mut decals,
        far,
        root,
        commands,
        &a.data,
        &mut a.meshes,
        &mut a.images,
        decal_mats,
        &mut a.textures,
        receivers,
        None,
    );
    spawn_level_collision(
        cpu.index,
        cpu.origin,
        coll,
        &a.msh,
        cpu.heights,
        cpu.ground,
        acc,
    );
    root
}

type SceneryBox = (&'static str, Handle<Msh>, Affine3A);
type LosBox = (Handle<Msh>, Affine3A);

#[derive(Default)]
struct SpawnAcc {
    phys: Vec<SceneryBox>,
    floors: Vec<SceneryBox>,
    los: Vec<LosBox>,
    receiving: Vec<SceneryBox>,
    nobj: usize,
    /// A retextured scenery record's part materials by msh material, resolved once for the level's instances;
    /// indexed by the record's index in `LevelCpu::scenery` (grown on first use).
    retexed: Vec<Option<Vec<(u32, gd_render::render::material::PartMaterial)>>>,
}

/// A level whose GPU spawn is spread over frames ([`spawn_levels`]): the root once made, the object cursor
/// and accumulators, then the decals still to clip.
pub(crate) struct SpawnJob {
    cpu: LevelCpu,
    sectors: Option<(Vec3, gd_formats::map::sector::SectorLayers)>,
    root: Option<Entity>,
    cursor: usize,
    acc: SpawnAcc,
    /// The models of its objects already built, held until the level is spawned.
    held: Vec<Handle<model::ModelAsset>>,
    /// The meshes still loading in the background; each moves to `held` as it is built.
    loading: Vec<&'static str>,
    /// The decoded textures of the object or decal waiting at the cursor; cleared once it spawns.
    textures: Vec<Handle<Image>>,
    /// The decals still to clip; `None` until the objects are spawned and the receivers registered.
    decals: Option<anvil_platform::vec::IntoIter<DecalCpu>>,
}

/// Hands a level's gameplay content to gd-game (`LevelProxies`, `LevelPhysicsProps`). Only once the level is
/// in `Levels`: gd-game's cull systems unload whatever belongs to a level that is not loaded.
fn attach_gameplay(commands: &mut Commands, root: Entity, cpu: &mut LevelCpu) {
    commands.entity(root).put(gd_game::monsters::LevelProxies {
        level: cpu.index,
        proxies: core::mem::take(&mut cpu.proxies),
        npcs: core::mem::take(&mut cpu.npcs),
        chests: core::mem::take(&mut cpu.chests),
        set_pieces: core::mem::take(&mut cpu.set_pieces),
        doors: core::mem::take(&mut cpu.doors),
        breakables: core::mem::take(&mut cpu.breakables),
        blockers: core::mem::take(&mut cpu.blockers),
        waypoints: core::mem::take(&mut cpu.waypoints),
        shrines: core::mem::take(&mut cpu.shrines),
        sounds: core::mem::take(&mut cpu.sounds),
        patrol_points: core::mem::take(&mut cpu.patrol_points),
        placed: core::mem::take(&mut cpu.placed),
    });
    commands
        .entity(root)
        .put(gd_game_actors::physics_decoration::LevelPhysicsProps {
            level: cpu.index,
            props: core::mem::take(&mut cpu.physics_props),
        });
}

/// The level root and everything but the scenery objects. Consumes those fields of `cpu`, leaving the
/// gameplay content for [`attach_gameplay`] and the objects / decals / collision for the slices.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn spawn_level_root(
    cpu: &mut LevelCpu,
    gameplay: bool,
    commands: &mut Commands,
    data: &GameData,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    terrain_mats: &mut Assets<TerrainMaterial>,
    mats: &mut gd_render::render::material::MaterialAssets,
    textures: &mut Textures,
    opts: LevelOpts,
) -> Entity {
    let root = commands
        .spawn((Transform::IDENTITY, Visibility::default()))
        .id();
    for (record, at) in core::mem::take(&mut cpu.map_points)
        .into_iter()
        .filter(|_| gameplay)
    {
        let e = commands
            .spawn((gd_game_core::world::MapPoint { record }, at))
            .id();
        commands.entity(root).add_child(e);
    }
    if let Some(mut t) = cpu.terrain.take().filter(|_| !opts.no_terrain()) {
        gd_render::render::grass::spawn(
            commands,
            root,
            cpu.origin,
            core::mem::take(&mut t.grass),
            data,
            textures,
            images,
            meshes,
            mats,
        );
        let (chunks, mat) = t.material(cpu.origin, opts.terrain_ultra, images, &mats.defaults);
        let mat = terrain_mats.add(mat);
        cpu.terrain_mat = Some(mat.clone());
        for chunk in chunks {
            let e = commands
                .spawn((
                    Mesh3d(meshes.add(chunk.mesh)),
                    MeshMaterial3d(mat.clone()),
                    Transform::from_translation(cpu.origin),
                    anvil_scene::light::NotShadowCaster,
                    chunk.blocks,
                ))
                .id();
            commands.entity(root).add_child(e);
        }
    }
    for fx in &cpu.effects {
        let e = gd_render::fx::spawn_placed(commands, fx);
        commands.entity(root).add_child(e);
    }
    for w in core::mem::take(&mut cpu.water) {
        let e = commands
            .spawn((w, Transform::IDENTITY, Visibility::default()))
            .id();
        commands.entity(root).add_child(e);
    }
    for l in core::mem::take(&mut cpu.lights) {
        let id = spawn_light(commands, &l);
        commands.entity(root).add_child(id);
    }
    root
}

/// Spawns the scenery objects of `objects[*cursor..]` in order while their model is built; one whose mesh
/// cannot load is skipped. Stops at the first model or retexture still loading, or once `deadline` has
/// passed and `spawned` (this frame's objects across the levels) is not 0.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn spawn_level_objects(
    objects: &[ObjectCpu],
    scenery: &[SceneryRecord],
    cursor: &mut usize,
    deadline: Instant,
    spawned: &mut usize,
    root: Entity,
    commands: &mut Commands,
    data: &GameData,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    mats: &mut gd_render::render::material::MaterialAssets,
    cache: &mut ModelCache,
    bodies: &gd_game_core::creature::BodyCache,
    (models, msh_assets): (&Assets<model::ModelAsset>, &Assets<Msh>),
    textures: &mut Textures,
    held: &mut Vec<Handle<Image>>,
    acc: &mut SpawnAcc,
    terrain: Option<(&Handle<TerrainMaterial>, Vec3)>,
    terrain_mats: &mut Assets<TerrainMaterial>,
) {
    while let Some(o) = objects.get(*cursor) {
        if *spawned > 0 && Instant::now() >= deadline {
            return;
        }
        let s = &scenery[o.scenery as usize];
        match cache.model_ready(data, bodies, s.mesh) {
            model::Ready::Loading => return,
            model::Ready::Failed => {}
            model::Ready::Done(m) => {
                let asset = models.get(&m).unwrap();
                // This check's holds replace the last one's only after it took them again.
                let mut now = Vec::new();
                let ready = retex_ready(s, asset, msh_assets, data, mats, textures, &mut now);
                *held = now;
                if !ready {
                    return;
                }
                spawn_object(
                    o,
                    s,
                    &m,
                    (models, msh_assets),
                    root,
                    commands,
                    data,
                    meshes,
                    images,
                    mats,
                    textures,
                    acc,
                    terrain,
                    terrain_mats,
                );
                *spawned += 1;
                held.clear();
            }
        }
        *cursor += 1;
    }
}

/// Whether [`spawn_object`]'s retexture / reshade of `o` is ready without decoding on the game thread;
/// the decoded textures go into `held`.
fn retex_ready(
    s: &SceneryRecord,
    m: &model::ModelAsset,
    msh_assets: &Assets<Msh>,
    data: &GameData,
    mats: &mut gd_render::render::material::MaterialAssets,
    textures: &mut Textures,
    held: &mut Vec<Handle<Image>>,
) -> bool {
    let Some(rt) = &s.retex else {
        return true;
    };
    let mut ready = true;
    for (mi, (_, def)) in m.part_materials.iter().zip(&m.parts) {
        let Some(msh) = m.msh_material(msh_assets, *mi) else {
            continue;
        };
        let (base, bump) = rt.textures(*mi as usize);
        ready &= mats.variant_ready(
            data,
            def,
            msh,
            m.mesh,
            rt.reshade(*mi as usize),
            base,
            bump,
            textures,
            held,
        );
    }
    ready
}

#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn spawn_object(
    o: &ObjectCpu,
    s: &SceneryRecord,
    m: &Handle<model::ModelAsset>,
    (models, msh_assets): (&Assets<model::ModelAsset>, &Assets<Msh>),
    root: Entity,
    commands: &mut Commands,
    data: &GameData,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    mats: &mut gd_render::render::material::MaterialAssets,
    textures: &mut Textures,
    acc: &mut SpawnAcc,
    terrain: Option<(&Handle<TerrainMaterial>, Vec3)>,
    terrain_mats: &mut Assets<TerrainMaterial>,
) {
    let asset = models.get(m).unwrap();
    let msh = msh_assets.get(&asset.msh).unwrap();
    acc.nobj += 1;
    acc.los.push((asset.msh.clone(), o.transform));
    if s.solid {
        acc.phys.push((s.mesh, asset.msh.clone(), o.transform));
    } else {
        acc.floors.push((s.mesh, asset.msh.clone(), o.transform));
    }
    if s.decals {
        acc.receiving.push((s.mesh, asset.msh.clone(), o.transform));
    }
    // The root's `Transform` is identity, so an object's placement is its own world frame. One that does not
    // move never changes it: it and its parts are placed here, outside propagation's per-frame scan.
    let local = Transform::from_matrix(Mat4::from(o.transform));
    let placed = GlobalTransform::from(local);
    let mut spawn = commands.spawn((local, placed, Visibility::default()));
    if !s.moves() {
        spawn.insert(StaticTransform);
    }
    let e = spawn.id();
    let parts = match &s.retex {
        Some(rt) => {
            let si = o.scenery as usize;
            if acc.retexed.len() <= si {
                acc.retexed.resize_with(si + 1, || None);
            }
            let materials = acc.retexed[si].get_or_insert_with(|| {
                let mut out: Vec<(u32, gd_render::render::material::PartMaterial)> = Vec::new();
                for (mi, (_, def)) in asset.part_materials.iter().zip(&asset.parts) {
                    if out.iter().any(|(k, _)| k == mi) {
                        continue;
                    }
                    let (base, bump) = rt.textures(*mi as usize);
                    let Some(mat_msh) = asset.msh_material(msh_assets, *mi) else {
                        continue;
                    };
                    let h = mats.reshade(
                        data,
                        def,
                        mat_msh,
                        asset.mesh,
                        rt.reshade(*mi as usize),
                        textures,
                        images,
                    );
                    out.push((*mi, mats.retexture(data, &h, base, bump, textures, images)));
                }
                out
            });
            model::spawn_model_with(commands, e, models, m, |mi, d| {
                materials
                    .iter()
                    .find(|(k, _)| *k == mi)
                    .map_or_else(|| d.clone(), |(_, m)| m.clone())
            })
        }
        None => model::spawn_model_with(commands, e, models, m, |_, d| d.clone()),
    };
    if !s.moves() {
        for p in &parts {
            commands.entity(*p).insert((StaticTransform, placed));
        }
    }
    if !s.casts_shadows {
        for p in &parts {
            commands
                .entity(*p)
                .insert(anvil_scene::light::NotShadowCaster);
        }
    }
    if let (Some((paint, angle, centre)), Some((level_mat, origin))) = (&o.patch, terrain) {
        let rotation = Mat3::from_cols(
            o.transform.matrix3.x_axis.normalize_or_zero().into(),
            o.transform.matrix3.y_axis.normalize_or_zero().into(),
            o.transform.matrix3.z_axis.normalize_or_zero().into(),
        );
        let half = Vec2::new(paint.width as f32, paint.depth as f32) * 0.5;
        let corner = origin + (*centre - half).extend(0.0).xzy();
        if let Some(mesh) = gd_render::render::terrain::patch_mesh(msh, rotation, *angle)
            && let Some(mat) = terrain_mats.get(level_mat).and_then(|level| {
                gd_render::render::terrain::patch_material(level, paint, corner, images)
            })
        {
            let p = commands
                .spawn((
                    Mesh3d(meshes.add(mesh)),
                    MeshMaterial3d(terrain_mats.add(mat)),
                    Transform::IDENTITY,
                    anvil_scene::light::NotShadowCaster,
                    gd_render::render::gbuffer_blend::GBufferBlend::TerrainPatch,
                ))
                .id();
            commands.entity(e).add_child(p);
        }
    }
    if let Some(p) = &s.periodic {
        commands.entity(e).put(p.clone());
    }
    if let Some(a) = &s.anims {
        commands.entity(e).put(*a);
    }
    // A static object's mesh-attached effects hide while it is faded (`Actor::SetTransparency(Frustum)`).
    let mut effects = Vec::new();
    if s.moves() {
        gd_render::fx::spawn_mesh_attachments(commands, data, asset, e);
    } else {
        for fx in gd_render::fx::mesh_attached(asset, o.transform) {
            let id = gd_render::fx::spawn_placed(commands, &fx);
            commands.entity(root).add_child(id);
            effects.push(id);
        }
        for (record, at) in gd_render::fx::mesh_lights(asset) {
            if let Some(l) = data
                .db
                .get_sym(record)
                .and_then(|rec| light_from_record(rec, o.transform.transform_point3(at)))
            {
                let id = spawn_light(commands, &l);
                commands.entity(root).add_child(id);
            }
        }
    }
    if let Some(d) = s.described.clone() {
        commands.entity(e).put(d);
    }
    if let Some(mut f) = s.floater.clone() {
        let (lo, hi) = msh.bounding_box.unwrap_or_default();
        let (mut min, mut max) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for i in 0..8 {
            let c = Vec3::new(
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            );
            let w = Vec3::from(o.transform.transform_point3a(c.into()));
            (min, max) = (min.min(w), max.max(w));
        }
        f.place(o.transform.translation.y, min, max);
        commands.entity(e).put(f);
    }
    if let Some(mut st) = s.see_through.and_then(|max| {
        gd_render::see_through::SeeThrough::new(max, msh, o.transform, &parts, &asset.part_sections)
    }) {
        st.effects = effects;
        commands.entity(e).insert(st);
    }
    commands.entity(root).add_child(e);
}

/// Clips and spawns the level's decals in order while `deadline` has not passed (at least one a frame);
/// true once none is left. With `held` (streaming), a decal whose textures are still decoding stops the
/// slice; without it they decode on the spot.
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn spawn_level_decals(
    decals: &mut anvil_platform::vec::IntoIter<DecalCpu>,
    deadline: Instant,
    root: Entity,
    commands: &mut Commands,
    data: &GameData,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    decal_mats: &mut gd_render::decal::DecalMats,
    textures: &mut Textures,
    receivers: &gd_render::decal::DecalReceivers,
    mut held: Option<&mut Vec<Handle<Image>>>,
) -> bool {
    let mut done = 0;
    loop {
        if done > 0 && Instant::now() >= deadline {
            return false;
        }
        if let (Some(held), Some(next)) = (held.as_deref_mut(), decals.as_slice().first()) {
            // This check's holds replace the last one's only after it took them again.
            let mut now = Vec::new();
            let ready = gd_render::decal::textures_ready(&next.rec, data, textures, &mut now);
            *held = now;
            if !ready {
                return false;
            }
        }
        let Some(mut d) = decals.next() else {
            return true;
        };
        done += 1;
        // `Decal::InitialUpdate`: meshes of levels loaded later are not added.
        if !d.rec.terrain_only {
            receivers.gather(
                &mut d.patch,
                d.centre,
                gd_render::decal::extent(d.width, d.height, false),
                &d.rec,
                false,
            );
        }
        let Some(mesh) = d.patch.build(d.centre, d.axis, d.width, d.height) else {
            continue;
        };
        let mesh = meshes.add(mesh);
        let fade = d.rec.timing.animated().then_some(None);
        for e in gd_render::decal::spawn(
            commands, &d.rec, mesh, data, textures, images, decal_mats, fade,
        ) {
            commands
                .entity(e)
                .insert((gd_render::decal::LevelDecal, Visibility::default()))
                .insert(ChildOf(root));
        }
    }
}

fn spawn_level_collision(
    index: usize,
    origin: Vec3,
    coll: &mut gd_game_actors::collision::WorldCollision,
    meshes: &Assets<Msh>,
    heights: Option<(u32, u32, Vec<f32>)>,
    ground: gd_sim::surface::Ground,
    acc: SpawnAcc,
) {
    debug!(
        "level ",
        index,
        ": ",
        acc.nobj,
        " objects, ",
        acc.phys.len(),
        " with physics"
    );
    coll.add_level(index, origin, heights, meshes, acc.phys.into_iter());
    coll.add_surfaces(index, meshes, acc.floors.into_iter());
    coll.add_los_boxes(index, meshes, acc.los.into_iter());
    coll.add_ground(index, ground);
}

/// The streaming spawn's time a frame: [`spawn_levels`] stops spawning objects and clipping decals once
/// it has run this long (after at least one of each). Outside gameplay
/// ([`gd_render::model::LoadFast`]) the slice widens: no gameplay needs the frame time.
const SPAWN_BUDGET: Duration = Duration::from_millis(3);

/// Drains the streaming spawn queue a bounded slice per frame: the new level roots (one at least, more
/// while the slice has time) plus the scenery objects whose models are built, in order, then the level's
/// decals, within [`SPAWN_BUDGET`] (widened while [`gd_render::model::LoadFast`] holds).
#[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
fn spawn_levels(
    mut world: ResMut<StreamedMap>,
    mut levels: ResMut<Levels>,
    mut commands: Commands,
    data: Res<GameData>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut terrain_mats: ResMut<Assets<TerrainMaterial>>,
    mut decal_mats: gd_render::decal::DecalMats,
    mut mats: gd_render::render::material::MaterialAssets,
    (mut cache, bodies, models, msh, options): (
        ResMut<ModelCache>,
        Res<gd_game_core::creature::BodyCache>,
        Res<Assets<model::ModelAsset>>,
        Res<Assets<Msh>>,
        Option<Res<gd_game_core::options::GameOptions>>,
    ),
    mut textures: ResMut<Textures>,
    mut coll: ResMut<gd_game_actors::collision::WorldCollision>,
    mut receivers: ResMut<gd_render::decal::DecalReceivers>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    fast: Option<Res<gd_render::model::LoadFast>>,
    mut keys: Local<Vec<usize>>,
) {
    let opts = LevelOpts::new(
        options.is_some_and(|o| gd_render::render::terrain::is_ultra(&o)),
        #[cfg(feature = "dev")]
        &hooks.render,
    );
    if world.spawning.is_empty() {
        return;
    }
    keys.clear();
    keys.extend(world.spawning.keys());
    keys.unstable_sort();
    let budget = if fast.is_some_and(|f| f.0) {
        Duration::from_millis(12)
    } else {
        SPAWN_BUDGET
    };
    let deadline = Instant::now() + budget;
    let mut spawned = 0;
    let mut rooted = false;
    let mut finished = Vec::new();
    for &i in keys.iter() {
        let Some(job) = world.spawning.get_mut(&i) else {
            continue;
        };
        job.loading
            .retain(|p| match cache.model_ready(&data, &bodies, p) {
                model::Ready::Done(m) => {
                    job.held.push(m);
                    false
                }
                model::Ready::Loading => true,
                model::Ready::Failed => false,
            });
        if job.root.is_none() {
            // At least one new level root a frame; more only while the slice has time left.
            if rooted && Instant::now() >= deadline {
                continue;
            }
            // Its grass layers' textures decode in the background first.
            if let Some(t) = job.cpu.terrain.as_ref().filter(|_| !opts.no_terrain()) {
                let mut ready = true;
                for g in &t.grass.batches {
                    ready &= textures.ready(&data, g.texture);
                }
                if !ready {
                    continue;
                }
            }
            job.root = Some(spawn_level_root(
                &mut job.cpu,
                true,
                &mut commands,
                &data,
                &mut meshes,
                &mut images,
                &mut terrain_mats,
                &mut mats,
                &mut textures,
                opts,
            ));
            rooted = true;
        }
        let root = job.root.unwrap();
        if job.cursor < job.cpu.objects.len() {
            spawn_level_objects(
                &job.cpu.objects,
                &job.cpu.scenery,
                &mut job.cursor,
                deadline,
                &mut spawned,
                root,
                &mut commands,
                &data,
                &mut meshes,
                &mut images,
                &mut mats,
                &mut cache,
                &bodies,
                (&*models, &*msh),
                &mut textures,
                &mut job.textures,
                &mut job.acc,
                job.cpu.terrain_mat.as_ref().map(|h| (h, job.cpu.origin)),
                &mut terrain_mats,
            );
        }
        if job.cursor < job.cpu.objects.len() {
            continue;
        }
        let decals = job.decals.get_or_insert_with(|| {
            receivers.add_level(
                i,
                job.acc
                    .receiving
                    .iter()
                    .map(|(p, m, tf)| (*p, mesh_of(&msh, m), *tf)),
            );
            let all = core::mem::take(&mut job.cpu.decals);
            if opts.no_decals() { Vec::new() } else { all }.into_iter()
        });
        if spawn_level_decals(
            decals,
            deadline,
            root,
            &mut commands,
            &data,
            &mut meshes,
            &mut images,
            &mut decal_mats,
            &mut textures,
            &receivers,
            Some(&mut job.textures),
        ) {
            finished.push(i);
        }
    }
    for i in finished {
        let Some(mut job) = world.spawning.remove(&i) else {
            continue;
        };
        let root = job.root.unwrap();
        attach_gameplay(&mut commands, root, &mut job.cpu);
        let (index, origin) = (job.cpu.index, job.cpu.origin);
        spawn_level_collision(
            index,
            origin,
            &mut coll,
            &msh,
            job.cpu.heights,
            job.cpu.ground,
            job.acc,
        );
        levels.add(i, root, origin, job.sectors);
    }
}

fn build_patrol_groups(
    instance_groups: Res<gd_game::unique::InstanceGroups>,
    mut groups: ResMut<gd_game_actors::patrol::PatrolGroups>,
) {
    if groups.built {
        return;
    }
    groups.built = true;
    let list: Vec<gd_sim::patrol::Group> = instance_groups
        .0
        .iter()
        .filter(|g| {
            g.kind == gd_sim::patrol::PATROL_POINTS
                || g.kind == gd_sim::patrol::PROXY_PATROLLERS
                || g.kind == gd_sim::patrol::UNIFIED_ENTITIES
        })
        .map(|g| gd_sim::patrol::Group {
            name: g.name.clone(),
            kind: g.kind.clone(),
            id: g.group_id,
            entities: g.entries.iter().map(|e| e.uid).collect(),
            children: g.links.clone(),
        })
        .collect();
    info!("patrol: ", list.len(), " groups");
    groups.groups = gd_sim::patrol::PatrolGroups::new(list);
}

/// Opens a Crucible or custom game's map from the menu, before its session begins: the session's mod is
/// mounted (`Game::LoadModMap`), the map is opened, then the menu's streamed levels are dropped and the
/// opened map installed. On error the menu's world is left as it was.
/// PORT: the engine reports "Couldn't load world" after unloading the old world; here the map is opened
/// first.
pub fn open_session_map(
    world: &mut World,
    choice: &gd_game_core::session::Choice,
) -> Result<(), String> {
    if let Err(e) = gd_game::session::set_mod_data(world, Some(choice.mod_name())) {
        anvil_platform::error!("menu: mod ", choice.mod_name(), ": ", e);
        return Err(format!("mod ", choice.mod_name(), " does not mount"));
    }
    if !world.resource::<GameData>().vfs.exists(choice.map_path()) {
        gd_game::session::set_mod_data(world, None).unwrap_or_default();
        return Err(format!(
            choice.map_path(),
            " is not in the mod ",
            choice.mod_name(),
            " or the game"
        ));
    }
    #[cfg(feature = "dev")]
    let gd_map = world
        .resource::<gd_game_core::hooks::Hooks>()
        .session
        .map
        .as_deref();
    #[cfg(not(feature = "dev"))]
    let gd_map = None;
    let map = open_world_map(world.resource::<GameData>(), gd_map, choice);
    let map = match map {
        Ok(map) => map,
        Err(e) => {
            anvil_platform::error!("menu: open ", choice.map_path(), ": ", e);
            gd_game::session::set_mod_data(world, None).unwrap_or_default();
            return Err(format!("could not open ", choice.map_path()));
        }
    };
    world.insert_resource(choice.clone());
    drop_streamed_levels(world);
    install_world(world, map);
    Ok(())
}

/// Despawns the levels streamed so far and the partial roots of the levels still spawning; their nav, collision
/// and decal receivers go with them.
fn drop_streamed_levels(world: &mut World) {
    let mut roots: Vec<Entity> = world
        .resource::<gd_game_core::levels::Levels>()
        .loaded
        .values()
        .copied()
        .collect();
    if let Some(mut map) = world.get_resource_mut::<StreamedMap>() {
        roots.extend(map.spawning.drain().filter_map(|(_, job)| job.root));
    }
    for e in roots {
        if let Ok(e) = world.get_entity_mut(e) {
            e.despawn();
        }
    }
    world.insert_resource(Nav::default());
    world.insert_resource(gd_game_actors::collision::WorldCollision::default());
    world.insert_resource(gd_render::decal::DecalReceivers::default());
}
