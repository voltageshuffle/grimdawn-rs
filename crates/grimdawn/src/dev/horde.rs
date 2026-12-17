//! `GD_BENCH=horde[-<n>]`: the stress scene of the frame-time benchmark ([`super::bench`]): `n` monsters (default
//! [`DEFAULT_N`]) fighting each other in the bare test arena. Every monster runs the real paths: spawn
//! (`monsters::spawn_state`), AI (anger, targeting, pathing, steering, skills), combat, death (`combat::kill`: death
//! animation, gibs, loot rolls, kill messages) and corpse removal.
//! - The monsters are [`POOL`] records (melee, ranged, casters, large and fast ones) at random nav points of the
//!   arena, each on one of [`TEAMS`] teams hostile to the other teams and to the player.
//! - Every [`ORDER_EVERY`] s, [`ORDER_SHARE`] of them get a random order: walk to a random point (home moved, fight
//!   given up) or attack a random foe of another team (anger).
//! - Every [`WAVE_EVERY`] s a kill wave kills [`KILL_SHARE`] of them; half a period later a respawn wave refills to
//!   `n` in one frame. The two waves fall on separate frames, so the benchmark times each.
//!
//! PORT (benchmark only): horde corpses last at most [`CORPSE_SECS`] and each kill wave removes the ground items of
//! the wave before; the game keeps both for minutes, which would grow the scene for the whole run.
//!
//! Seeded ([`SEED`]): the same scene every run. [`Horde`] holds each frame's kills, spawns and orders; the benchmark
//! reads and clears them per frame.
use crate::prelude::*;
use gd_game_actors::combat::MonsterAi;
use gd_game_core::combat::Dead;
use gd_game_core::monsters::{FactionPack, Monster};
use gd_rules::Rng;

pub const DEFAULT_N: u32 = 2000;

/// Melee, ranged, casters, large and fast monsters.
const POOL: [&str; 20] = [
    "records/creatures/enemies/zombie_a01.dbr",
    "records/creatures/enemies/skeleton_a01.dbr",
    "records/creatures/enemies/humanoutlaw_melee_a01.dbr",
    "records/creatures/enemies/humanoutlaw_ranged_a01.dbr",
    "records/creatures/enemies/groblea_shaman_a01.dbr",
    "records/creatures/enemies/groblea_ranged_a01.dbr",
    "records/creatures/enemies/humanchthonic_cultist_a01.dbr",
    "records/creatures/enemies/dranghoul_a01.dbr",
    "records/creatures/enemies/spidergianta_a01.dbr",
    "records/creatures/enemies/boar_a01.dbr",
    "records/creatures/enemies/raptora_ranged_a01.dbr",
    "records/creatures/enemies/troll_a01.dbr",
    "records/creatures/enemies/wendigo_a01.dbr",
    "records/creatures/enemies/golemrock_a01.dbr",
    "records/creatures/enemies/ghost_a01.dbr",
    "records/creatures/enemies/wraith_a01.dbr",
    "records/creatures/enemies/harpy_a01.dbr",
    "records/creatures/enemies/aetherialphantom_a01.dbr",
    "records/creatures/enemies/beetle_a01.dbr",
    "records/creatures/enemies/rifthound_swamp_a01.dbr",
];

/// Teams: faction indices `TEAM_BASE..TEAM_BASE + TEAMS`, each friend to itself only.
const TEAMS: u32 = 4;
const TEAM_BASE: usize = 20;
const ORDER_EVERY: f32 = 0.5;
const ORDER_SHARE: f32 = 0.1;
const WAVE_EVERY: f32 = 2.0;
const KILL_SHARE: f32 = 0.25;
/// A kill-wave death overkills (gibs) with this chance.
const GIB_SHARE: f32 = 0.3;
const CORPSE_SECS: f32 = 5.0;
/// Spawn and walk targets stay this far inside the arena's edge (`testworld`: 48 m half side).
const HALF: f32 = 44.0;
const SEED: u32 = 0x5EED_0001;

/// `n` of a `horde[-<n>]` scene name.
pub fn size(scene: &str) -> Option<u32> {
    match scene.strip_prefix("horde")? {
        "" => Some(DEFAULT_N),
        rest => rest.strip_prefix('-')?.parse().ok(),
    }
}

