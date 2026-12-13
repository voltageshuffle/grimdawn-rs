//! The day / night clock (`AmbianceManager.time`, Engine.dll), hours in 0..24.
//!
//! `AmbianceManager::Reset` sets 9.0; `SetTime` clamps to 0..24; `GetTime` returns it while the
//! `dayNightCycle` option is on, else the fixed 12.0. It runs at 30x real time
//! (`AmbianceManager::ComputeShadowIntensity`). A character's first entry (`Game::LoadModMap`) calls
//! `SetTime(GameEngine::GetNewCharacterTimeOfDay)`: `newCharacterTime` of `gameengine.dbr` (9.0 when
//! absent, 2.0 in the stock data).
//!
//! The clock is not saved. `AmbianceManager::Reset` runs when the engine is built and whenever the game returns to
//! the main menu (`Engine::UnloadWorld`, `GameEngine::ExitPlayingMode`), so every game load starts at 9.0; map
//! changes keep it. Only a new character's first entry sets another hour.
use crate::prelude::*;
use anvil_platform::math::Precise as _;
use core::f32::consts::PI;

pub const RESET_HOUR: f32 = 9.0;

#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct DayClock(pub f32);

impl Default for DayClock {
    fn default() -> Self {
        Self(RESET_HOUR)
    }
}

impl DayClock {
    pub fn set(&mut self, hour: f32) {
        self.0 = hour.clamp(0.0, 24.0);
    }
}

/// `GameEngine::GetNewCharacterTimeOfDay`.
pub fn new_character_time(db: &gd_formats::vfs::Database) -> f32 {
    db.get("records/game/gameengine.dbr")
        .and_then(|r| r.f32("newCharacterTime"))
        .unwrap_or(RESET_HOUR)
}
/// Hour of the day (0..24) shown: `AmbianceManager::GetTime`: with the game's
/// `dayNightCycle` option on, the running clock (gd-game's [`gd_game_core::day_clock::DayClock`]: from 9:00, a new
/// character from 2:00, at 30 times real time); off, the fixed 12.0 (`AmbianceManager` ctor). `GD_TIME`
/// overrides both.
#[derive(Resource)]
pub struct TimeOfDay(pub f32);

impl Default for TimeOfDay {
    fn default() -> Self {
        Self(12.0)
    }
}

/// One key of a day/night cycle (52 bytes in the engine; alpha dropped).
#[derive(Clone, Copy, Debug)]
pub struct LightSetup {
    pub time: f32,
    pub light: Vec3,
    pub sky: Vec3,
    pub ground: Vec3,
}

/// `DayNightCycle` (`sunset`, `sunrise`, `dayTime` (`GetDayTime`: the day begins), `nightTime` (`GetNightTime`: the
/// night begins), v2 files: sunrise / sunset, `DayNightCycle::Read`), `sunAzimuth`, `sunMinAngle`, `moonAzimuth`,
/// `moonMinAngle`).
#[derive(Clone, Debug)]
pub struct DayNightCycle {
    pub sunset: f32,
    pub sunrise: f32,
    pub day_time: f32,
    pub night_time: f32,
    pub sun_azimuth: f32,
    pub sun_min_angle: f32,
    pub moon_azimuth: f32,
    pub moon_min_angle: f32,
    pub setups: Vec<LightSetup>,
}

fn hm(h: f32, m: f32) -> f32 {
    h + m / 60.0
}

