//! Headless test harness: an `App` with the gameplay systems and no window, renderer or input, stepped with a
//! fixed time step so runs are deterministic.
//!
//! ```ignore
//! let Some(mut game) = TestGame::new_character("Tester", false, false) else { return }; // GD_SKIP_DATA_TESTS=1
//! let p = game.spawn_player();
//! game.step();
//! let skills = game.app.world().get::<EffectiveSkills>(p).unwrap();
//! ```
//!
//! Session state lives in each app's resources, so tests in one binary do not affect each other; the
//! read-only [`GameData`] is opened once per binary ([`data`]). Each game saves into its own temp [`SaveDir`].
//!
//! A test's character is a new one ([`TestGame::new_character`]) or one the port saved
//! ([`TestGame::save_now`], loaded with [`TestGame::with_save`]). Without the game the constructors panic, or
//! return None under `GD_SKIP_DATA_TESTS=1`.
use crate::prelude::*;
use crate::session;
use core::time::Duration;
use gd_formats::msh::Mesh as Msh;
use gd_formats::save::gdc::Gdc;
use gd_game_core::character::{CharCold, Character, CharacterParts, character_for};
use gd_game_core::data::GameData;
use gd_game_core::player::Player;
use gd_game_core::progress::PlayerProgress;
use gd_game_core::rules::CombatRules;
use gd_game_core::session::{Choice, LoadedCharacter, SaveDir, mode_for};
use gd_sim::equip::WeaponType;

pub use gd_formats::testdata::TempDir;

pub const FRAME: Duration = Duration::from_millis(16);

/// The random seed of a [`TestGame`] unless one is given.
pub const SEED: u64 = 1;

/// An app running [`crate::GameLogicPlugin`] over `data`; every `update()` advances time by [`FRAME`]. The
/// schedules run on the calling thread (the only executor), so the thread-local [`gd_game_core::rng`] seeded with
/// `seed` gives every random draw.
pub fn headless_app(data: GameData, seed: u64) -> App {
    gd_game_core::rng::seed(seed);
    let mut app = App::new();
    #[cfg(feature = "dev")]
    app.insert_resource(gd_game_core::hooks::Hooks::from_lookup(|_| None));
    // Never the player's save folder, never one shared by parallel tests.
    let save = TempDir::new("gd-game-save");
    app.insert_resource(SaveDir(save.path().to_owned()))
        .insert_resource(SaveDirGuard(save));
    app.add_plugins((
        (
            anvil_appcore::TaskPoolPlugin,
            anvil_app::frame::FrameCountPlugin,
            anvil_app::time::TimePlugin,
        ),
        anvil_scene::transform::TransformPlugin,
        crate::GameLogicPlugin,
    ))
    .insert_resource(data)
    .add_systems(Update, rearm_player.after(gd_game_core::player::PlayerSet));
    app.world_mut().resource_mut::<RealTime>().fix_step(FRAME);
    app
}

/// The installed game's archives and database, opened once per test binary. Panics when the game is missing
/// unless `GD_SKIP_DATA_TESTS=1` (then None).
pub fn data() -> Option<GameData> {
    static DATA: anvil_platform::sync::Once<GameData> = anvil_platform::sync::Once::new();
    let root = gd_formats::testdata::game()?;
    Some(*DATA.call_once(|| GameData::open(&root).ok().expect("open the game data")))
}

/// The first inventor blueprint by record name with reagents, each naming at least one item. Sorted: the
/// database's name index has no stable order.
pub fn first_blueprint(db: &gd_formats::vfs::Database) -> gd_sim::items::crafting::Blueprint {
    use gd_sim::items::crafting::Blueprint;
    let mut names: Vec<&str> = db
        .names()
        .filter(|n| n.contains("/crafting/blueprints/"))
        .collect();
    names.sort_unstable();
    names
        .into_iter()
        .filter_map(|n| {
            db.get(n)
                .filter(|r| gd_sim::items::crafting::formula_valid(db, r))
                .and_then(|r| Blueprint::load(n, r))
        })
        .find(|bp| {
            !bp.reagents.is_empty() && bp.reagents.iter().all(|(names, _)| !names.is_empty())
        })
        .expect("a blueprint")
}