pub(super) fn plugin(app: &mut App, n: u32) {
    app.insert_resource(Horde {
        n,
        ready: false,
        alive: 0,
        killed: 0,
        spawned: 0,
        ordered: 0,
        clock: 0.0,
        order_clock: 0.0,
        respawned: false,
        rng: Rng(SEED),
        serial: 0,
    })
    .add_systems(
        Update,
        (join_teams, spawn, orders, kill_wave, short_corpses)
            .chain()
            .run_if(in_state(gd_ui::state::session::AppState::InGame)),
    );
}

pub struct Horde {
    pub n: u32,
    /// The first fill is in.
    pub ready: bool,
    /// Live horde monsters at the last spawn check.
    pub alive: u32,
    /// This frame's kills, spawns and orders (cleared by the benchmark).
    pub killed: u32,
    pub spawned: u32,
    pub ordered: u32,
    /// Seconds since the last kill wave; the respawn wave is due at half of [`WAVE_EVERY`].
    clock: f32,
    order_clock: f32,
    respawned: bool,
    rng: Rng,
    /// Spawn serial (the proxy slot index).
    serial: u32,
}
anvil_ecs::resources!(Horde);

impl Horde {
    #[inline]
    fn below(&mut self, n: u32) -> u32 {
        self.rng.next() % n
    }

    /// A walkable spot of the arena: random points until one has nav ground (8 tries).
    fn point(&mut self, nav: &gd_game_actors::nav::Nav) -> Option<Vec3> {
        let c = super::testworld::CENTER;
        for _ in 0..8 {
            let x = c.x + (self.rng.unit() * 2.0 - 1.0) * HALF;
            let z = c.z + (self.rng.unit() * 2.0 - 1.0) * HALF;
            if let Some(y) = nav.0.ground([x, c.y + 50.0, z]) {
                return Some(Vec3::new(x, y, z));
            }
        }
        None
    }
}

/// A horde monster and its team.
struct HordeFoe(u8);
anvil_ecs::components!(HordeFoe);

/// A fresh monster's AI takes its team's pack (`spawn_state` inserts the AI through commands, so a frame later).
fn join_teams(mut fresh: Query<(&HordeFoe, &mut MonsterAi), Added<HordeFoe>>) {
    for (team, mut ai) in &mut fresh {
        let mine = TEAM_BASE + team.0 as usize;
        ai.faction = Some(FactionPack::new(
            mine,
            |t| if t == mine { 1.0 } else { -1.0 },
        ));
    }
}

/// The first fill, then each respawn wave (half a wave period after a kill wave): spawns the missing monsters at once.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn spawn(
    time: Res<RealTime>,
    mut horde: ResMut<Horde>,
    mut commands: Commands,
    live: Query<(), (With<HordeFoe>, Without<Dead>)>,
    nav: Res<gd_game_actors::nav::Nav>,
    mut assets: gd_render::character::CharAssets,
    (rules, progress, loaded, factions, mut profiles): (
        Option<Res<gd_game_core::rules::CombatRules>>,
        Option<Res<gd_game_core::progress::PlayerProgress>>,
        Option<Res<gd_game_core::session::LoadedCharacter>>,
        Option<Res<gd_game_core::factions::PlayerFactions>>,
        ResMut<gd_game_core::combat::Profiles>,
    ),
) {
    let (Some(rules), Some(_)) = (rules, progress.as_ref()) else {
        return;
    };
    horde.clock += time.delta_secs();
    horde.alive = live.iter().len() as u32;
    let due = !horde.ready || (!horde.respawned && horde.clock >= WAVE_EVERY * 0.5);
    if !due {
        return;
    }
    horde.respawned = true;
    let level = gd_game::monsters::current_player_level(progress.as_deref(), loaded.as_deref());
    let missing = horde.n.saturating_sub(horde.alive);
    for _ in 0..missing {
        let Some(at) = horde.point(&nav) else {
            continue;
        };
        let record = Sym::new(POOL[horde.below(POOL.len() as u32) as usize]);
        let m = gd_game_core::monsters::MonsterState {
            record,
            class: gd_game::monsters::class_of(assets.data.db, record),
            level,
            position: at,
            yaw: horde.rng.unit() * core::f32::consts::TAU,
            variant: horde.below(3),
            alive: true,
            pending: false,
            scale: None,
            in_dungeon: false,
        };
        let serial = horde.serial;
        horde.serial = serial.wrapping_add(1);
        if let Some(e) = gd_game::monsters::spawn_state(
            &mut commands,
            &assets.data,
            &mut assets.bodies,
            &mut assets.msh,
            &rules,
            factions.as_deref(),
            &mut profiles,
            &m,
            (usize::MAX, 0, 9000 + serial as usize),
            &[],
        ) {
            let team = horde.below(TEAMS) as u8;
            commands.entity(e).put(HordeFoe(team));
            horde.spawned += 1;
        }
    }
    if !horde.ready {
        horde.ready = true;
        info!("horde: ", horde.spawned, " monsters in");
    }
}

