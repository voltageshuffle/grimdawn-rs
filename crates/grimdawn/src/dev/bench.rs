//! `GD_BENCH=<scene>[@<out.json>]`: the frame-time benchmark. Each scene isolates one cost; all but `world` fill
//! the bare test arena ([`super::testworld`], `GD_TESTWORLD=bench`) around the idle player with a fixed camera:
//! - `fx`: a grid of looping ambient fire / smoke effects (particle simulation, particle draws, effect lights).
//! - `shadows`: tree and wall casters among shadow-casting campfire lights (sun cascades, point-shadow maps).
//! - `geometry`: a large field of level meshes, most of it outside the view (culling, draw submission).
//! - `chars`: idle animated monsters (animation, skinning, character draws).
//! - `world`: a new character's start in the real world (terrain, water, grass, decals, level lights).
//! - `horde[-<n>]`: `n` monsters fighting, ordered around, killed and respawned in waves ([`super::horde`]).
//!
//! Vsync is forced off. Once the scene is in (`world`: the streamed area around the player is loaded; `horde`: its
//! first fill) and [`SETTLE_SECS`] passed, [`WARMUP`] frames run, then [`RECORD`] frames are measured: the wall time
//! between frame starts, its CPU part (wall minus the time blocked on the GPU fence, acquire and present) and the GPU
//! time (timestamps, first to last pass). p50 / p99 / mean / max of each go to `<out.json>` (default
//! `target/bench/<scene>.json`), then the game exits. Also there: hitches, and entities, heap and resident set at the
//! first and last measured frame; `horde` adds its counts and kill / respawn / other frame times. `scripts/bench`
//! runs the scenes on the profiling build.
use crate::prelude::*;
use anvil_platform::time::Instant;
use anvil_scene::window::PresentMode;
use gd_game_core::data::GameData;
use gd_game_core::hooks::Hooks;
use gd_render::fx::EffectSpec;
use gd_render::gfx::driver::GfxRenderer;

pub const WARMUP: u32 = 300;
pub const RECORD: u32 = 1000;
/// Seconds after the scene is in before warm-up: background texture and mesh loads finish.
const SETTLE_SECS: f32 = 3.0;

const FX: [&str; 6] = [
    "fx/particlesystems/ambient/pfx_firelarge_01.pfx",
    "fx/particlesystems/ambient/pfx_firebrazierlarge_01.pfx",
    "fx/particlesystems/ambient/pfx_firecampfire_smoldering_01.pfx",
    "fx/particlesystems/ambient/pfx_firewallaethersoft_large_01.pfx",
    "fx/particlesystems/ambient/pfx_firemedium_lowparticle_01.pfx",
    "fx/particlesystems/ambient/pfx_fireblue_lg01.pfx",
];
/// The `fx` grid: side × side effects, this far apart.
const FX_SIDE: i32 = 12;
const FX_STEP: f32 = 1.6;

/// Meshes that need no level retexture (the swamp trees' moss cards do).
const CASTERS: [&str; 6] = [
    "level art/flora/trees/treeapple_01a.msh",
    "level art/flora/trees/treeaspengreen_1a.msh",
    "level art/flora/trees/treeapple_01b.msh",
    "level art/buildings/barn/barndestroyed_wall8m_stda01.msh",
    "level art/flora/trees/treeaspengreen_2a.msh",
    "level art/buildings/barn/barndilapidated_wall16m_windowa01.msh",
];
const LIGHTS: [&str; 3] = [
    "records/fx/lights/light_firecamplg01.dbr",
    "records/fx/lights/light_firebrazierlarge01.dbr",
    "records/fx/lights/light_firebarrel01.dbr",
];
/// The `shadows` field: side × side casters this far apart, a light in every other gap.
const SHADOW_SIDE: i32 = 8;
const SHADOW_STEP: f32 = 4.5;

const GEOMETRY: [&str; 12] = [
    "level art/flora/trees/treeapple_01a.msh",
    "level art/flora/trees/treeapple_01b.msh",
    "level art/flora/trees/treeapple_01c.msh",
    "level art/flora/trees/treeaspendead_1a.msh",
    "level art/flora/trees/treeaspengreen_1a.msh",
    "level art/flora/trees/treeaspengreen_1b.msh",
    "level art/flora/trees/treeaspengreen_2a.msh",
    "level art/flora/trees/treeaspengreen_3a.msh",
    "level art/buildings/barn/barndestroyed_wall8m_stda01.msh",
    "level art/buildings/barn/barndestroyed_wall16m_doora01.msh",
    "level art/buildings/barn/barndilapidated_wall16m_peaka01.msh",
    "level art/buildings/barn/barndestroyed_wall8m_windowa01.msh",
];
/// The `geometry` field: side × side meshes this far apart (the whole 96 m arena).
const GEOMETRY_SIDE: i32 = 30;
const GEOMETRY_STEP: f32 = 3.1;

