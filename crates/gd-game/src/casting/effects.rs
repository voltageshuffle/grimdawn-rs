//! Character effects of skills: the paks buffs put on a character, the animation-driven hand / body effects of a
//! cast, the end-of-buff pak and the timed buffs' run-out.
//!
//! Animation-driven effects (`Skill::ParticleEffect1..3`, [`skill_pfx`]): the cast's clip carries `PS1Start` /
//! `PS1End` (and 2, 3) callbacks; at `PS{n}Start` the skill's `particleEffectName{n}` is attached to the caster
//! at `particleEffectAttachPoint{n}` and starts emitting, at `PS{n}End` (or when the cast is cancelled) it stops
//! emitting and its particles finish. The attach point is the mesh's by name (`Actor::Attach`: the named
//! point's parent bone × the point, followed every frame in the posed skeleton; `FXForward` rides `Target_CTRL`,
//! chest high, about 0.5 m in front of the human mesh and 1.4 m in front of the forms'; a name the mesh lacks is
//! the character's origin). So the effect
//! appears when the clip's swing does, where the weapon / claws / body are, not at the cast request. PORT: each
//! start spawns a new effect entity (the engine resets and restarts one object per skill); a weapon-pool skill's
//! effects are its pick's (`SkillActivatedWeaponPool::GetParticleEffect{n}`; the pick is made at cast start,
//! `weapon_pool::pool_cast_starts`); `boneList` of an effect record is not used (`PullParentBones` has no caller).

use super::*;