/// Keeps a [`TestGame`]'s save folder alive.
struct SaveDirGuard(#[allow(dead_code)] TempDir);
anvil_ecs::resources!(SaveDirGuard);

pub struct TestGame {
    pub app: App,
}

impl TestGame {
    /// A session with the character saved at `path` ([`Self::save_now`]), on its difficulty and mode.
    pub fn with_save(path: &str) -> Option<Self> {
        Self::start(Some(path), Start::default())
    }

    /// [`Self::with_save`] started on `difficulty` (0..=2; `veteran`: Veteran on Normal, Ultimate Veteran on
    /// Ultimate).
    pub fn with_save_mode(path: &str, difficulty: usize, veteran: bool) -> Option<Self> {
        Self::start(
            Some(path),
            Start {
                mode: Some((difficulty, veteran)),
                ..Start::default()
            },
        )
    }

    /// A session with a new character.
    pub fn new_character(name: &str, female: bool, hardcore: bool) -> Option<Self> {
        Self::start(
            None,
            Start {
                name: name.to_owned(),
                female,
                hardcore,
                ..Start::default()
            },
        )
    }

    /// [`Self::new_character`] ("Tester", male, softcore) with the random draws seeded by `seed`.
    pub fn new_character_seeded(seed: u64) -> Option<Self> {
        Self::start(
            None,
            Start {
                seed,
                ..Start::default()
            },
        )
    }

    /// A Crucible session (`maps/survivalworld_a.map`, ...) with a new character. It turns the Crucible data
    /// overlay on for the shared [`data`]: only for a test binary whose tests all run in the Crucible.
    pub fn crucible(arena: &str) -> Option<Self> {
        Self::start(
            None,
            Start {
                survival: Some(arena.to_owned()),
                ..Start::default()
            },
        )
    }

    /// [`Self::crucible`] on game `difficulty` (0..=2: Aspirant, Challenger, Gladiator).
    pub fn crucible_mode(arena: &str, difficulty: usize) -> Option<Self> {
        Self::start(
            None,
            Start {
                survival: Some(arena.to_owned()),
                mode: Some((difficulty, false)),
                ..Start::default()
            },
        )
    }

    fn start(save: Option<&str>, start: Start) -> Option<Self> {
        let data = data()?;
        let gdc = save.map(|path| {
            Gdc::parse(&anvil_platform::fs::read(path).ok().expect("read the save"))
                .unwrap_or_else(|_| panic!())
        });
        let Start {
            seed,
            survival,
            mode,
            name,
            female,
            hardcore,
        } = start;
        let saved_mode = gdc.as_ref().map_or((0, false), mode_for);
        let mut app = headless_app(data, seed);
        let (difficulty, veteran) = mode.unwrap_or(saved_mode);
        let choice = match &gdc {
            Some(gdc) => Choice {
                save: save.map(str::to_owned),
                name: gdc.header.name.clone(),
                female: gdc.header.sex == 0,
                hardcore,
                survival,
                custom: None,
            },
            None => Choice {
                save: None,
                name,
                female,
                hardcore,
                survival,
                custom: None,
            },
        };
        session::begin(
            &mut app.world_mut().commands(),
            choice,
            gdc,
            difficulty,
            veteran,
        );
        app.world_mut().flush();
        let mut game = TestGame { app };
        game.step();
        Some(game)
    }

    /// This game's own save folder, empty at the start.
    pub fn save_dir(&self) -> String {
        self.app.world().resource::<SaveDir>().0.clone()
    }

    /// Saves the character now (one frame; the player must be spawned) and returns its `player.gdc` for
    /// [`Self::with_save`].
    pub fn save_now(&mut self) -> String {
        self.app.world_mut().write_message(crate::save::SaveRequest);
        self.step();
        let name = self.app.world().resource::<Choice>().name.clone();
        let folder = anvil_platform::path::join(&self.save_dir(), "main");
        let folder = anvil_platform::path::join(&folder, &text!("_", name));
        anvil_platform::path::join(&folder, "player.gdc")
    }

    /// Flat walkable ground around `center` (± `half` m).
    pub fn flat_ground(&mut self, center: Vec3, half: f32) {
        let layers = gd_game_actors::nav::flat_layers(center, half);
        self.app
            .world_mut()
            .resource_mut::<gd_game_actors::nav::Nav>()
            .0
            .add(u64::MAX, layers);
    }

    pub fn step(&mut self) {
        self.app.update();
    }

    pub fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.step();
        }
    }

    /// Spawns the loaded character's player entity (gameplay components only, without the account unlocks
    /// file and hooks) and runs a frame.
    pub fn spawn_player(&mut self) -> Entity {
        let world = self.app.world_mut();
        let data = *world.resource::<GameData>();
        let rules = world.resource::<CombatRules>().0.clone();
        let gdc = world.get_resource::<LoadedCharacter>().map(|c| c.0.clone());
        let female = world.resource::<Choice>().female;
        let spawn = gd_game_actors::player::spawn_data(
            &mut world.resource_mut::<Profiles>(),
            &data,
            &rules,
            gdc.as_ref(),
            female,
            |_| {},
        )
        .expect("player profile");
        let character =
            world.resource_scope(|_, mut meshes: Mut<anvil_scene::assets::Assets<Msh>>| {
                player_character(&data, &mut meshes, gdc.as_ref(), spawn.female)
            });
        let e = world
            .spawn((
                spawn.bundle,
                character,
                gd_game_actors::movement::MovePath::default(),
                Transform::default(),
            ))
            .id();
        self.step();
        e
    }

    /// Runs frames until `done` holds (at most `max`); returns the frames run.
    pub fn run_until(
        &mut self,
        max: usize,
        mut done: impl FnMut(&mut World) -> bool,
    ) -> Option<usize> {
        for n in 1..=max {
            self.step();
            if done(self.app.world_mut()) {
                return Some(n);
            }
        }
        None
    }

    /// Spawns a monster of `record` at `level` standing at `at` as a level proxy spawns it, and runs a frame.
    pub fn spawn_monster(&mut self, record: &str, level: i32, at: Vec3) -> Entity {
        let world = self.app.world_mut();
        let data = *world.resource::<GameData>();
        let factions = world
            .get_resource::<gd_game_core::factions::PlayerFactions>()
            .cloned();
        let m = gd_game_core::monsters::MonsterState {
            record: Sym::new(record),
            class: crate::monsters::class_of(data.db, Sym::new(record)),
            level,
            position: at,
            yaw: 0.0,
            variant: 1,
            alive: true,
            pending: false,
            scale: None,
            in_dungeon: false,
        };
        // `meshes` is the innermost scope: a scope's end applies the commands, whose insert observers read it.
        type Meshes = anvil_scene::assets::Assets<gd_formats::msh::Mesh>;
        let e = world.resource_scope(|world, rules: Mut<CombatRules>| {
            world.resource_scope(
                |world, mut bodies: Mut<gd_game_core::creature::BodyCache>| {
                    world.resource_scope(
                        |world, mut profiles: Mut<gd_game_core::combat::Profiles>| {
                            world.resource_scope(|world, mut meshes: Mut<Meshes>| {
                                let mut commands = world.commands();
                                crate::monsters::spawn_state(
                                    &mut commands,
                                    &data,
                                    &mut bodies,
                                    &mut meshes,
                                    &rules,
                                    factions.as_ref(),
                                    &mut profiles,
                                    &m,
                                    (usize::MAX, 0, 0),
                                    &[],
                                )
                            })
                        },
                    )
                },
            )
        });
        // Applied outside the resource scopes: the insert observers read `Assets<Msh>`.
        world.flush();
        let e = e.expect("monster spawns");
        self.step();
        e
    }

    pub fn player(&mut self) -> Entity {
        self.app
            .world_mut()
            .query_filtered::<Entity, With<Player>>()
            .iter(self.app.world())
            .next()
            .expect("one player")
    }

    /// Clicks `target`: the `PlayerOrder::Interact` a click sends, applied on the next step.
    pub fn interact(&mut self, target: Entity) {
        self.app
            .world_mut()
            .write_message(gd_game_core::player_orders::PlayerOrder::Interact(target));
    }

    pub fn profiles(&self) -> &gd_game_core::combat::Profiles {
        self.app.world().resource()
    }

    /// `e`'s combat profile.
    pub fn profile(&self, e: Entity) -> &gd_sim::actor::Profile {
        &self.profiles()[self.get::<gd_game_core::combat::Combatant>(e).profile]
    }

    pub fn get<C: Component>(&self, e: Entity) -> &C {
        self.app.world().get::<C>(e).unwrap_or_else(|| panic!())
    }

    pub fn get_mut<C: Component<Mutability = anvil_ecs::component::Mutable>>(
        &mut self,
        e: Entity,
    ) -> Mut<'_, C> {
        self.app
            .world_mut()
            .get_mut::<C>(e)
            .unwrap_or_else(|| panic!())
    }

    /// `f` over the story runtime, taken out of the world meanwhile (the world has no mutable non-send access).
    pub fn with_story<R>(
        &mut self,
        f: impl FnOnce(&mut gd_game_core::story::StoryRuntime) -> R,
    ) -> R {
        let world = self.app.world_mut();
        let mut rt = world
            .remove_non_send::<gd_game_core::story::StoryRuntime>()
            .expect("a story runtime");
        let r = f(&mut rt);
        world.insert_non_send(rt);
        r
    }

    pub fn progress(&self) -> &PlayerProgress {
        self.app.world().resource::<PlayerProgress>()
    }

    pub fn data(&self) -> GameData {
        *self.app.world().resource::<GameData>()
    }

    /// Writes the [`gd_game_actors::combat::MonsterKilled`] of a level `level` monster of `record`, with its baked class
    /// and the experience for the player's current level.
    pub fn kill(
        &mut self,
        record: &str,
        level: i32,
        position: Vec3,
        entity: Entity,
        killer: Option<Entity>,
    ) {
        let w = self.app.world_mut();
        let level_now = w
            .get_resource::<PlayerProgress>()
            .map_or(1, |p| p.progress.level);
        let k = gd_game_actors::combat::MonsterKilled::new(
            w.resource::<GameData>().db,
            w.resource::<gd_game_core::session::GameMode>().0,
            level_now,
            Sym::new(record),
            level,
            entity,
            position,
            killer.map(|k| (k, None)),
        );
        w.write_message(k);
    }

    pub fn rules(&self) -> gd_sim::actor::Rules {
        self.app.world().resource::<CombatRules>().0.clone()
    }
}

