//! CPU particle simulation, a port of `GAME::Emitter` (Engine.dll):
//! `Update`, `EmitParticles`, `EmitParticle`, particle init (`Particle::Init`),
//! `UpdateParticles`, `UpdateLight`, `Reset`.
//!
//! Matrices: the engine uses row vectors (`p' = p·M`); here everything is in
//! glam's column form, so an engine product `R·M` becomes `M * R`.
//!
//! Random draws are the CRT's `rand()` (MSVC, [`CrtRand`]) as in the engine. PORT: the engine's emitters share
//! the process's one stream; here each emitter draws from its own (seeded by [`EmitterState::new`]'s `stream`), so
//! an emitter's update touches nothing but its own state and the effects simulate in parallel.
use anvil_platform::math::Float as _;
use anvil_platform::math::Precise as _;
use anvil_platform::vec::Vec;

use anvil_scene::math::{Mat3, Vec3, Vec4};
use gd_formats::pfx::{Curve, Emitter as Data, Shape, curve as c};
use gd_sim::crt::CrtRand;

const DEG: f32 = 0.017_453_292;

// Matrix constructors use the fast trig kernels, whose domain is |angle| <= 8192.
fn rotation_angle(angle: f32) -> f32 {
    if angle.abs() > 8192.0 {
        angle % core::f32::consts::TAU
    } else {
        angle
    }
}

fn angle_sin_cos(angle: f32) -> (f32, f32) {
    if angle.abs() > 8192.0 {
        angle.sin_cos_precise()
    } else {
        angle.sin_cos()
    }
}
/// The `fxQuality` option's particle density (`Engine::SetFxQualityModifier`:
/// low 0.33, medium 0.66, high and above 1.0), read by each emitter when it is created. PORT: a display
/// setting kept here; emitters already running keep theirs.
static DENSITY: anvil_platform::sync::atomic::AtomicU32 =
    anvil_platform::sync::atomic::AtomicU32::new(0x3f80_0000);

pub fn fx_density() -> f32 {
    f32::from_bits(DENSITY.load(anvil_platform::sync::atomic::Ordering::Relaxed))
}

/// Sets the density for the `fxQuality` value `quality` (`low`, `medium`, `high`, ...).
pub fn set_fx_quality(quality: &str) {
    let d: f32 = match quality {
        "low" => 0.33,
        "medium" => 0.66,
        _ => 1.0,
    };
    DENSITY.store(d.to_bits(), anvil_platform::sync::atomic::Ordering::Relaxed);
}

/// Particle cap per emitter (`AllocateParticleArray`).
const MAX_PARTICLES: usize = 10_000;

/// `world = rot * local + pos` (GAME::Coords).
#[derive(Clone, Copy, PartialEq)]
pub struct Coords {
    pub rot: Mat3,
    pub pos: Vec3,
}

impl Coords {
    pub const IDENTITY: Coords = Coords {
        rot: Mat3::IDENTITY,
        pos: Vec3::ZERO,
    };
    fn point(&self, p: Vec3) -> Vec3 {
        self.rot * p + self.pos
    }
}

#[derive(Clone, Copy, Default)]
pub struct Particle {
    /// Seconds.
    pub life: f32,
    /// Seconds.
    pub age: f32,
    /// Degrees.
    pub rotation: f32,
    pub size: f32,
    pub stretch: f32,
    pub frame: u32,
    /// Position in the emitter's simulation space (world, or emitter-local
    /// for local emitters).
    pub pos: Vec3,
    pub vel: Vec3,
    /// Rgba (gamma space).
    pub color: Vec4,
}

#[derive(Clone)]
pub struct EmitterState {
    pub particles: Vec<Particle>,
    capacity: usize,
    pub time: f32,
    accum: f32,
    emitted: i32,
    pub done: bool,
    pub stopped: bool,
    pub loop_allowed: bool,
    /// Emitter orientation, spun by curves 18–20.
    pub rot: Mat3,
    /// Emitter offset, curves 9–11.
    pub offset: Vec3,
    pub scale: f32,
    /// Coords of the previous update, for spawn interpolation.
    prev_pos: Option<Vec3>,
    /// Highest particle alpha of the last update, drives the light.
    pub max_alpha: f32,
    pub frames: u32,
    /// Particle density setting (`Engine.fxDensity`; 1.0 = default).
    pub density: f32,
    /// Particles of an emitter with a drop decal that died since the caller
    /// last drained this: (sim-space position, yaw in degrees).
    /// `Emitter::UpdateParticles`: a dying particle of an emitter
    /// whose `DecalType` is set places that decal on the ground at its
    /// world position (`World::PlaceDecalOnGround`), yawed `rand() % 360`°.
    pub dropped: Vec<(Vec3, f32)>,
    /// `SetAnchored` emitters: the anchor history (anchor 1, anchor 2),
    /// oldest first, at most 4 (`Emitter::SetAnchor1/2`), and whether a
    /// fifth entry has pushed one out.
    anchors: [(Vec3, Vec3); 4],
    /// How many of `anchors` are set.
    anchor_len: u8,
    anchors_full: bool,
    rng: CrtRand,
}

