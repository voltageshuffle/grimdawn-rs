//! Dev tools, compiled only with the `dev` feature (`cargo dev`, docs/running.md): the `GD_*` hooks
//! ([`gd_game_core::hooks`], which exists only with `dev`) are read from the environment and these exist:
//! screenshots ([`autoshot`]), the session census (`audit`, with the `audit` feature), exit cycles ([`exit_cycles`]), the memory audit
//! ([`memory`]), the test arena ([`testworld`]), the character scene ([`chars`]), the effect checks ([`fx`],
//! registered here unless `GD_NO_FX`), the frame-time benchmark ([`bench`]), the model viewer (`GD_MODELS`),
//! the frame-time log (`GD_FPS`), the path test (`GD_PATH_TEST`), the scripted mouse ([`mouse`], `GD_MOUSE`) and the
//! fixed pointer (`GD_HOVER`, [`hover_pointer`]). A build without `dev` has none of them, no hooks and no hook
//! read: the scripted test systems next to the systems they drive are gated the same way.
#[cfg(feature = "audit")]
pub mod audit;
pub mod autoshot;
pub mod bench;
pub mod chars;
pub mod exit_cycles;
pub mod fx;
pub mod memory;
pub mod mouse;
pub mod stress;
pub mod testworld;

use crate::prelude::*;
use gd_game_core::hooks::Hooks;
use gd_render::model::Animator;

pub struct DevPlugin;

impl Plugin for DevPlugin {
    fn build(&self, app: &mut App) {
        #[cfg(feature = "audit")]
        app.add_plugins(audit::AuditPlugin);
        app.add_plugins((autoshot::AutoShotPlugin, testworld::TestWorldPlugin))
            .add_systems(Startup, models)
            .add_systems(
                Update,
                (
                    fps_log.run_if(|hooks: Res<Hooks>| hooks.render.fps),
                    pos_log.run_if(|hooks: Res<Hooks>| hooks.render.log_pos),
                    path_test.run_if(|hooks: Res<Hooks>| hooks.gameplay.path_test.is_some()),
                ),
            );
        bench::plugin(app);
        chars::plugin(app);
        exit_cycles::plugin(app);
        memory::plugin(app);
        mouse::plugin(app);
        stress::plugin(app);
        // The effect checks (`GD_FX` / `GD_FPS`): only with effects on (`GD_NO_FX` leaves them out).
        if !app.world().resource::<Hooks>().render.no_fx {
            fx::plugin(app);
        }
        // After the `GD_MOUSE` script, so a set `GD_HOVER` always wins the pointer.
        if app.world().resource::<Hooks>().ui.hover_px.is_some() {
            app.add_systems(First, hover_pointer.after(mouse::scripted_mouse));
        }
    }
}

/// `GD_HOVER=x,y` (logical px): the window's cursor stands there every frame, set before the input systems
/// (`First`, as [`mouse`]), so every pointer read (`gd_ui_kit::cursor_px`, the world hover) sees it as the OS
/// pointer. Only a change is written (the shell warps the OS pointer on each; Wayland refuses with a logged error).
fn hover_pointer(hooks: Res<Hooks>, mut win: ResMut<Window>) {
    let Some(p) = hooks.ui.hover_px else { return };
    if win.cursor_position() != Some(p) {
        win.set_cursor_position(Some(p));
    }
}

/// A dev scene (`GD_MODELS`, `GD_CHARS`) placed the camera: `main`'s `place_camera` leaves it.
#[derive(Resource)]
pub struct SceneCamera;

fn models(
    mut commands: Commands,
    mut a: gd_render::character::CharAssets,
    mut cams: Query<&mut gd_game_core::camera::GameCamera>,
    hooks: Res<Hooks>,
) {
    let Some(list) = &hooks.render.models else {
        return;
    };
    commands.spawn((
        Mesh3d(a.meshes.add(Mesh::plane(60.0, 60.0))),
        MeshMaterial3d(a.mats.flat(None)),
    ));
    for (i, spec) in list.split(';').filter(|s| !s.is_empty()).enumerate() {
        let (msh, anm) = spec
            .split_once('@')
            .map_or((spec, None), |(a, b)| (a, Some(b)));
        let Some(model) = a.model(msh) else {
            continue;
        };
        let root = commands
            .spawn((
                Transform::from_xyz(i as f32 * 4.0 - 4.0, 0.0, 0.0),
                Visibility::default(),
            ))
            .id();
        a.spawn_model(&mut commands, root, &model);
        if let Some(clip) = anm.and_then(|c| a.anims.anim(&a.data, gd_formats::sym::Sym::new(c))) {
            commands.entity(root).put(Animator {
                anim: clip,
                time: 0.0,
                speed: 1.0,
                looped: true,
            });
        }
    }
    for mut c in &mut cams {
        c.distance = 14.0;
        c.target = Vec3::new(0.0, 1.5, 0.0);
    }
    commands.insert_resource(SceneCamera);
}