/// Spawns a pak's effects on `owner`, replacing its earlier ones for the same skill (`SkillManager::AddCharFxPak`);
/// returns the effect entities.
pub(crate) fn spawn_pak_on(
    w: &mut World,
    effects: &[(PakFx, Option<&'static str>)],
    owner: Entity,
    skill: Sym,
    toggled: bool,
) -> Vec<Entity> {
    let old: Vec<Entity> = w
        .query::<(Entity, &BuffFx)>()
        .iter(w)
        .filter(|(_, b)| b.owner == owner && b.skill == skill)
        .map(|(e, _)| e)
        .collect();
    for e in old {
        w.despawn(e);
    }
    let mut out = Vec::new();
    let bind = |w: &World, p: &str| {
        let c = w.get::<Character>(owner)?;
        attach_point_bind(c.mesh(w.resource::<Assets<Msh>>()), p)
    };
    for &(n, point) in effects {
        let origin = point == Some("");
        let named = point.filter(|p| !p.is_empty() && bind(w, p).is_some());
        let at = if origin {
            Vec3::ZERO
        } else {
            named.and_then(|p| bind(w, p)).unwrap_or(Vec3::Y)
        };
        let marker = BuffFx {
            owner,
            skill,
            toggled,
            point: named,
        };
        let fx = match n {
            PakFx::Mesh(mesh) => w
                .spawn((
                    gd_game_core::visuals::FxMeshRequest(mesh),
                    Transform::from_translation(at),
                    marker,
                ))
                .id(),
            PakFx::Particle(n) => w
                .spawn((
                    gd_game_core::visuals::EffectSpec::record(n),
                    Transform::from_translation(at),
                    marker,
                ))
                .id(),
        };
        if w.get_entity(owner).is_ok() {
            w.entity_mut(fx).insert(ChildOf(owner));
        }
        out.push(fx);
    }
    out
}

/// `Skill::CreateEndBuffSelfFx` (`ApplyBuffSelfEffects(false)`: a toggle or form switching off): the skill's
/// `endBuffSelfNames` pak of its level (clamped) in the world at the caster's coords `at`, then each learned
/// modifier's own ([`end_buff_mods_fx`]). PORT: the engine runs the modifiers' ones twice (once from the skill's
/// `CreateEndBuffSelfFx`, once from `ApplyActivatedVisualEffects` on each modifier); here once. The shapeshift
/// form's end plays the skill's pak only; no timed buff plays it when it runs out (`SkillSecondary_BuffSelfDuration::
/// ReceiveActiveUpdate` reaches `ApplyBuffSelfEffects` through `ApplyActivatedVisualEffects` with a flag of the
/// skill that is not resolved here).
pub(crate) fn end_buff_fx(
    commands: &mut Commands,
    data: &GameData,
    rec: &Record,
    li: usize,
    at: Vec3,
) {
    if let Some(pak) =
        gd_game_core::skill_fx::baked(rec).lvl(gd_game_core::skill_fx::Lvl::EndBuffSelf, li)
    {
        spawn_fx(commands, data, pak, Transform::from_translation(at));
    }
}

/// `Skill::CreateEndBuffSelfFx` for the learned and gear modifiers: each one's `endBuffSelfNames` pak of its own
/// level in the world at `at`.
pub(crate) fn end_buff_mods_fx(
    commands: &mut Commands,
    data: &GameData,
    mods: &[(&Record, usize)],
    at: Vec3,
) {
    for &(m, ml) in mods {
        if let Some(pak) =
            gd_game_core::skill_fx::baked(m).lvl(gd_game_core::skill_fx::Lvl::EndBuffSelf, ml)
        {
            spawn_fx(commands, data, pak, Transform::from_translation(at));
        }
    }
}

/// A cast of `skill` begins: its animation-driven effects ([`gd_game_core::visuals::SkillPfx`]) are resolved once
/// (`Skill::GetParticleEffect{n}` with the modifiers `mods`, `GetParticleEffectAttach{n}`) and kept on the
/// caster until the cast ends; a skill with none leaves the caster without. Replaces the previous cast's.
pub(crate) fn begin_pfx(
    commands: &mut Commands,
    caster: Entity,
    skill: Sym,
    rec: &Record,
    mods: &[(&Record, usize)],
) {
    let slots = [0, 1, 2].map(|n| {
        let fx = gd_game_core::skill_fx::particle_effect(rec, n, mods)?;
        let point = gd_game_core::skill_fx::particle_attach(rec, n)
            .unwrap_or_else(|| gd_game_core::fixed_sym!(""));
        Some((fx, point))
    });
    let mut e = commands.entity(caster);
    if slots.iter().any(Option::is_some) {
        e.try_put(gd_game_core::visuals::SkillPfx { skill, slots });
    } else {
        e.try_strip::<gd_game_core::visuals::SkillPfx>();
    }
}

/// `SkillManager::HandleSkillAnimationCallback` / `Skill::ParticleEffect{1,2,3}`: the cast's clip starts effect n
/// at `PS{n}Start` and stops it at `PS{n}End`; the cast's end (`End`, or the character leaving the Cast state:
/// `SkillManager::CancelSkillAction`) stops them all. A started effect is attached to the caster's attach point
/// (`Character::AddParticleEffect` / `StartParticleEffect`: `Actor::Attach` by name), so it follows the posed
/// bone ([`BuffFx::point`]); a name the mesh lacks is the character's origin (`Actor::GetAttachedCoords` of an
/// unknown point is the identity). Starting an effect that still emits restarts it (`EffectEntity::Reset`).
/// PORT: each start spawns a new effect entity; the old one finishes its particles.
pub(super) fn skill_pfx(
    mut commands: Commands,
    mut events: MessageReader<AnimCallback>,
    meshes: Res<Assets<Msh>>,
    casters: Query<(&gd_game_core::visuals::SkillPfx, &Character)>,
    live: Query<
        (Entity, &BuffFx, &gd_game_core::visuals::SkillPfxSlot),
        Without<gd_game_core::visuals::StopEmitting>,
    >,
    acting: Query<(Entity, &Character), With<gd_game_core::visuals::SkillPfx>>,
) {
    use gd_formats::anm::Callback::{End, Ps1End, Ps1Start, Ps2End, Ps2Start, Ps3End, Ps3Start};
    let stop = |commands: &mut Commands, owner: Entity, slot: Option<u8>| {
        for (e, b, s) in &live {
            if b.owner == owner && slot.is_none_or(|n| n == s.0) {
                commands
                    .entity(e)
                    .try_put(gd_game_core::visuals::StopEmitting);
            }
        }
    };
    for ev in events.read() {
        let (slot, start) = match ev.name {
            Ps1Start => (0, true),
            Ps1End => (0, false),
            Ps2Start => (1, true),
            Ps2End => (1, false),
            Ps3Start => (2, true),
            Ps3End => (2, false),
            End => {
                // The ended clip's own `End` only: an older clip's may arrive the frame a new cast starts.
                if casters
                    .get(ev.entity)
                    .is_ok_and(|(_, c)| c.callbacks_after_cast())
                {
                    stop(&mut commands, ev.entity, None);
                    commands
                        .entity(ev.entity)
                        .try_strip::<gd_game_core::visuals::SkillPfx>();
                }
                continue;
            }
            _ => continue,
        };
        let Ok((pfx, ch)) = casters.get(ev.entity) else {
            continue;
        };
        if !ev.cast || !ch.callbacks_after_cast() {
            continue;
        }
        stop(&mut commands, ev.entity, Some(slot));
        let Some((fx, point)) = pfx.slots[slot as usize].filter(|_| start) else {
            continue;
        };
        let body = ch.mesh(&meshes);
        let named = (!point.as_str().is_empty() && body.attach_point(point.as_str()).is_some())
            .then(|| point.as_str());
        let at = named
            .and_then(|p| attach_point_bind(body, p))
            .unwrap_or(Vec3::ZERO);
        gd_game_core::visuals::notify(&mut commands, fx.as_str());
        let e = commands
            .spawn((
                gd_game_core::visuals::EffectSpec {
                    despawn_when_complete: true,
                    ..gd_game_core::visuals::EffectSpec::record(fx)
                },
                Transform::from_translation(at),
                BuffFx {
                    owner: ev.entity,
                    skill: pfx.skill,
                    toggled: false,
                    point: named,
                },
                gd_game_core::visuals::SkillPfxSlot(slot),
            ))
            .id();
        commands.entity(ev.entity).add_child(e);
    }
    // The cast left the Cast state (interrupted, or moved on): `CancelSkillAction`.
    for (e, c) in &acting {
        if c.state != CharState::Cast {
            stop(&mut commands, e, None);
            commands
                .entity(e)
                .try_strip::<gd_game_core::visuals::SkillPfx>();
        }
    }
}

/// Starts a buff's character effect pak on `owner` under `skill`; `toggled`: from a toggled skill.
pub(crate) fn attach_buff_fx(
    commands: &mut Commands,
    data: &GameData,
    pak: Sym,
    owner: Entity,
    skill: Sym,
    toggled: bool,
) {
    let Some(pak) = data.db.get_sym(pak).and_then(|r| CharPak::of(data, r)) else {
        return;
    };
    commands.queue(move |w: &mut World| {
        let fx = spawn_pak_on(w, &pak.effects, owner, skill, toggled);
        start_char_pak_sounds(w, &[pak.sounds], owner, &fx);
    });
}

pub(super) fn timed_buffs(
    mut s: ParamSet<(
        (
            Res<Profiles>,
            Commands,
            Res<Time>,
            Res<GameData>,
            Query<
                (
                    Entity,
                    &Transform,
                    Option<&mut Loadout>,
                    Option<&mut crate::monster_skills::MonsterSkills>,
                    Option<&mut crate::pets::Pet>,
                    Option<(
                        &crate::autocast::Autocasts,
                        &gd_game_core::combat::Combatant,
                    )>,
                ),
                (
                    Without<Dead>,
                    Or<(
                        With<Loadout>,
                        With<crate::monster_skills::MonsterSkills>,
                        With<crate::pets::Pet>,
                    )>,
                ),
            >,
            Query<(Entity, &BuffFx)>,
        ),
        (
            Res<Time>,
            Query<
                (
                    &mut ImmobilizeRefresh,
                    &mut crate::afflictions::Afflictions,
                    Option<&Loadout>,
                    Option<&crate::monster_skills::MonsterSkills>,
                ),
                Without<Dead>,
            >,
        ),
    )>,
) {
    let (p, a0, a1, a2, a3, a4) = s.p0();
    expire_buffs(p, a0, a1, a2, a3, a4);
    let (a0, a1) = s.p1();
    immobilize_holds(a0, a1);
}

/// Timed self buffs run out (every [`gd_game_core::skill_buffs::TimedBuffs`] store): their effects go,
/// `skillDeactivatedSound` plays at the caster, the profile rebuilds. A dead holder's are not run down.
pub(super) fn expire_buffs(
    profiles: Res<Profiles>,
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    mut q: Query<
        (
            Entity,
            &Transform,
            Option<&mut Loadout>,
            Option<&mut crate::monster_skills::MonsterSkills>,
            Option<&mut crate::pets::Pet>,
            Option<(
                &crate::autocast::Autocasts,
                &gd_game_core::combat::Combatant,
            )>,
        ),
        (
            Without<Dead>,
            Or<(
                With<Loadout>,
                With<crate::monster_skills::MonsterSkills>,
                With<crate::pets::Pet>,
            )>,
        ),
    >,
    fx: Query<(Entity, &BuffFx)>,
) {
    let dt = time.delta_secs();
    // Tick bypassing change detection: only an expiry is a change, else every `Changed` reader of `Loadout` /
    // `MonsterSkills` / `Pet` reruns each frame.
    for (e, tf, loadout, ms, pet, procs) in &mut q {
        let gone = if let Some(mut l) = loadout {
            // A life monitor's buff waits while life stays low (`Skill_PassiveOnLifeBuffSelf`'s `thresholdDuration`).
            let life_pct = procs.map_or(100.0, |(_, cb)| {
                100.0 * cb.life / profiles[cb.profile].sheet.life.max(1.0)
            });
            let held = |s: Sym| procs.is_some_and(|(a, _)| a.holds(s, life_pct));
            let gone = l.bypass_change_detection().buffs.tick(dt, held);
            if !gone.is_empty() {
                l.set_changed();
                commands.entity(e).try_put(ProfileDirty);
            }
            gone
        } else if let Some(mut m) = ms {
            let gone = m.bypass_change_detection().buffs.tick(dt, |_| false);
            if !gone.is_empty() {
                m.mark_profile_dirty();
            }
            gone
        } else if let Some(mut p) = pet {
            let gone = p.bypass_change_detection().buffs_mut().tick(dt, |_| false);
            if !gone.is_empty() {
                p.mark_profile_dirty();
            }
            gone
        } else {
            continue;
        };
        if gone.is_empty() {
            continue;
        }
        crate::skill_buffs::timed_buffs_ended(&mut commands, &data, &fx, e, tf.translation, &gone);
    }
}

/// [`ImmobilizeRefresh`]: each running Blade Barrier refreshes its hold.
pub(super) fn immobilize_holds(
    time: Res<Time>,
    mut q: Query<
        (
            &mut ImmobilizeRefresh,
            &mut crate::afflictions::Afflictions,
            Option<&Loadout>,
            Option<&crate::monster_skills::MonsterSkills>,
        ),
        Without<Dead>,
    >,
) {
    let dt = time.delta_secs();
    for (mut r, mut a, l, ms) in &mut q {
        let left = l
            .map(|l| &l.buffs.list)
            .into_iter()
            .chain(ms.map(|m| &m.buffs.list))
            .flatten()
            .find(|b| b.0 == r.skill)
            .map(|b| b.2)
            .filter(|l| *l > 0.0);
        let Some(left) = left else { continue };
        r.timer -= dt;
        if r.timer <= 0.0 {
            r.timer = IMMOBILIZE_PERIOD_SECS;
            a.hold(
                gd_sim::attributes::CombatType::Immobilize,
                left.min(IMMOBILIZE_HOLD_SECS),
            );
        }
    }
}