impl Default for DayNightCycle {
    fn default() -> Self {
        let s = |t: f32, l: [f32; 3], sk: [f32; 3], g: [f32; 3]| LightSetup {
            time: t,
            light: l.into(),
            sky: sk.into(),
            ground: g.into(),
        };
        let night = ([0.165, 0.198, 0.3], [0.12, 0.26, 0.39], [0.11, 0.15, 0.18]);
        let day = ([0.94, 0.82, 0.65], [0.52, 0.56, 0.64], [0.45, 0.29, 0.18]);
        Self {
            sunrise: hm(2.0, 1.0),
            sunset: hm(22.0, 59.0),
            day_time: hm(2.0, 1.0),
            night_time: hm(22.0, 59.0),
            sun_azimuth: f32::from_bits(1066627591),
            sun_min_angle: f32::from_bits(1054828275),
            moon_azimuth: f32::from_bits(1066627591),
            moon_min_angle: f32::from_bits(1060288707),
            setups: vec![
                s(1.0, night.0, night.1, night.2),
                s(
                    hm(3.0, 10.0),
                    [1.0, 0.81, 0.59],
                    [0.26, 0.15, 0.15],
                    [0.65, 0.38, 0.11],
                ),
                s(9.0, day.0, day.1, day.2),
                s(17.0, day.0, day.1, day.2),
                s(
                    18.0,
                    [0.94, 0.78, 0.65],
                    [0.5, 0.45, 0.38],
                    [0.45, 0.29, 0.18],
                ),
                s(22.0, [1.0, 0.6, 0.35], [0.2, 0.32, 0.5], [0.5, 0.27, 0.21]),
                s(hm(23.0, 10.0), night.0, night.1, night.2),
            ],
        }
    }
}