/// Every [`ORDER_EVERY`]: [`ORDER_SHARE`] of the live monsters walk to a random point or attack a random foe.
fn orders(
    time: Res<RealTime>,
    mut horde: ResMut<Horde>,
    nav: Res<gd_game_actors::nav::Nav>,
    mut foes: Query<(Entity, &HordeFoe, &mut MonsterAi), Without<Dead>>,
    mut live: Local<Vec<(Entity, u8)>>,
) {
    horde.order_clock += time.delta_secs();
    if horde.order_clock < ORDER_EVERY {
        return;
    }
    horde.order_clock = 0.0;
    live.clear();
    live.extend(foes.iter().map(|(e, t, _)| (e, t.0)));
    if live.len() < 2 {
        return;
    }
    let count = (live.len() as f32 * ORDER_SHARE) as u32;
    let len = live.len() as u32;
    for _ in 0..count {
        let (e, team) = live[horde.below(len) as usize];
        let walk = horde.rng.next() & 1 == 0;
        let to = if walk { horde.point(&nav) } else { None };
        let foe = if walk {
            None
        } else {
            // A random monster of another team (4 tries; same team only by bad luck).
            (0..4)
                .map(|_| live[horde.below(len) as usize])
                .find(|f| f.1 != team)
        };
        // SAFETY: `live` was filled from `foes` this run and nothing despawned since.
        let (_, _, mut ai) = unsafe { foes.get_mut(e).unwrap_unchecked() };
        match (to, foe) {
            (Some(p), _) => {
                ai.home = p;
                ai.give_up = true;
                ai.enemy = None;
                ai.anger.clear();
            }
            (_, Some((f, _))) => ai.add_anger(f, 1000.0),
            _ => continue,
        }
        horde.ordered += 1;
    }
}

/// Every [`WAVE_EVERY`]: kills [`KILL_SHARE`] of the live monsters through the real death path and removes the
/// ground items the wave before left.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn kill_wave(
    mut horde: ResMut<Horde>,
    mut commands: Commands,
    mut foes: Query<
        (
            Entity,
            &Transform,
            &mut gd_game_core::character::Character,
            &mut gd_game_core::combat::Combatant,
            &Monster,
        ),
        (With<HordeFoe>, Without<Dead>),
    >,
    items: Query<Entity, With<gd_game::loot::GroundItem>>,
    mut states: ResMut<gd_game_core::monsters::ProxyStates>,
    mut killed: gd_game_actors::combat::KillWriter,
    mut last_items: Local<Vec<Entity>>,
) {
    if horde.clock < WAVE_EVERY {
        return;
    }
    horde.clock = 0.0;
    horde.respawned = false;
    for (e, tf, mut ch, mut cb, m) in &mut foes {
        if horde.rng.unit() >= KILL_SHARE {
            continue;
        }
        cb.life = 0.0;
        if horde.rng.unit() < GIB_SHARE {
            commands.entity(e).put(gd_game_actors::combat::Overkill);
        }
        gd_game_actors::combat::kill(
            &mut commands,
            e,
            tf.translation,
            Some(&mut ch),
            Some(m),
            false,
            &mut states,
            &mut killed,
            None,
        );
        horde.killed += 1;
    }
    for &e in last_items.iter() {
        commands.entity(e).try_despawn();
    }
    last_items.clear();
    last_items.extend(items.iter());
}

/// Horde corpses last at most [`CORPSE_SECS`] (module doc).
fn short_corpses(mut dead: Query<&mut Dead, With<HordeFoe>>) {
    for mut d in &mut dead {
        if d.timer > CORPSE_SECS {
            d.timer = CORPSE_SECS;
        }
    }
}