const FOES: [&str; 4] = [
    "records/creatures/enemies/zombie_a01.dbr",
    "records/creatures/enemies/beast/barghest_a01.dbr",
    "records/creatures/enemies/aetherial/aetherial_01.dbr",
    "records/creatures/enemies/human/bandit_a01.dbr",
];
const CHARS: u32 = 200;

pub(super) fn plugin(app: &mut App) {
    if app.world().resource::<Hooks>().render.bench.is_none() {
        return;
    }
    if let Some(n) = super::horde::size(scene_of(app.world().resource::<Hooks>()).0) {
        super::horde::plugin(app, n);
    }
    app.init_resource::<Bench>()
        .add_systems(First, measure)
        .add_systems(Update, spawn_scene)
        .add_systems(PostUpdate, no_vsync)
        .add_systems(Last, census.run_if(|b: Res<Bench>| b.done));
}

fn scene_of(hooks: &Hooks) -> (&str, Option<&str>) {
    let spec = hooks.render.bench.as_deref().unwrap_or_default();
    spec.split_once('@')
        .map_or((spec, None), |(scene, out)| (scene, Some(out)))
}

#[derive(Default)]
struct Bench {
    /// When the scene was complete (`None`: not yet).
    ready: Option<Instant>,
    spawned: bool,
    /// The results are written; the game exits after this frame.
    done: bool,
}
anvil_ecs::resources!(Bench);

/// Logs what the entities are at the end: the archetype count and the largest archetypes with their components.
fn census(world: &mut World) {
    use anvil_ecs::archetype::ArchetypeId;
    let archetypes = world.archetypes();
    let mut top: Vec<(u32, usize)> = (0..archetypes.len())
        .filter_map(|i| archetypes.get(ArchetypeId::new(i)).map(|a| (a.len(), i)))
        .filter(|&(n, _)| n > 0)
        .collect();
    top.unstable_sort_by_key(|a| core::cmp::Reverse(a.0));
    info!("bench: census: ", top.len(), " archetypes in use");
    let mut line = String::new();
    for &(n, i) in top.iter().take(10) {
        let Some(a) = archetypes.get(ArchetypeId::new(i)) else {
            continue;
        };
        line.clear();
        for &c in a.components() {
            if let Some(info) = world.components().get_info(c) {
                fmt!(line, ' ', info.name());
            }
        }
        info!("bench: census: ", n, line);
    }
}

fn no_vsync(mut window: ResMut<Window>) {
    if window.present_mode != PresentMode::AutoNoVsync {
        window.present_mode = PresentMode::AutoNoVsync;
    }
}