#[derive(Clone, Copy)]
pub struct LightState {
    pub position: Vec3,
    pub color: Vec3,
    pub radius: f32,
    pub intensity: f32,
}

impl EmitterState {
    /// `density` is the fx-quality setting ([`fx_density`]). `stream` picks the emitter's `rand()` stream (module
    /// doc): distinct values give unrelated streams (hashed into the CRT seed, since LCG seeds that differ little
    /// start out drawing nearly the same numbers).
    pub fn new(d: &Data, frames: u32, density: f32, stream: u32) -> Self {
        let angle = |degrees: f32| {
            if degrees.abs() > 8192.0 / DEG {
                (degrees % 360.0) * DEG
            } else {
                degrees * DEG
            }
        };
        let rot = Mat3::from_rotation_x(angle(d.rotation[0]))
            * Mat3::from_rotation_y(angle(d.rotation[1]))
            * Mat3::from_rotation_z(angle(d.rotation[2]));
        // AllocateParticleArray: max rate · density · life · 1.25, at least 10,
        // at most 10000, plus 100 slack.
        let want = (d.curve(c::RATE).max_y() * density * d.life * 1.25) as usize;
        let capacity = want.clamp(10, MAX_PARTICLES) + 100;
        EmitterState {
            particles: Vec::with_capacity(capacity),
            capacity,
            time: 0.0,
            accum: 0.0,
            emitted: 0,
            done: false,
            stopped: false,
            loop_allowed: true,
            rot,
            offset: Vec3::ZERO,
            scale: 1.0,
            prev_pos: None,
            max_alpha: 0.0,
            frames: frames.max(1),
            density,
            dropped: Vec::new(),
            anchors: [(Vec3::ZERO, Vec3::ZERO); 4],
            anchor_len: 0,
            anchors_full: false,
            rng: CrtRand(lowbias32(stream)),
        }
    }

    /// `Emitter::SetAnchor1` / `SetAnchor2`: the
    /// anchors (world) join the history; from then on the emitter is
    /// anchored ([`Self::update`]).
    pub fn set_anchors(&mut self, a: Vec3, b: Vec3) {
        let n = usize::from(self.anchor_len);
        if n < 4 {
            self.anchors[n] = (a, b);
            self.anchor_len += 1;
        } else {
            self.anchors.copy_within(1.., 0);
            self.anchors[3] = (a, b);
            self.anchors_full = true;
        }
    }

    /// The four spline points of each anchor: the history once it is full
    /// (the engine fills it with a fifth entry and drops the oldest), until
    /// then four copies of the first entry.
    fn anchor_points(&self) -> Option<[[Vec3; 4]; 2]> {
        if self.anchor_len == 0 {
            return None;
        }
        let first = self.anchors[0];
        let full = self.anchors_full;
        Some(core::array::from_fn(|k| {
            core::array::from_fn(|i| {
                let e = if full { self.anchors[i] } else { first };
                if k == 0 { e.0 } else { e.1 }
            })
        }))
    }

    pub fn is_complete(&self) -> bool {
        self.particles.is_empty() && (self.done || self.stopped)
    }

    fn emitting(&self, d: &Data) -> bool {
        !self.stopped && (!self.done || (self.loop_allowed && d.looping()))
    }

    /// One `Emitter::Update`. `coords` is the owning entity's frame; `dt` the
    /// real time since the last update.
    pub fn update(&mut self, d: &Data, coords: Coords, dt: f32) {
        let dtc = dt.min(0.1);
        if self.emitting(d) {
            let dur = d.duration();
            self.time += dtc;
            if self.loop_allowed && d.looping() {
                if dur > 0.0 {
                    self.time -= (self.time / dur).trunc() * dur;
                }
            } else if self.time >= dur {
                self.time = dur;
                self.done = true;
            }
        }
        let t = self.time;
        self.offset = Vec3::new(
            d.curve(c::OFFSET_X).eval_centered(t),
            d.curve(c::OFFSET_Y).eval_centered(t),
            d.curve(c::OFFSET_Z).eval_centered(t),
        );
        self.emit_particles(d, coords, dtc);
        if !self.particles.is_empty() {
            self.update_particles(d, dt, dtc);
        } else {
            self.max_alpha = 0.0;
        }
        self.prev_pos = Some(coords.pos);
    }