struct Start {
    seed: u64,
    survival: Option<String>,
    mode: Option<(usize, bool)>,
    /// A new character's name, sex and hardcore flag (a save's header gives them).
    name: String,
    female: bool,
    hardcore: bool,
}

impl Default for Start {
    fn default() -> Self {
        Start {
            seed: SEED,
            survival: None,
            mode: None,
            name: "Tester".to_owned(),
            female: false,
            hardcore: false,
        }
    }
}

/// The player's animation state: the player record's body mesh and the hand state of the save's active
/// weapon set.
fn player_character(
    data: &GameData,
    meshes: &mut anvil_scene::assets::Assets<Msh>,
    gdc: Option<&Gdc>,
    female: bool,
) -> CharacterParts {
    let record = gd_game_core::player::player_record(female);
    let rec = data.db.get(record).expect("player record");
    let mesh = rec.str("mesh").expect("player mesh");
    let body = meshes.add(
        Msh::parse(
            &data
                .vfs
                .read(&gd_formats::vfs::normalize(mesh))
                .ok()
                .expect("player mesh file"),
        )
        .ok()
        .expect("player mesh parses"),
    );
    let weapon = |k: usize| {
        let inv = gdc?.inventory.data.as_ref()?;
        let set = &inv.weapons[if inv.use_alternate != 0 { 1 } else { 0 }];
        let item = &set.slots.get(k)?.item;
        data.db
            .get(&item.base_name)
            .and_then(|r| WeaponType::from_class(r.class))
    };
    let scale = gd_game_core::creature::record_scale(rec);
    character_for(
        data,
        rec,
        meshes,
        body,
        weapon(0),
        weapon(1),
        true,
        scale,
        1,
    )
}

