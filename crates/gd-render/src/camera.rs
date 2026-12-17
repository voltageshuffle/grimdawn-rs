//! The game camera's view: `GAME::WorldCamera` (vertical FOV 30°, near 1, far 250) orbiting a target, with the
//! distance/pitch limits from `records/game/gameengine.dbr`, its placement and the shake (Game.dll `GameCamera`):
//! - Defaults (`GameEngine::LoadFromDatabase`, `GameCamera::ResetToDefaults`, also run by
//!   `GameEngine::ExitPlayingMode`): distance `CameraDistanceDefault`, yaw 50° (0.8726646 rad), the pitch of that distance.
//! - The pitch follows the distance (`GameCamera::UpdatePitch`, [`pitch_for`](gd_game_core::camera::pitch_for)): linear from
//!   `CameraPitchMin` at `CameraDistanceMin` to `CameraPitchDefault` at `CameraDistanceDefault`, then to
//!   `CameraPitchMax` at `CameraDistanceMax` (stock 20 m 38°, 36 m 46°, 48 m 52°).
//! - Target (`GameCamera::GetTarget`): the player's "Camera" attach point (the hero mesh has none, so
//!   its origin, Engine.dll `GraphicsMesh::GetAttachedCoords`) raised 1 m; the eye is `distance` from it
//!   along yaw / pitch (Engine.dll `WorldCamera::CalculateViewPosition`, [`GameCamera::eye`]).
use crate::prelude::*;
use anvil_platform::math::Precise as _;
use gd_formats::options::Opt;
use gd_game_core::camera::{DEFAULT_YAW, GameCamera};
use gd_game_core::data::GameData;

pub struct CameraPlugin;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<CameraShake>()
            .init_default::<ShakeState>()
            .add_systems(Startup, spawn_camera);
        #[cfg(feature = "dev")]
        app.add_systems(Startup, camera_hooks.after(spawn_camera));
        app.add_systems(
            PostUpdate,
            (
                apply_camera.in_set(CameraSet),
                apply_shake.in_set(CameraSet),
            )
                .chain()
                .before(TransformSystems::Propagate),
        );
    }
}

pub fn world_projection() -> Projection {
    Projection {
        fov: core::f32::consts::FRAC_PI_6,
        near: 1.0,
        far: 250.0,
        ..default()
    }
}

fn spawn_camera(mut commands: Commands, data: Res<GameData>) {
    let eng = data.db.get("records/game/gameengine.dbr");
    let get = |k: &str, d: f32| eng.as_ref().and_then(|r| r.f32(k)).unwrap_or(d);
    let mut cam = GameCamera {
        target: Vec3::ZERO,
        yaw: DEFAULT_YAW,
        distance: 0.0,
        distance_min: get("CameraDistanceMin", 20.0),
        distance_max: get("CameraDistanceMax", 48.0),
        distance_default: get("CameraDistanceDefault", 36.0),
        pitch_limits: [
            get("CameraPitchMin", 38.0).to_radians(),
            get("CameraPitchDefault", 46.0).to_radians(),
            get("CameraPitchMax", 52.0).to_radians(),
        ],
        zoom: None,
        wanted_yaw: DEFAULT_YAW,
        rotation: 0,
    };
    cam.reset_to_defaults();
    commands.spawn((Camera::default(), world_projection(), cam));
}

/// GD_CAM_YAW=`<degrees>` overrides the starting yaw, GD_CAM_DIST the starting distance (unclamped).
#[cfg(feature = "dev")]
fn camera_hooks(hooks: Res<gd_game_core::hooks::Hooks>, mut cams: Query<&mut GameCamera>) {
    for mut cam in &mut cams {
        if let Some(y) = hooks.render.cam_yaw {
            cam.yaw = (y % 360.0).to_radians();
            cam.wanted_yaw = cam.yaw;
        }
        if let Some(d) = hooks.render.cam_dist {
            cam.distance = d;
        }
    }
}

/// `GameEngine::ExitPlayingMode` → `GameCamera::ResetToDefaults`.
pub fn reset_cameras(world: &mut World) {
    let mut q = world.query::<&mut GameCamera>();
    for mut c in q.iter_mut(world) {
        c.reset_to_defaults();
    }
}

pub fn apply_camera(mut cams: Query<(&GameCamera, &mut Transform)>) {
    for (cam, mut t) in &mut cams {
        t.set_if_neq(Transform::from_translation(cam.eye()).looking_at(cam.look_at(), Vec3::Y));
    }
}

pub use gd_game_core::visuals::CameraShake;

/// The running shake: milliseconds left, the total (1.25 x the duration) and the amplitude.
#[derive(Default)]
pub struct ShakeState {
    remaining: f32,
    total: f32,
    amp: f32,
}
anvil_ecs::resources!(ShakeState);

/// `GameCamera::Update`: with `r` ms left of `total`, `q = total / 4`: the envelope is
/// `r / q` below `q`, 1 above, and `1 - (r - (total - q)) / q` above `total - q` (a fade in from 0.8); the camera
/// is shifted by `amp * env * (B cos(0.02 r) + 0.5 A sin(0.02 r))` metres, A and B the camera's two axes (PORT:
/// A = right, B = up; the engine's pair is not resolved), a pure translation that ends with the timer.
/// The timer counts down with the game frame's ms (virtual time): a pause freezes the shake with the game.
fn apply_shake(
    mut events: MessageReader<CameraShake>,
    mut state: ResMut<ShakeState>,
    options: Res<gd_game_core::options::GameOptions>,
    time: Res<Time>,
    mut cams: Query<(&Camera, &GlobalTransform, &mut Transform), With<GameCamera>>,
) {
    let Some((camera, gt, mut tf)) = cams.single_mut() else {
        events.clear();
        return;
    };
    let on = options.flag(Opt::CameraShake);
    let mut screen = None;
    for ev in events.read() {
        let inside = ev.own
            || screen
                .get_or_insert_with(|| camera.screen_projection(gt))
                .world_to_ndc(ev.at)
                .is_some_and(|n| {
                    n.x.abs() <= 1.0 && n.y.abs() <= 1.0 && (0.0..=1.0).contains(&n.z)
                });
        if on && inside && ev.ms > 0.0 {
            debug!("camera: shake ", ev.ms, " ms, amplitude ", ev.amp);
            *state = ShakeState {
                remaining: ev.ms,
                total: ev.ms * 1.25,
                amp: ev.amp,
            };
        }
    }
    if state.remaining <= 0.0 {
        return;
    }
    let (r, q) = (state.remaining, state.total * 0.25);
    let mut env = if r < q { r / q } else { 1.0 };
    if r > state.total - q {
        env = 1.0 - (r - (state.total - q)) / q;
    }
    let t = r * 0.02;
    let (sin, cos) = if t.abs() > 8192.0 {
        t.sin_cos_precise()
    } else {
        t.sin_cos()
    };
    let offset = state.amp * env * (tf.up() * cos + 0.5 * tf.right() * sin);
    tf.translation += offset;
    state.remaining -= time.delta_secs() * 1000.0;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CameraSet;
anvil_ecs::system_sets!(CameraSet);