    fn emit_particles(&mut self, d: &Data, coords: Coords, dtc: f32) {
        if !self.emitting(d) {
            return;
        }
        let t = self.time;
        let mut rate = d.curve(c::RATE).eval(t) * dtc;
        if self.accum > 0.0 {
            rate *= self.density;
        }
        self.accum += rate;
        let n = self.accum as i32 - self.emitted;
        // Emitter spin, rad/s about its own axes (IncrementX/Y/ZRot).
        for (i, axis) in [
            (c::ROT_X, Vec3::X),
            (c::ROT_Y, Vec3::Y),
            (c::ROT_Z, Vec3::Z),
        ] {
            let a = d.curve(i).eval_centered(t) * dtc;
            if a.abs() > 0.0001 {
                self.rot *= Mat3::from_axis_angle(axis, rotation_angle(a));
            }
        }
        if n <= 0 {
            return;
        }
        // The emission curves at the emitter time, the same for every particle of this update.
        let speed = d.curve(c::SPEED).eval(t);
        // `Emitter::EmitParticles`: an anchored emitter
        // emits particle i of n between the two anchors' Catmull-Rom points
        // at i / n (`Emitter::CatmullRomPoint`: from the history's second entry to its
        // third). PORT: the engine skips this while `Engine.skipAnchoredEmit` is set
        // (unidentified).
        if let Some([p1, p2]) = self.anchor_points() {
            for i in 0..n {
                let t = i as f32 / n as f32;
                self.emit_anchored(d, catmull_rom(p1, t), catmull_rom(p2, t), speed);
                self.emitted += 1;
            }
            return;
        }
        let at = EmitAt {
            spread: d.curve(c::SPREAD).eval(t) * DEG,
            speed,
            radius: (self.scale * d.curve(c::RADIUS).eval(t)).max(0.01),
        };
        let local = d.local();
        let prev = self.prev_pos.unwrap_or(coords.pos);
        for i in 0..n {
            let w = if local {
                Coords::IDENTITY
            } else {
                // Spawn points are spread along the path since the last update.
                let f = i as f32 / n as f32;
                Coords {
                    rot: coords.rot,
                    pos: prev * (1.0 - f) + coords.pos * f,
                }
            };
            self.emit_particle(d, w, at);
            self.emitted += 1;
        }
    }

    /// `Emitter::EmitAnchoredParticle`: at a random
    /// point between `a` and `b` (in steps of 0.001; equal anchors: `b` 1 cm
    /// along x), moving in a random direction (a normalised cube sample) at
    /// the speed curve's value; the emitter's shape, spread, offset and
    /// rotation play no part. The anchors are world positions whatever the
    /// emitter's space, as in the engine.
    fn emit_anchored(&mut self, d: &Data, a: Vec3, mut b: Vec3, speed: f32) {
        if self.particles.len() >= self.capacity {
            return;
        }
        if a == b {
            b.x += 0.01;
        }
        let mut r = || (self.rng.rand() % 1000) as f32 * 0.001;
        let pos = a + (b - a) * r();
        let dir = Vec3::new(r() - 0.5, r() - 0.5, r() - 0.5);
        let mut vel = dir.normalize_or_zero() * speed;
        if vel.length_squared() < 0.001 {
            vel = Vec3::new(0.0, 0.001, 0.0);
        }
        let mut part = Particle {
            life: d.life,
            age: 0.0,
            rotation: 1.0,
            pos,
            vel,
            ..Default::default()
        };
        if d.random_rotation() {
            part.rotation = (self.rng.rand() % 360) as f32;
        }
        self.particles.push(part);
    }