/// The renderer's part the headless app lacks (the binary's `rebuild_body` → `Character::rearm`): new attached weapons
/// (`EquipManager::GetHandState`, `Character::SetAnimation`) switch the player's animation set, so a sifted-off
/// off-hand weapon (`WeaponSet__Sift`) leaves the one-handed set, as the sheet's attacks per second reads it.
fn rearm_player(
    mut changed: MessageReader<gd_game_core::inventory::EquipmentChanged>,
    data: Res<GameData>,
    inv: Option<Res<gd_game_core::inventory::Inventory>>,
    mut players: Query<(&mut Character, &mut CharCold), With<Player>>,
) {
    let Some(ev) = changed.read().last() else {
        return;
    };
    let (Some(inv), Ok((mut c, mut cold))) = (inv, players.get_mut(ev.player)) else {
        return;
    };
    let worn = |i: usize| {
        inv.is_attached(i)
            .then(|| inv.equipped[i].as_ref())
            .flatten()
    };
    let class = |it: &gd_formats::save::item::Item| data.db.get(&it.base_name).map(|r| r.class);
    use gd_formats::inventory::EquipSlot;
    use gd_game_core::inventory::slot_index;
    let right = worn(slot_index(EquipSlot::MainHand)).and_then(|it| {
        let own = class(it).and_then(WeaponType::from_class);
        gd_sim::equip::hand_state_right(data.db, it, own)
    });
    let left = worn(slot_index(EquipSlot::OffHand))
        .and_then(class)
        .filter(|c| gd_formats::inventory::hand_types(c).1 != 0)
        .and_then(WeaponType::from_class);
    let hand = gd_sim::equip::HandState::from_weapons(right, left);
    if hand != c.hand {
        let rec = data.db.get_sym(c.record).expect("player record");
        let set = gd_game_core::character::anim_set_for(&data, rec, hand);
        c.rearm(&mut cold, hand, set);
    }
}
