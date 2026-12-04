//! The game camera's state: `GAME::WorldCamera` orbiting a target, with the distance/pitch limits
//! from `records/game/gameengine.dbr` (Game.dll `GameCamera`). The view, shake and input systems live
//! in gd-render (`camera`); this is the gameplay-facing state other crates read (the audio listener,
//! the UI's world picks).
//!
//! - Defaults (`GameEngine::LoadFromDatabase`, `GameCamera::ResetToDefaults`): distance
//!   `CameraDistanceDefault`, yaw 50°, the pitch of that distance.
//! - The pitch follows the distance (`GameCamera::UpdatePitch`, [`pitch_for`]): linear from
//!   `CameraPitchMin` at `CameraDistanceMin` to `CameraPitchDefault` at `CameraDistanceDefault`, then
//!   to `CameraPitchMax` at `CameraDistanceMax` (stock 20 m 38°, 36 m 46°, 48 m 52°).
//! - Target (`GameCamera::GetTarget`): the player's "Camera" attach point raised [`TARGET_RAISE`];
//!   the eye is `distance` from it along yaw / pitch ([`GameCamera::eye`]).
use crate::prelude::*;

#[derive(Component)]
pub struct GameCamera {
    /// The followed point (the player's origin); the camera looks [`TARGET_RAISE`] above it.
    pub target: Vec3,
    pub yaw: f32,
    pub distance: f32,
    pub distance_min: f32,
    pub distance_max: f32,
    /// `CameraDistanceDefault`: the start distance and the knee of the pitch curve.
    pub distance_default: f32,
    /// `CameraPitchMin` / `CameraPitchDefault` / `CameraPitchMax`, radians.
    pub pitch_limits: [f32; 3],
    /// The distance a wheel zoom eases to (`None` once reached).
    pub zoom: Option<f32>,
    /// The yaw [`GameCamera::yaw`] eases to (`GameCamera.wantedYaw`).
    pub wanted_yaw: f32,
    /// A held rotate key (`GameCamera.rotation`): 1 left (the wanted yaw grows), -1 right, 0 none.
    pub rotation: i8,
}

/// `GameCamera::GetTarget`: the look-at point is the target raised 1 m.
pub const TARGET_RAISE: f32 = 1.0;
/// `GameCamera::ResetToDefaults`: 50°.
pub const DEFAULT_YAW: f32 = 0.872_664_6;

/// `GameCamera::UpdatePitch`: the pitch (radians) at distance `d` (module doc).
pub fn pitch_for(d: f32, dist: [f32; 3], pitch: [f32; 3]) -> f32 {
    let ([d_min, d_def, d_max], [p_min, p_def, p_max]) = (dist, pitch);
    let p = if d >= d_def {
        p_def + (d - d_def) / (d_max - d_def) * (p_max - p_def)
    } else {
        p_min + (d - d_min) / (d_def - d_min) * (p_def - p_min)
    };
    // `UpdateFromInputImpl` keeps it within 0..89°; a degenerate range keeps the default.
    if p.is_finite() {
        p.clamp(0.0, 89f32.to_radians())
    } else {
        p_def
    }
}

#[derive(Component)]
pub struct CameraFocus;

impl GameCamera {
    pub fn reset_to_defaults(&mut self) {
        self.distance = self.distance_default;
        self.yaw = DEFAULT_YAW;
        self.wanted_yaw = DEFAULT_YAW;
        self.rotation = 0;
        self.zoom = None;
    }

    /// `LerpToDefaults` (key action 25): eases to the default distance and to yaw 50° (the yaw first taken modulo a
    /// full turn, `fmodf`, so it turns the short way round from within one turn).
    pub fn lerp_to_defaults(&mut self) {
        self.zoom = Some(self.distance_default);
        self.yaw %= core::f32::consts::TAU;
        self.wanted_yaw = DEFAULT_YAW;
    }

    pub fn pitch(&self) -> f32 {
        pitch_for(
            self.distance,
            [self.distance_min, self.distance_default, self.distance_max],
            self.pitch_limits,
        )
    }

    pub fn look_at(&self) -> Vec3 {
        self.target + Vec3::Y * TARGET_RAISE
    }

    pub fn eye(&self) -> Vec3 {
        let pitch = self.pitch();
        self.look_at()
            + Vec3::new(
                self.yaw.sin() * pitch.cos(),
                pitch.sin(),
                self.yaw.cos() * pitch.cos(),
            ) * self.distance
    }
}