    fn emit_particle(&mut self, d: &Data, w: Coords, at: EmitAt) {
        if self.particles.len() >= self.capacity {
            return;
        }
        let spread = at.spread;
        let polar = if spread == 0.0 {
            0.0
        } else {
            self.rng.unit() * spread - spread * 0.5
        } + 1.57;
        let azimuth = self.rng.rand() as f32 * 0.000_191_753_45 - spread * 0.5;
        let (polar_sin, polar_cos) = angle_sin_cos(polar);
        let (azimuth_sin, azimuth_cos) = angle_sin_cos(azimuth);
        let mut dir = Vec3::new(polar_cos * azimuth_cos, polar_sin, polar_cos * azimuth_sin);
        if d.horizontal() {
            dir.y = 0.0;
        }
        let vel_e = dir.normalize_or_zero() * at.speed;
        let mut p = self.offset * self.scale;
        let r = at.radius;
        let in_ball = |rng: &mut CrtRand, dims: usize| -> Vec3 {
            // Rejection sampling in the cube [-r, r]; gives up after 10 tries.
            let mut tries = 0;
            loop {
                let mut v = Vec3::new(rng.unit() * 2.0 * r - r, 0.0, 0.0);
                v.y = rng.unit() * 2.0 * r - r;
                if dims == 3 {
                    v.z = rng.unit() * 2.0 * r - r;
                } else {
                    // 2D: the second sample is z.
                    v = Vec3::new(v.x, 0.0, v.y);
                }
                tries += 1;
                if tries > 10 {
                    v = Vec3::ZERO;
                }
                if v.length() <= r {
                    return v;
                }
            }
        };
        match d.shape {
            Shape::Sphere => p += in_ball(&mut self.rng, 3),
            Shape::Disc => p += in_ball(&mut self.rng, 2),
            Shape::Ring => {
                let a = self.rng.unit() * core::f32::consts::TAU;
                p += Vec3::new(a.cos() * r, 0.0, a.sin() * r);
            }
            // y += rand(0, r) (r is never 0 after the 0.01 clamp).
            Shape::Line => p.y += self.rng.unit() * r,
            Shape::SphereSurface => p += in_ball(&mut self.rng, 3).normalize_or_zero() * r,
            Shape::Point => {}
        }
        let mut vel = w.rot * (self.rot * vel_e);
        if vel == Vec3::ZERO {
            vel = Vec3::splat(0.001);
        }
        let origin = w.point(self.rot * self.offset);
        let pos = w.point(self.rot * p);
        let mut part = Particle {
            life: d.life,
            age: 0.0,
            rotation: 1.0,
            pos,
            vel,
            ..Default::default()
        };
        if d.converge() {
            let speed = part.vel.length();
            let to = origin - pos;
            let dist = to.length();
            if dist == 0.0 {
                part.vel = Vec3::ZERO;
                part.life = 0.0;
            } else {
                part.vel = to / dist * speed;
                part.life = (dist / speed).min(part.life);
            }
        }
        if d.random_rotation() {
            part.rotation = (self.rng.rand() % 360) as f32;
        }
        self.particles.push(part);
    }

    fn update_particles(&mut self, d: &Data, dt: f32, dtc: f32) {
        let (gravity_dt, drag_k) = if d.converge() { (0.0, 0.0) } else { (dtc, 1.0) };
        let (spin_range, gravity_range, orbit_range) = (
            d.curve(c::ROTATION_SPEED).range,
            d.curve(c::GRAVITY).range,
            d.curve(c::ORBIT).range,
        );
        let rot_half = spin_range * 0.5;
        let grav_half = gravity_range * 0.5;
        let orbit_half = orbit_range * 0.5;
        let local = d.local();
        // Orbit turns only a local emitter's particles (the curve is not read otherwise).
        let orbit = local.then(|| Baked::new(d.curve(c::ORBIT)));
        let size = Baked::new(d.curve(c::SIZE));
        let stretch = Baked::new(d.curve(c::STRETCH));
        let spin = Baked::new(d.curve(c::ROTATION_SPEED));
        let gravity = Baked::new(d.curve(c::GRAVITY));
        let drag = Baked::new(d.curve(c::DRAG));
        let (red, green, blue, alpha) = (
            Baked::new(d.curve(c::RED)),
            Baked::new(d.curve(c::GREEN)),
            Baked::new(d.curve(c::BLUE)),
            Baked::new(d.curve(c::ALPHA)),
        );
        let frames = self.frames as i32;
        // Drag is applied once per update (no dt): the engine has no fixed simulation rate (`Engine::Update` runs
        // once per frame, `EffectEntity::UpdateSelf` → `Effect::Update` → `Emitter::Update`), and neither has the port.
        self.max_alpha = 0.0;
        let mut i = 0;
        while i < self.particles.len() {
            let p = &mut self.particles[i];
            let age = p.age + dt;
            p.age = age;
            if age >= p.life {
                let pos = p.pos;
                self.particles.swap_remove(i);
                if d.drop_decal.is_some() {
                    self.dropped.push((pos, (self.rng.rand() % 360) as f32));
                }
                continue;
            }
            p.size = size.eval(age) * self.scale;
            p.stretch = stretch.eval(age);
            p.pos += p.vel * dt;
            if let Some(orbit) = &orbit {
                let orbit = orbit.eval(age);
                if (orbit - orbit_half).abs() >= 0.01 {
                    p.pos =
                        Mat3::from_rotation_y(rotation_angle((orbit - orbit_half) * dt)) * p.pos;
                }
            }
            p.rotation += (spin.eval(age) - rot_half) * dt;
            p.vel.y -= (gravity.eval(age) - grav_half) * gravity_dt;
            let slow = drag.eval(age) * drag_k;
            if slow != 0.0 {
                p.vel *= (1.0 - slow).max(0.0);
            }
            p.color = Vec4::new(
                red.eval(age),
                green.eval(age),
                blue.eval(age),
                alpha.eval(age),
            );
            self.max_alpha = self.max_alpha.max(p.color.w);
            p.frame = if d.fps != 0 {
                ((d.fps as f32 * age) as i32).rem_euclid(frames) as u32
            } else {
                (((age / p.life) * frames as f32) as i32).rem_euclid(frames) as u32
            };
            i += 1;
        }
    }

