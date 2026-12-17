//! What gameplay asks the presentation to show or play: plain data components and
//! messages that grimdawn dresses with meshes, particles and sounds. Headless, inert.
use crate::prelude::*;

/// What to play; the game resolves it into a running particle effect.
#[derive(Clone)]
pub struct EffectSpec {
    pub source: EffectSource,
    /// Remove the entity once every emitter has finished (`EffectEntity` self-delete).
    pub despawn_when_complete: bool,
    pub scale: f32,
    /// `DisableLooping`: looping emitters end after one cycle.
    pub no_loop: bool,
}
anvil_ecs::components!(EffectSpec);

/// `EffectEntity::SetAnchored(true)` with `SetAnchor1` / `SetAnchor2`: the effect's two
/// world anchor points, kept current by gameplay; emitters emit along the band between them.
#[derive(Clone, Copy, PartialEq)]
pub struct EffectAnchors(pub Vec3, pub Vec3);
anvil_ecs::components!(EffectAnchors);

/// `EffectEntity::StopEmitting`: every emitter stops; live particles finish. One that isn't
/// simulated (far away / hidden) is removed at once when self-deleting.
pub struct StopEmitting;
anvil_ecs::components!(StopEmitting);

/// `TrailEffect::StartPulse`: the trail's segments pulse their alpha (`pulseAlphaMin` ↔
/// `pulseAlphaMax` every `pulseAlphaCycleTime` s).
pub struct StartPulse;
anvil_ecs::components!(StartPulse);

/// The character is not drawn: `Actor::SetVisibility(false)`. Neither the mesh, its
/// attachments nor its directional shadow; separate entities (effects, pets, UI) stay.
pub struct Hidden;
anvil_ecs::components!(Hidden);

pub struct Restart(pub EffectSpec);
anvil_ecs::components!(Restart);

#[derive(Clone)]
pub enum EffectSource {
    Pfx(Sym),
    /// An `EffectEntity` record, interned when the request is made.
    Record(Sym),
}

impl EffectSpec {
    pub fn pfx(path: Sym) -> Self {
        Self::new(EffectSource::Pfx(path))
    }
    pub fn record(record: Sym) -> Self {
        Self::new(EffectSource::Record(record))
    }
    fn new(source: EffectSource) -> Self {
        Self {
            source,
            despawn_when_complete: false,
            scale: 1.0,
            no_loop: false,
        }
    }
}