/// `GD_LOG_POS`: logs the player's position and the camera's yaw and distance as the hooks that restore them
/// (`GD_START`, `GD_CAM_YAW`, `GD_CAM_DIST`), at most once a second and only after one of them changed.
fn pos_log(
    time: Res<Time>,
    mut state: Local<(f32, [f32; 5])>,
    player: Query<&Transform, With<gd_game_core::player::Player>>,
    cams: Query<&gd_game_core::camera::GameCamera>,
) {
    state.0 += time.delta_secs();
    let (Some(t), Some(cam)) = (player.single(), cams.single()) else {
        return;
    };
    let p = t.translation;
    let now = [p.x, p.y, p.z, cam.yaw, cam.distance];
    if state.0 < 1.0 || state.1 == now {
        return;
    }
    *state = (0.0, now);
    info!(
        "GD_START={:.1},{:.1},{:.1} GD_CAM_YAW={:.1} GD_CAM_DIST={:.1}",
        p.x,
        p.y,
        p.z,
        cam.yaw.to_degrees(),
        cam.distance
    );
}

/// `GD_FPS`: logs the average / worst frame time every second, with the entity and animated-character
/// counts, the loaded level count and the player's position (walk profiling).
fn fps_log(
    time: Res<Time>,
    mut acc: Local<(f32, f32, u32)>,
    all: Query<Entity>,
    chars: Query<(), With<gd_game_core::character::Character>>,
    levels: Res<gd_game_core::levels::Levels>,
    player: Query<&Transform, With<gd_game_core::player::Player>>,
) {
    let dt = time.delta_secs();
    acc.0 += dt;
    acc.1 = acc.1.max(dt);
    acc.2 += 1;
    if acc.0 >= 1.0 {
        let p = player.single().map_or(Vec3::NAN, |t| t.translation);
        info!(
            "frames {} avg {:.1} ms worst {:.1} ms; {} entities, {} characters; {} levels, player {:.0},{:.0}",
            acc.2,
            acc.0 * 1000.0 / acc.2 as f32,
            acc.1 * 1000.0,
            all.iter().len(),
            chars.iter().len(),
            levels.loaded.len(),
            p.x,
            p.z
        );
        *acc = (0.0, 0.0, 0);
    }
}

/// `GD_PATH_TEST`: every 5 s logs the nav obstacle count and whether the player can path to (x, z).
fn path_test(
    hooks: Res<Hooks>,
    nav: Res<gd_game::nav::Nav>,
    time: Res<Time>,
    mut t: Local<f32>,
    players: Query<&Transform, With<gd_game_core::player::Player>>,
    q: Query<&gd_game::nav::NavObstacle>,
    mut scratch: Local<gd_sim::nav::PathScratch>,
) {
    let Some(Vec2 { x, y: z }) = hooks.gameplay.path_test else {
        return;
    };
    *t -= time.delta_secs();
    let Some(p) = players.single() else { return };
    if *t > 0.0 {
        return;
    }
    *t = 5.0;
    let goal = Vec3::new(x, p.translation.y, z);
    let t0 = anvil_platform::time::Instant::now();
    let path = nav.0.find_path(
        &mut scratch,
        p.translation.to_array(),
        goal.to_array(),
        gd_game::nav::PATH_BUDGET_LONG,
    );
    let took = t0.elapsed();
    info!(
        "path test ({took:?}): {} obstacles; {:?} -> ({x}, {z}): {}",
        q.iter().map(|o| o.0.len()).sum::<usize>(),
        p.translation,
        match &path {
            Some(v) => format!("{} points, ends {:?}", v.len(), v.last()),
            None => "no path".into(),
        }
    );
}