    /// `Emitter::UpdateLight`: at the emitter origin, colour/radius from curves
    /// 22–25 at emitter time, intensity = max particle alpha.
    pub fn light(&self, d: &Data, coords: Coords) -> Option<LightState> {
        if !d.light() {
            return None;
        }
        let t = self.time;
        Some(LightState {
            position: self.rot * self.offset + coords.pos,
            color: Vec3::new(
                d.curve(c::LIGHT_RED).eval(t),
                d.curve(c::LIGHT_GREEN).eval(t),
                d.curve(c::LIGHT_BLUE).eval(t),
            ),
            radius: d.curve(c::LIGHT_RADIUS).eval(t),
            intensity: self.max_alpha.clamp(0.0, 1.0),
        })
    }
}

/// The spread (radians), speed and spawn radius curves at the emitter time, read once per update's emissions.
#[derive(Clone, Copy)]
struct EmitAt {
    spread: f32,
    speed: f32,
    radius: f32,
}

/// Segments a [`Baked`] curve holds; a curve with more points is looked up unbaked.
const BAKED_SEGMENTS: usize = 12;

/// One segment of a baked curve: the lookup's end `x`, start point and slope.
#[derive(Clone, Copy, Default)]
struct Segment {
    x0: f32,
    x1: f32,
    y0: f32,
    slope: f32,
}

/// A [`Curve`] with each segment's slope taken once, so the lookup per particle is a scan and a
/// multiply-add with the same result as [`Curve::eval`].
struct Baked<'a> {
    curve: &'a Curve,
    segments: [Segment; BAKED_SEGMENTS],
    len: usize,
}

impl<'a> Baked<'a> {
    fn new(curve: &'a Curve) -> Self {
        let mut segments = [Segment::default(); BAKED_SEGMENTS];
        let mut len = 0;
        for (segment, w) in segments.iter_mut().zip(curve.points.windows(2)) {
            let ([x0, y0], [x1, y1]) = (w[0], w[1]);
            *segment = Segment {
                x0,
                x1,
                y0,
                slope: if x1 > x0 { (y1 - y0) / (x1 - x0) } else { 0.0 },
            };
            len += 1;
        }
        Baked {
            curve,
            segments,
            len,
        }
    }

    fn eval(&self, t: f32) -> f32 {
        if self.curve.points.len() > BAKED_SEGMENTS + 1 {
            return self.curve.eval(t);
        }
        for s in &self.segments[..self.len] {
            if t <= s.x1 {
                return (t - s.x0) * s.slope + s.y0;
            }
        }
        0.0
    }
}

/// `Emitter::CatmullRomPoint`: the Catmull-Rom point at `t` between `p[1]` and `p[2]`.
fn catmull_rom(p: [Vec3; 4], t: f32) -> Vec3 {
    let [p0, p1, p2, p3] = p;
    (p1 * 2.0
        + (p2 - p0) * t
        + (p0 * 2.0 - p1 * 5.0 + p2 * 4.0 - p3) * t * t
        + (p1 * 3.0 - p0 - p2 * 3.0 + p3) * t * t * t)
        * 0.5
}

/// An integer hash with full avalanche (Wellons' "lowbias32"): the CRT seed of emitter `stream`.
fn lowbias32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}