/// An `EffectEntity` record whose `decal` the presentation places at this entity's transform.
pub struct PendingDecal(pub &'static str);
anvil_ecs::components!(PendingDecal);

/// A dying particle's ground decal (a `DecalType` record) to place at this
/// transform (`sim::EmitterState::dropped`): the blood splatters of the
/// death / gib blood clouds.
pub struct DropDecal(pub gd_formats::sym::Sym);
anvil_ecs::components!(DropDecal);

pub struct FxMeshRequest(pub Sym);
anvil_ecs::components!(FxMeshRequest);

/// A plain story object's model: the presentation builds the record's `mesh`, its
/// `CreateEntity` attachments and lights (`Actor::CreateAttachmentsFromMesh`) and animations.
#[derive(Clone)]
pub struct DecorationRequest {
    pub record: String,
    pub mesh: String,
}
anvil_ecs::components!(DecorationRequest);

/// A lightning bolt: `record` from `from` (ignored with `fromSky`) to `to`.
pub struct PendingBolt {
    pub record: Sym,
    pub from: Vec3,
    pub to: Vec3,
}
anvil_ecs::components!(PendingBolt);

/// A ribbon trail to attach to `owner` (a projectile): `record`, fallback
/// width, and the owner-local anchor points of its edges.
#[derive(Clone)]
pub struct TrailRequest {
    pub owner: Entity,
    pub record: Sym,
    pub width: f32,
    pub anchors: Option<(Vec3, Vec3)>,
}
anvil_ecs::components!(TrailRequest);

pub struct ProjectileMesh(pub Sym, pub f32, pub Option<Sym>);
anvil_ecs::components!(ProjectileMesh);

pub struct ProjectileModelOf(pub Entity);
anvil_ecs::components!(ProjectileModelOf);

/// A buff's character effect on `owner` (a child of it), removed with the buff
/// (`Character::AddParticleEffect`); moves with [`BuffFx::point`]'s bone.
pub struct BuffFx {
    pub owner: Entity,
    pub skill: gd_formats::sym::Sym,
    /// From a toggled skill (`Skill::IsAutoToggle`): the `toggledAurasSelf` option hides it
    /// on the player.
    pub toggled: bool,
    /// The mesh attach point it rides (`Actor::Attach`); `None`: the character's origin.
    pub point: Option<&'static str>,
}
anvil_ecs::components!(BuffFx);

/// On a caster, for the length of its cast: the skill's animation-driven effects (`Skill::ParticleEffect1..3`,
/// [`crate::skill_fx::particle_effect`]); `slots[n]` is the effect record and the attach point (empty:
/// the origin) of effect n + 1. The clip's `PS{n}Start` starts it on the caster, `PS{n}End` (or the cast's
/// end) stops it. Each started effect is a [`BuffFx`] child of the caster with a [`SkillPfxSlot`].
#[derive(Clone)]
pub struct SkillPfx {
    pub skill: gd_formats::sym::Sym,
    pub slots: [Option<(gd_formats::sym::Sym, gd_formats::sym::Sym)>; 3],
}
anvil_ecs::components!(SkillPfx);

/// Marks a [`BuffFx`] started by `PS{n}Start` (0-based `n`); the entity ends with `StopEmitting`.
pub struct SkillPfxSlot(pub u8);
anvil_ecs::components!(SkillPfxSlot);

/// A looping `SoundPak` for as long as this entity lives: at the [`on`](Self::on) entity
/// (`SoundPak::Track`), else at [`at`](Self::at); when the entity goes it fades out over
/// [`fade`](Self::fade) seconds (`SoundPak::FadeLastPlayedSound`).
#[derive(Clone)]
pub struct SoundLoop {
    pub pak: &'static str,
    pub on: Option<Entity>,
    pub at: Vec3,
    pub fade: f32,
}
anvil_ecs::components!(SoundLoop);

/// `CharFxPak::Stop`'s `stopSound`: played at `on` when the carrying entity goes.
#[derive(Clone)]
pub struct StopSound {
    pub pak: &'static str,
    pub on: Entity,
}
anvil_ecs::components!(StopSound);

/// A camera shake (`FxPak::OnAddToLevel`: `cameraShakeDuration`, `cameraShakeAmplitude`).
/// `own`: the player's own shake, always applied; else only a position in view shakes.
#[derive(Clone, Copy)]
pub struct CameraShake {
    pub ms: f32,
    pub amp: f32,
    pub at: Vec3,
    pub own: bool,
}
anvil_ecs::messages!(CameraShake);

/// `World::CreatePointDisturbance`: pushes the grass aside and ripples the water. `splash`:
/// the water type's splash effect (0 none, 1 only when the point is under the surface, 2, 3).
#[derive(Clone, Copy)]
pub struct PointDisturbance {
    pub pos: Vec3,
    pub radius: f32,
    pub strength: f32,
    pub falloff: bool,
    pub splash: u8,
}
anvil_ecs::messages!(PointDisturbance);

/// `World::CreateLineDisturbance`: with L = |to − from|, a [`PointDisturbance`] of radius
/// 1, falloff, at `Lerp(from, to, i / L)` for i in 0..int(L).
#[derive(Clone, Copy)]
pub struct LineDisturbance {
    pub from: Vec3,
    pub to: Vec3,
    pub strength: f32,
    pub splash: u8,
}
anvil_ecs::messages!(LineDisturbance);

impl LineDisturbance {
    /// The point disturbances it makes (1 m apart from `from`; none under 1 m).
    pub fn points(&self) -> impl Iterator<Item = PointDisturbance> + '_ {
        let len = self.from.distance(self.to);
        let step = 1.0 / len;
        (0..len as i32).map(move |i| PointDisturbance {
            pos: self.from.lerp(self.to, i as f32 * step),
            radius: 1.0,
            strength: self.strength,
            falloff: true,
            splash: self.splash,
        })
    }
}

#[derive(Clone)]
pub struct PlaySound {
    pub pak: &'static str,
    pub at: Option<Vec3>,
}
anvil_ecs::messages!(PlaySound);

/// Play one variant of a `SoundPak` record at an entity, tracking it while it lives
/// (`SoundPak::Track`).
#[derive(Clone)]
pub struct PlaySoundOn {
    pub pak: &'static str,
    pub on: Entity,
    pub at: Vec3,
}
anvil_ecs::messages!(PlaySoundOn);

/// When the first effect matching `GD_SHOT_ON` played.
#[cfg(feature = "dev")]
#[derive(Default)]
pub struct ShotTrigger(pub Option<anvil_platform::time::Instant>);
#[cfg(feature = "dev")]
anvil_ecs::resources!(ShotTrigger);

/// Starts the screenshot timer ([`ShotTrigger`]) for a record matching `GD_SHOT_ON`. Queued.
#[cfg(feature = "dev")]
pub fn notify(commands: &mut Commands, record: &str) {
    let record = record.to_owned();
    commands.queue(move |world: &mut World| notify_world(world, &record));
}

#[cfg(not(feature = "dev"))]
#[inline(always)]
pub fn notify(_commands: &mut Commands, _record: &str) {}