/// Fills the arena once the player stands in it (`world`: waits for the streamed area), places the camera and
/// marks the scene ready.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn spawn_scene(
    hooks: Res<Hooks>,
    mut bench: ResMut<Bench>,
    mut commands: Commands,
    player: Query<&Transform, With<gd_game_core::player::Player>>,
    mut cams: Query<&mut gd_game_core::camera::GameCamera>,
    world: Option<Res<gd_world::StreamedMap>>,
    layout: Option<Res<gd_game_core::save::MapLayout>>,
    levels: Res<gd_game_core::levels::Levels>,
    (data, mut assets): (Res<GameData>, gd_render::character::CharAssets),
    (rules, progress, loaded, factions, mut profiles): (
        Option<Res<gd_game_core::rules::CombatRules>>,
        Option<Res<gd_game_core::progress::PlayerProgress>>,
        Option<Res<gd_game_core::session::LoadedCharacter>>,
        Option<Res<gd_game_core::factions::PlayerFactions>>,
        ResMut<gd_game_core::combat::Profiles>,
    ),
    horde: Option<Res<super::horde::Horde>>,
) {
    if bench.ready.is_some() {
        return;
    }
    let Some(ptf) = player.single() else { return };
    let base = ptf.translation;
    let (scene, _) = scene_of(&hooks);
    if !bench.spawned {
        bench.spawned = true;
        let mut model = |commands: &mut Commands, path: &str, tf: Transform| {
            let Some(m) = assets.model(path) else {
                error!("bench: no model ", path);
                return;
            };
            let placed = GlobalTransform::from(tf);
            let root = commands
                .spawn((tf, placed, Visibility::default(), StaticTransform))
                .id();
            for p in assets.spawn_model_with(commands, root, &m, |_, d| d.clone()) {
                commands.entity(p).insert((StaticTransform, placed));
            }
        };
        let yaw = |i: i32| Quat::from_rotation_y(i as f32 * 2.399_963);
        match scene {
            "fx" => {
                for i in 0..FX_SIDE * FX_SIDE {
                    let (x, z) = (i % FX_SIDE, i / FX_SIDE);
                    let off = Vec3::new(
                        (x as f32 - (FX_SIDE - 1) as f32 * 0.5) * FX_STEP,
                        0.0,
                        (z as f32 - (FX_SIDE - 1) as f32 * 0.5) * FX_STEP,
                    );
                    commands.spawn((
                        EffectSpec::pfx(gd_formats::sym::Sym::new(FX[i as usize % FX.len()])),
                        Transform::from_translation(base + off),
                        Visibility::default(),
                    ));
                }
            }
            "shadows" => {
                let half = (SHADOW_SIDE - 1) as f32 * 0.5;
                for i in 0..SHADOW_SIDE * SHADOW_SIDE {
                    let (x, z) = (i % SHADOW_SIDE, i / SHADOW_SIDE);
                    let p = base
                        + Vec3::new(
                            (x as f32 - half) * SHADOW_STEP,
                            0.0,
                            (z as f32 - half) * SHADOW_STEP,
                        );
                    if p.distance_squared(base) < 4.0 {
                        continue;
                    }
                    let tf = Transform::from_translation(p).with_rotation(yaw(i));
                    model(&mut commands, CASTERS[i as usize % CASTERS.len()], tf);
                    if x % 2 == 0 && z % 2 == 0 {
                        let at = p + Vec3::new(SHADOW_STEP * 0.5, 1.5, SHADOW_STEP * 0.5);
                        let rec = LIGHTS[(i / 2) as usize % LIGHTS.len()];
                        match data
                            .db
                            .get(rec)
                            .and_then(|r| gd_render::render::lights::light_from_record(r, at))
                        {
                            Some(l) => {
                                gd_render::render::lights::spawn_light(&mut commands, &l);
                            }
                            None => error!("bench: no light ", rec),
                        }
                    }
                }
            }
            "geometry" => {
                let half = (GEOMETRY_SIDE - 1) as f32 * 0.5;
                for i in 0..GEOMETRY_SIDE * GEOMETRY_SIDE {
                    let (x, z) = (i % GEOMETRY_SIDE, i / GEOMETRY_SIDE);
                    let p = base
                        + Vec3::new(
                            (x as f32 - half) * GEOMETRY_STEP,
                            0.0,
                            (z as f32 - half) * GEOMETRY_STEP,
                        );
                    if p.distance_squared(base) < 4.0 {
                        continue;
                    }
                    let tf = Transform::from_translation(p).with_rotation(yaw(i));
                    model(&mut commands, GEOMETRY[i as usize % GEOMETRY.len()], tf);
                }
            }
            "chars" => {
                let (Some(rules), Some(_)) = (rules, progress.as_ref()) else {
                    bench.spawned = false;
                    return;
                };
                let level =
                    gd_game::monsters::current_player_level(progress.as_deref(), loaded.as_deref());
                for i in 0..CHARS {
                    let a = (i % 24) as f32 * 2.399_963 + (i / 24) as f32 * 0.7;
                    let r = 4.0 + (i / 24) as f32 * 2.5;
                    let record = Sym::new(FOES[i as usize % FOES.len()]);
                    let m = gd_game_core::monsters::MonsterState {
                        record,
                        class: gd_game::monsters::class_of(data.db, record),
                        level,
                        position: base + Vec3::new(a.cos() * r, 0.0, a.sin() * r),
                        yaw: a,
                        variant: i % 3,
                        alive: true,
                        pending: false,
                        scale: None,
                        in_dungeon: false,
                    };
                    if let Some(e) = gd_game::monsters::spawn_state(
                        &mut commands,
                        &data,
                        &mut assets.bodies,
                        &mut assets.msh,
                        &rules,
                        factions.as_deref(),
                        &mut profiles,
                        &m,
                        (usize::MAX, 0, 9000 + i as usize),
                        &[],
                    ) {
                        commands.entity(e).put(gd_game_core::world::Dummy);
                    }
                }
            }
            "world" => {}
            s if super::horde::size(s).is_some() => {}
            other => {
                error!("bench: unknown scene ", other);
            }
        }
        // The default view, or the one `GD_CAM_YAW` / `GD_CAM_DIST` name (a spot of the real world).
        for mut c in &mut cams {
            c.yaw = hooks
                .render
                .cam_yaw
                .map_or(gd_game_core::camera::DEFAULT_YAW, f32::to_radians);
            c.wanted_yaw = c.yaw;
            c.zoom = None;
            c.distance = hooks.render.cam_dist.unwrap_or(c.distance_default);
        }
    }
    if scene == "world"
        && !world
            .as_deref()
            .zip(layout.as_deref())
            .is_some_and(|(w, m)| !levels.loaded.is_empty() && w.area_ready(&m.0, &levels, base))
    {
        return;
    }
    if horde.is_some_and(|h| !h.ready) {
        return;
    }
    info!("bench: scene ", scene, " in");
    bench.ready = Some(Instant::now());
}

