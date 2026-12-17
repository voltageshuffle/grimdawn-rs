//! Animated scenery: a `Decoration` / `WeatherDecoration` record's `animation`
//! (windmills, swinging lanterns, carts, ...).
//!
//! Game.dll:
//! - `Decoration::Load`: `animation` (the base), `playOnce`, and
//!   `animation1`..`animation5` each kept with its `animationNChance` when that
//!   is > 0.
//! - `Decoration::InitialUpdate` plays the base animation once
//!   (speed 1); `Decoration::AnimationCallback`, on its "End",
//!   unless `playOnce`, plays `GetRandomAnimation`: r = rand() /
//!   32767 · 100, walk the list subtracting chances until r ≤ a chance (that
//!   one), else the base. So a decoration loops through its animations; with
//!   `playOnce` it stops on the last frame.
//! - `WeatherDecoration` (`WeatherDecoration::vftable`; `WeatherDecoration::Load`,
//!   `WeatherDecoration::InitialUpdate`, `WeatherDecoration::UpdateSelf`): plays one
//!   `GetRandomAnimation` looped; speed 1, or with `animateAtWindSpeed`
//!   `min + (max − min) · normalised wind` (`min/maxAnimateWindMultiplier`).
//!
//! - `Floater` (a `Decoration` that bobs on water, 9 stock records: barrels,
//!   boats, a coffin, a corpse; class "Floater" `Floater::RegisterClass`, vtable
//!   `Floater::vftable`; [`Floater`]): `Floater::Load` reads `bobTime` (s → ms),
//!   `bobMax`, `alwaysBob`, then `Decoration::Load`, and draws its first target
//!   t = `FGenerate(bobMax / 2, bobMax)`, from −t, timer 0.
//!   `Floater::OnAddToLevel` keeps its placed coords. `Floater::UpdateSelf` (in a
//!   region, no parent): timer += dt; past `bobTime` the target becomes the
//!   start and a new one is drawn on the other side (`FGenerate(bobMax / 2,
//!   bobMax)` after a target ≤ 0, else `FGenerate(−bobMax / 2, −bobMax)`), the
//!   timer restarts and `World::CreatePointDisturbance` runs at its coords with
//!   radius |the half extents of its region box| (`Entity.regionBoundingBox`,
//!   `SetRegionBoundingBox`), strength 1, falloff, splash 0; then its coords are
//!   the placed ones raised by from + (to − from) · (sin(timer / bobTime · π −
//!   π/2) + 1) / 2.
//!
//! PORT: `animateAtWindSpeed` (no stock record sets it) and the
//! `windDirectionBone` turn toward the wind (`WeatherDecoration::TweakPose`) /
//! its weather particle funnel are not ported; `rand()` and `FGenerate` are
//! `gd_game_core::rng`; `alwaysBob` is not read (its consumer is not traced); a floater's
//! region box is its mesh box through its placement (world axes).
use crate::prelude::*;
use anvil_platform::collections::ArrayVec;
use gd_formats::anm::Animation;
use gd_formats::arz::Record;
use gd_formats::sym::Sym;
use gd_game_core::character::AnimCache;
use gd_render::model::Animator;

pub struct DecorationAnimPlugin;