#[cfg(feature = "dev")]
pub fn notify_world(world: &mut World, record: &str) {
    let Some(want) = world.resource::<crate::hooks::Hooks>().shot.on.clone() else {
        return;
    };
    let mut trigger = world.get_resource_or_init::<ShotTrigger>();
    if trigger.0.is_none()
        && record
            .to_ascii_lowercase()
            .contains(&want.to_ascii_lowercase())
    {
        info!("GD_SHOT_ON: ", record);
        trigger.0 = Some(anvil_platform::time::Instant::now());
    }
}

#[cfg(not(feature = "dev"))]
#[inline(always)]
pub fn notify_world(_world: &mut World, _record: &str) {}

/// An fx record's values, read once ([`FxInfo::of`]): what [`spawn_fx`] plays and spawns.
pub struct FxInfo {
    /// An `FxPak` or class-less `charfxpak.tpl` record: a bundle of the lists below.
    pub pak: bool,
    /// [`crate::combat_sounds::fx_pak_sound`] (paks only).
    pub sound: Option<&'static str>,
    /// `cameraShakeDuration` (ms) and `cameraShakeAmplitude`, when both are above 0.0001.
    pub shake: Option<(f32, f32)>,
    /// `disturbanceRadius` when above 0.0001, else 0.
    pub disturbance: f32,
    pub meshes: Vec<Sym>,
    pub particles: Vec<Sym>,
    /// An `EffectEntity` with a `decal`.
    pub decal: bool,
}

impl FxInfo {
    /// `record`'s info; `None` for an unknown record.
    pub fn of(data: &crate::data::GameData, record: Sym) -> Option<&'static FxInfo> {
        static BAKED: gd_formats::arz::Side<FxInfo> = gd_formats::arz::Side::new();
        let rec = data.db.get_sym(record)?;
        BAKED.get(rec, || {
            // FX paks: `FxPak` records and the class-less `charfxpak.tpl` ones.
            let pak = rec.class == "FxPak" || rec.get("particleEffectNames").is_some();
            let (secs, amp) = (
                rec.f32("cameraShakeDuration").unwrap_or(0.0),
                rec.f32("cameraShakeAmplitude").unwrap_or(0.0),
            );
            let radius = rec.f32("disturbanceRadius").unwrap_or(0.0);
            FxInfo {
                pak,
                sound: if pak {
                    crate::combat_sounds::fx_pak_sound(rec)
                } else {
                    None
                },
                shake: (secs > 0.0001 && amp > 0.0001).then_some((secs * 1000.0, amp)),
                disturbance: if radius > 0.0001 { radius } else { 0.0 },
                meshes: rec.strs_iter("meshEffectNames").map(Sym::new).collect(),
                particles: rec.strs_iter("particleEffectNames").map(Sym::new).collect(),
                decal: rec.str("decal").is_some(),
            }
        })
    }
}

pub fn spawn_fx(
    commands: &mut Commands,
    data: &crate::data::GameData,
    record: Sym,
    tf: Transform,
) -> Option<Entity> {
    notify(commands, record.as_str());
    let info = FxInfo::of(data, record)?;
    if info.pak {
        if let Some(pak) = info.sound {
            commands.write_message(PlaySound {
                pak,
                at: Some(tf.translation),
            });
        }
        // `FxPak::OnAddToLevel`: a pak with a shake duration and amplitude shakes the camera once.
        if let Some((ms, amp)) = info.shake {
            commands.write_message(CameraShake {
                ms,
                amp,
                at: tf.translation,
                own: false,
            });
        }
        // A `disturbanceRadius` above 0.0001: strength 5, falloff, no splash.
        if info.disturbance > 0.0 {
            commands.write_message(PointDisturbance {
                pos: tf.translation,
                radius: info.disturbance,
                strength: 5.0,
                falloff: true,
                splash: 0,
            });
        }
        for &m in &info.meshes {
            commands.spawn((FxMeshRequest(m), tf));
        }
        let mut first = None;
        for &e in &info.particles {
            let id = spawn_fx(commands, data, e, tf);
            first = first.or(id);
        }
        return first;
    }
    if info.decal {
        commands.spawn((PendingDecal(record.as_str()), tf));
    }
    let mut spec = EffectSpec::record(record);
    spec.despawn_when_complete = true;
    spec.no_loop = true;
    Some(commands.spawn((spec, tf)).id())
}

/// A mesh's trail anchors (`Anchor1`/`Anchor2`, or `Anchor3`/`Anchor4` for
/// `second`) in mesh space, bind pose; `None` without the first one.
pub fn anchors_of(msh: &gd_formats::msh::Mesh, second: bool) -> Option<(Vec3, Vec3)> {
    let (a, b) = if second {
        ("Anchor3", "Anchor4")
    } else {
        ("Anchor1", "Anchor2")
    };
    let at = |name| crate::casting::attach_point_bind(msh, name);
    Some((at(a)?, at(b).unwrap_or(Vec3::ZERO)))
}