/// The sample vectors are sized up front: a growth reallocation inside a measured frame would show in the max.
struct Samples {
    frames: u32,
    last: Option<Instant>,
    wall: Vec<f32>,
    cpu: Vec<f32>,
    gpu: Vec<f32>,
    /// Per measured frame (`horde`): bit 0 a kill wave ran in it, bit 1 a respawn wave.
    tags: Vec<u8>,
    /// `horde` totals over the measured frames; `alive` summed per frame.
    alive: u64,
    kills: u32,
    spawns: u32,
    orders: u32,
    start: Option<Snapshot>,
}

impl Default for Samples {
    fn default() -> Self {
        let frames = || Vec::with_capacity(RECORD as usize);
        Self {
            frames: 0,
            last: None,
            wall: frames(),
            cpu: frames(),
            gpu: frames(),
            tags: Vec::with_capacity(RECORD as usize),
            alive: 0,
            kills: 0,
            spawns: 0,
            orders: 0,
            start: None,
        }
    }
}

/// What the scene holds at the first and the last measured frame.
#[derive(Clone, Copy)]
struct Snapshot {
    entities: usize,
    /// Engine heap: live (small blocks out + large blocks' pages) and allocator-kept free, MiB.
    heap_mb: f32,
    free_mb: f32,
    rss_mb: f64,
}

impl Snapshot {
    fn take(entities: usize) -> Self {
        let h = anvil_platform::heap::stats();
        let mb = |b: usize| b as f32 / (1024.0 * 1024.0);
        Self {
            entities,
            heap_mb: mb(h.small + h.large),
            free_mb: mb(h.free),
            rss_mb: super::memory::rss_mb(),
        }
    }
}