impl Plugin for DecorationAnimPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            ((start_animations, next_animation).chain(), bob_floaters),
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct DecorationAnims {
    pub base: &'static str,
    /// `animation1..5` with their chance in percent (> 0); the first `choices` are set.
    paths: [(&'static str, f32); 5],
    choices: u8,
    pub play_once: bool,
    /// `WeatherDecoration`: one random pick, looped.
    pub weather: bool,
}
anvil_ecs::components!(DecorationAnims);

/// The parsed animations of a [`DecorationAnims`]: the base, then each choice (`None`: unreadable, the animation
/// stays).
struct AnimClips(ArrayVec<Option<Handle<Animation>>, 6>);
anvil_ecs::components!(AnimClips);

impl DecorationAnims {
    pub fn from_record(rec: &Record) -> Option<Self> {
        let weather = match rec.class {
            "Decoration" | "Floater" => false,
            "WeatherDecoration" => true,
            _ => return None,
        };
        let base = rec.str("animation")?;
        let mut paths = [("", 0.0); 5];
        let mut choices = 0;
        for i in 1..=5 {
            let chance = rec.f32(&text!("animation", i, "Chance")).unwrap_or(0.0);
            if let Some(path) = rec.str(&text!("animation", i))
                && chance > 0.0
            {
                paths[choices] = (path, chance);
                choices += 1;
            }
        }
        Some(Self {
            base,
            paths,
            choices: choices as u8,
            play_once: rec.bool("playOnce"),
            weather,
        })
    }

    /// `GetRandomAnimation` for a roll `r` in [0, 100]: 0 is the base, i + 1 the choice i.
    pub fn pick(&self, r: f32) -> usize {
        let mut sum = 0.0;
        for (i, (_, chance)) in self.paths[..self.choices as usize].iter().enumerate() {
            if r - sum <= *chance {
                return i + 1;
            }
            sum += chance;
        }
        0
    }
}

/// `rand() · 0.003051851` (rand in 0..=32767).
fn roll() -> f32 {
    gd_game_core::rng::i32(0..=32767) as f32 * 0.003_051_851
}

fn start_animations(
    mut commands: Commands,
    new: Query<(Entity, &DecorationAnims), Added<DecorationAnims>>,
    data: Res<gd_game_core::data::GameData>,
    mut anims: ResMut<AnimCache>,
) {
    for (e, d) in &new {
        let clips = AnimClips(
            core::iter::once(d.base)
                .chain(d.paths[..d.choices as usize].iter().map(|p| p.0))
                .map(|path| anims.anim(&data, Sym::new(path)))
                .collect(),
        );
        let first = if d.weather { d.pick(roll()) } else { 0 };
        if let Some(anim) = clips.0[first].clone() {
            commands.entity(e).try_insert(Animator {
                anim,
                time: 0.0,
                speed: 1.0,
                looped: d.weather,
            });
        }
        commands.entity(e).try_insert(clips);
    }
}

fn next_animation(
    mut q: Query<(&DecorationAnims, &AnimClips, &mut Animator)>,
    anims: Res<AnimCache>,
) {
    for (d, clips, mut a) in &mut q {
        if a.looped || d.play_once {
            continue;
        }
        let Some(clip) = anims.store.get(&a.anim) else {
            continue;
        };
        let len = clip.num_frames.saturating_sub(1) as f32 / clip.frame_rate.max(1) as f32;
        if a.time < len {
            continue;
        }
        let over = a.time - len;
        if let Some(anim) = clips.0[d.pick(roll())].clone() {
            a.anim = anim;
        }
        a.time = over;
    }
}

#[derive(Clone, PartialEq)]
pub struct Floater {
    /// `bobTime` in ms.
    period_ms: i32,
    max: f32,
    /// The start and target heights of the current bob, ms into it.
    from: f32,
    to: f32,
    timer_ms: i32,
    /// The placed height (local), and the disturbance radius.
    base_y: f32,
    pub radius: f32,
}
anvil_ecs::components!(Floater);

impl Floater {
    /// `Floater::Load`; its first target is drawn by [`Floater::place`].
    pub fn from_record(rec: &Record) -> Option<Self> {
        if rec.class != "Floater" {
            return None;
        }
        Some(Self {
            period_ms: (rec.f32("bobTime").unwrap_or(0.0) * 1000.0) as i32,
            max: rec.f32("bobMax").unwrap_or(0.0),
            from: 0.0,
            to: 0.0,
            timer_ms: 0,
            base_y: 0.0,
            radius: 0.0,
        })
    }

    /// `OnAddToLevel`: its placed local height and the half extents of its region box (`box_min`, `box_max`).
    /// Each placed one draws its own first target (`Load` runs per object; the record's parse is shared here).
    pub fn place(&mut self, base_y: f32, box_min: Vec3, box_max: Vec3) {
        self.to = generate(self.max * 0.5, self.max);
        self.from = -self.to;
        self.base_y = base_y;
        self.radius = ((box_max - box_min) * 0.5).length();
    }

    /// `UpdateSelf`'s step: whether the bob turned (the disturbance), and the height offset.
    /// PORT: a record without a positive `bobTime` stays still (the bob's phase divides by it).
    fn step(&mut self, dt_ms: i32) -> (bool, f32) {
        if self.period_ms <= 0 {
            return (false, 0.0);
        }
        self.timer_ms += dt_ms;
        let turned = self.timer_ms > self.period_ms;
        if turned {
            self.from = self.to;
            self.to = if self.to <= 0.0 {
                generate(self.max * 0.5, self.max)
            } else {
                generate(self.max * -0.5, -self.max)
            };
            self.timer_ms = 0;
        }
        let k = ((self.timer_ms as f32 / self.period_ms as f32 * core::f32::consts::PI
            - core::f32::consts::FRAC_PI_2)
            .sin()
            + 1.0)
            * 0.5;
        (turned, k * (self.to - self.from) + self.from)
    }
}

/// `RandomUniformLocked::FGenerate(lo, hi)` (PORT: `gd_game_core::rng`).
fn generate(lo: f32, hi: f32) -> f32 {
    lo + (hi - lo) * gd_game_core::rng::f32()
}

/// `Floater::UpdateSelf`: bob, and disturb the grass and water at each turn (module doc).
fn bob_floaters(
    time: Res<Time>,
    mut q: Query<(&mut Floater, &mut Transform, &GlobalTransform)>,
    mut out: MessageWriter<gd_game_core::visuals::PointDisturbance>,
    mut carry: Local<f32>,
) {
    let ms = time.delta_secs() * 1000.0 + *carry;
    let dt_ms = ms.floor();
    *carry = ms - dt_ms;
    let dt_ms = dt_ms as i32;
    for (mut f, mut tf, gt) in &mut q {
        let (turned, y) = f.step(dt_ms);
        if turned {
            out.write(gd_game_core::visuals::PointDisturbance {
                pos: gt.translation(),
                radius: f.radius,
                strength: 1.0,
                falloff: true,
                splash: 0,
            });
        }
        tf.translation.y = f.base_y + y;
    }
}