impl DayNightCycle {
    /// The stored cycle (`gd_formats::map::sector::DayNightData`) over the
    /// defaults, as `DayNightCycle::Read` does: v2 files take the night times
    /// from sunset / sunrise, zero azimuths keep the default ones.
    #[allow(
        clippy::field_reassign_with_default,
        reason = "filled field by field like the engine reader"
    )]
    pub fn from_data(d: &gd_formats::map::sector::DayNightData) -> Self {
        let mut c = Self::default();
        c.sunset = d.sunset;
        c.sunrise = d.sunrise;
        (c.day_time, c.night_time) = d.night.unwrap_or((d.sunrise, d.sunset));
        if d.sun_azimuth != 0.0 {
            c.sun_azimuth = d.sun_azimuth;
        }
        c.sun_min_angle = d.sun_min_angle;
        if d.moon_azimuth != 0.0 {
            c.moon_azimuth = d.moon_azimuth;
        }
        c.moon_min_angle = d.moon_min_angle;
        c.setups = d
            .keys
            .iter()
            .map(|(t, v)| LightSetup {
                time: *t,
                light: Vec3::new(v[0], v[1], v[2]),
                sky: Vec3::new(v[3], v[4], v[5]),
                ground: Vec3::new(v[6], v[7], v[8]),
            })
            .collect();
        c
    }

    /// (light, sky, ground) at `time`: Catmull-Rom over the cyclic keys
    /// (`DayNightCycle::InterpolateKeys`), light faded to black around sunrise/sunset.
    pub fn lighting(&self, time: f32) -> (Vec3, Vec3, Vec3) {
        let s = &self.setups;
        let n = s.len();
        if n == 0 {
            return (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
        }
        let mut i = s.iter().position(|k| time < k.time).unwrap_or(0);
        if i >= n {
            i = 0;
        }
        let p = |k: usize| &s[k % n];
        let (i2, i1, i3) = ((i + 2 * (n - 1)) % n, (i + n - 1) % n, (i + 1) % n);
        let mut span = s[i].time - s[i1].time;
        if span < 0.0 {
            span += 24.0;
        }
        let t = if span == 0.0 {
            0.0
        } else {
            let tt = if time < s[i1].time { time + 24.0 } else { time };
            (tt - s[i1].time) / span
        };
        let cr = |a: Vec3, b: Vec3, c: Vec3, d: Vec3| {
            0.5 * (2.0 * b
                + (c - a) * t
                + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
                + (3.0 * b - a - 3.0 * c + d) * t * t * t)
        };
        let f = |g: fn(&LightSetup) -> Vec3| cr(g(p(i2)), g(p(i1)), g(p(i)), g(p(i3)));
        let mut light = f(|k| k.light);
        let sky = f(|k| k.sky);
        let ground = f(|k| k.ground);
        if self.sunrise != self.sunset {
            let fade = |e: f32| {
                let c = ((1.0 - (time - e).abs().min(1.0)) * PI).cos();
                (c + 1.0) * 0.5
            };
            let a = fade(self.sunrise);
            let b = fade(self.sunset);
            light *= (a * a) * (b * b);
        }
        let sat = |v: Vec3| v.clamp(Vec3::ZERO, Vec3::ONE);
        (sat(light), sat(sky), sat(ground))
    }

    /// Unit vector towards the sun/moon (world, Y-up).
    pub fn light_direction(&self, time: f32) -> Vec3 {
        let (mut elev, mut az) = (self.sun_min_angle, self.sun_azimuth);
        if self.sunrise != self.sunset {
            let (rise, set) = (self.sunrise, self.sunset);
            let set_w = if set < rise { set + 24.0 } else { set };
            let tw = if time < rise { time + 24.0 } else { time };
            let t = (tw - rise) / (set_w - rise);
            if (0.0..=1.0).contains(&t) {
                elev = (PI - 2.0 * self.sun_min_angle) * t + self.sun_min_angle;
            } else {
                let mut rise_w = rise + 24.0;
                if rise_w < set {
                    rise_w += 24.0;
                }
                let tw = if time < set { time + 24.0 } else { time };
                let t2 = (tw - set) / (rise_w - set);
                if (0.0..=1.0).contains(&t2) {
                    az = self.moon_azimuth;
                    elev = (PI - 2.0 * self.moon_min_angle) * t2 + self.moon_min_angle;
                }
            }
        }
        let sin_cos = |angle: f32| {
            if angle.abs() > 8192.0 {
                angle.sin_cos_precise()
            } else {
                angle.sin_cos()
            }
        };
        let (elev_sin, elev_cos) = sin_cos(elev);
        let (az_sin, az_cos) = sin_cos(az);
        Vec3::new(elev_cos, az_sin * elev_sin, az_cos * elev_sin).normalize_or_zero()
    }

    /// `DayNightCycle::GetIsDay`: `time` in the day window
    /// [`Self::day_time`] (`DayNightCycle.dayTime`) .. [`Self::night_time`] (`DayNightCycle.nightTime`), mod 24.
    pub fn is_day(&self, time: f32) -> bool {
        gd_sim::jukebox::is_day(time, self.day_time, self.night_time)
    }

    /// `AmbianceManager::ComputeShadowIntensity`: 0 → 1 over 0.1 h after sunrise, back before sunset. It reaches
    /// no renderer: only the "Shadow Intensity" statistics line reads `AmbianceManager.shadowIntensity`.
    pub fn shadow_intensity(&self, time: f32) -> f32 {
        let (v6, v8) = (self.sunset, self.sunrise);
        let (v9, v10) = (v6 + 0.1, v8 - 0.1);
        let v11 = if v9 < v6 { v9 + 24.0 } else { v9 };
        let v7 = if time < v6 { time + 24.0 } else { time };
        let v12 = (v7 - v6) / (v11 - v6);
        if (0.0..=1.0).contains(&v12) {
            return v12;
        }
        let v8w = if v8 < v10 { v8 + 24.0 } else { v8 };
        let v13 = if time < v10 { time + 24.0 } else { time };
        let v14 = (v13 - v10) / (v8w - v10);
        if (0.0..=1.0).contains(&v14) {
            return 1.0 - v14;
        }
        1.0
    }
}

/// Whether the hour shown is day in the target cell's day/night cycle, and that cycle's name:
/// `AmbianceManager::GetIsDay`. Gameplay reads it (the climate filter, the ambient sound's day/night
/// set); gd-render's env system computes it each frame from the sector's layer-4 cycle. Before the
/// first compute, readers fall back to the default cycle at the clock.
#[derive(Resource, Clone, Debug, Default)]
pub struct IsDay {
    pub day: bool,
    pub name: String,
}