/// Times every frame from the start of the previous one: settle, warm up, record, write, exit. Runs in `First`, so
/// the horde counts it takes are the previous frame's, the one `wall` spans.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn measure(
    hooks: Res<Hooks>,
    mut bench: ResMut<Bench>,
    renderer: Option<ResMut<GfxRenderer>>,
    all: Query<()>,
    window: Res<Window>,
    horde: Option<ResMut<super::horde::Horde>>,
    mut s: Local<Samples>,
    mut exit: MessageWriter<AppExit>,
) {
    let now = Instant::now();
    let wall = s.last.map(|l| now.duration_since(l));
    s.last = Some(now);
    let waves = horde.map(|mut h| {
        let w = (h.killed, h.spawned, h.ordered, h.alive);
        (h.killed, h.spawned, h.ordered) = (0, 0, 0);
        w
    });
    let Some(mut renderer) = renderer else { return };
    let (gpu, blocked) = renderer.frame_timing();
    let Some(ready) = bench.ready else { return };
    if ready.elapsed().as_secs_f32() < SETTLE_SECS {
        return;
    }
    s.frames += 1;
    if s.frames <= WARMUP {
        return;
    }
    let Some(wall) = wall else { return };
    if s.start.is_none() {
        s.start = Some(Snapshot::take(all.iter().len()));
    }
    let ms = |d: anvil_platform::time::Duration| d.as_secs_f32() * 1000.0;
    s.wall.push(ms(wall));
    s.cpu.push(ms(wall.saturating_sub(blocked)));
    if let Some(g) = gpu {
        s.gpu.push(g);
    }
    if let Some((k, sp, o, alive)) = waves {
        s.tags.push(u8::from(k > 0) | u8::from(sp > 0) << 1);
        s.kills += k;
        s.spawns += sp;
        s.orders += o;
        s.alive += u64::from(alive);
    }
    if s.wall.len() < RECORD as usize {
        return;
    }
    let (start, end) = (
        s.start.unwrap_or(Snapshot::take(0)),
        Snapshot::take(all.iter().len()),
    );
    let (scene, out) = scene_of(&hooks);
    let path = out.map_or_else(|| format!("target/bench/", scene, ".json"), str::to_owned);
    let horde = (!s.tags.is_empty()).then(|| {
        let (mut kill, mut spawn, mut quiet) = (Vec::new(), Vec::new(), Vec::new());
        for (&w, &t) in s.wall.iter().zip(&s.tags) {
            match t {
                0 => quiet.push(w),
                t if t & 1 != 0 => kill.push(w),
                _ => spawn.push(w),
            }
        }
        format!(
            ",\"horde\":",
            '{',
            "\"alive_mean\":",
            Fixed(s.alive as f64 / s.tags.len() as f64, 1),
            ",\"kills\":",
            s.kills,
            ",\"spawns\":",
            s.spawns,
            ",\"orders\":",
            s.orders,
            ",\"kill_frame_ms\":",
            stats(&mut kill),
            ",\"spawn_frame_ms\":",
            stats(&mut spawn),
            ",\"quiet_frame_ms\":",
            stats(&mut quiet),
            '}'
        )
    });
    let over_33 = s.wall.iter().filter(|&&w| w > 1000.0 / 30.0).count();
    let frame = stats(&mut s.wall);
    let p50 = s.wall[s.wall.len().div_ceil(2) - 1];
    let over_2x = s.wall.iter().filter(|&&w| w > 2.0 * p50).count();
    let pair = |a: f32, b: f32| format!('[', Fixed(a, 1), ',', Fixed(b, 1), ']');
    let json = format!(
        '{',
        "\"scene\":\"",
        scene,
        "\",\"width\":",
        window.physical_size().x,
        ",\"height\":",
        window.physical_size().y,
        ",\"frames\":",
        s.wall.len(),
        ",\"entities\":",
        end.entities,
        ",\"entities_start\":",
        start.entities,
        ",\"heap_mb\":",
        pair(start.heap_mb, end.heap_mb),
        ",\"heap_free_mb\":",
        pair(start.free_mb, end.free_mb),
        ",\"rss_mb\":",
        pair(start.rss_mb as f32, end.rss_mb as f32),
        ",\"hitches_33ms\":",
        over_33,
        ",\"hitches_2x\":",
        over_2x,
        ",\"frame_ms\":",
        frame,
        ",\"cpu_ms\":",
        stats(&mut s.cpu),
        ",\"gpu_ms\":",
        stats(&mut s.gpu),
        horde.as_deref().unwrap_or(""),
        '}',
        "\n"
    );
    if let Some((dir, _)) = path.rsplit_once('/')
        && let Err(e) = anvil_platform::fs::create_dir_all(dir)
    {
        error!("bench: creating ", dir, ": ", e);
    }
    bench.done = true;
    match anvil_platform::fs::write(&path, json.as_bytes()) {
        Ok(()) => info!("bench: ", path, ": ", json),
        Err(e) => error!("bench: writing ", path, ": ", e),
    }
    exit.write(AppExit::Success);
}

/// `{"p50":..,"p99":..,"mean":..,"max":..}` of `v` (nearest rank; sorts it).
fn stats(v: &mut [f32]) -> String {
    if v.is_empty() {
        return "null".into();
    }
    v.unstable_sort_by(f32::total_cmp);
    let rank = |q: f32| v[((q * v.len() as f32).ceil() as usize).clamp(1, v.len()) - 1];
    let mean = v.iter().sum::<f32>() / v.len() as f32;
    format!(
        '{',
        "\"p50\":",
        Fixed(rank(0.5), 3),
        ",\"p99\":",
        Fixed(rank(0.99), 3),
        ",\"mean\":",
        Fixed(mean, 3),
        ",\"max\":",
        Fixed(v[v.len() - 1], 3),
        '}'
    )
}
