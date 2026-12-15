//! Fear and confusion: the controller states the duration-damage manager's involuntary influences enter
//! while no hard crowd control runs (`DurationDamageManager::UpdateFxAndInfluence`; confusion before fear).
//!
//! - Confusion: `ControllerMonster::Confuse` → `ControllerMonsterStateConfused`: walks to a random point
//!   2 r..7 m from home (`ControllerMonster::FindRandomPoint`), and every `rand() % 2000 + 1000` ms attacks
//!   at random: `UseSkillOnPoint` with `ControllerMonster::ChooseBestSkill` (no target: only band-0 specials,
//!   then the attack skill, `ControllerMonster::IsSkillInProperRange`) at a point 2 r..5 m from home, used at
//!   once without walking there (`ControllerMonsterStateUseSkillOnPoint::OnBegin`). No target is set.
//! - Fear: `ControllerMonster::ScareMe` → `ControllerMonsterStateScared`: runs `max(fleeDistance, 5)` m
//!   directly away from the last attacker ([`Attackers::last`]) with ±1 m jitter, re-picking every 1–2 s and
//!   on the path's end / failure; an invalid enemy stops the flee. No roar, no flee count.
//!
//! Both run only for monsters; the player's controller ignores them.
//!
//! PORT: [`crate::afflictions::tick`] marks a feared / confused monster `Stunned` but not `Rooted`, and this
//! system drives it through `MonsterAi::path` + [`advance_steered`]; a failed path re-picks the point.
//! Pet-class pets and the player keep acting: their entries show on the HUD only. Scripted / patrolling /
//! spirit states are left alone.

use crate::afflictions::Afflictions;
use crate::combat::{HiddenFromCombat, MonsterAi, QuestMove, advance_steered, run_speed};
use crate::monster_skills::{MonsterSkills, Pick, skill_of, start};
use crate::movement::{CrowdAgent, Rooted, crowd_update};
use crate::nav::Nav;
use crate::prelude::*;
use gd_game_core::afflictions::AfflictionStage;
use gd_game_core::character::{CharState, Character};
use gd_game_core::combat::{Attackers, CombatSet, Combatant};
use gd_game_core::data::GameData;
use gd_sim::attributes::CombatType as T;

pub struct CcStatesPlugin;

impl Plugin for CcStatesPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            cc_states
                .after(CombatSet)
                .after(AfflictionStage::Tick)
                .before(crowd_update),
        );
    }
}

#[derive(Component, Default)]
struct CcControl {
    /// Confusion: seconds to the next random attack (`rand() % 2000 + 1000` ms).
    attack: f32,
    /// Fear: seconds to the next flee point re-pick (1–2 s).
    repick: f32,
}

/// One try of `ControllerMonster::FindRandomPoint`: a random point `min..max` m from home, on the navmesh
/// and more than 1 m from the monster.
fn one_point(nav: &Nav, me: Vec3, home: Vec3, min: f32, max: f32) -> Option<Vec3> {
    let dist = min + gd_game_core::rng::f32() * (max - min);
    let angle = gd_game_core::rng::f32() * core::f32::consts::TAU;
    let mut p = home + Vec3::new(angle.sin() * dist, 0.0, angle.cos() * dist);
    p.y = nav.0.ground([p.x, home.y + 0.5, p.z])?;
    ((p - me).length() > 1.0).then_some(p)
}

/// `ControllerMonster::FindRandomPoint`: up to 5 tries of [`one_point`].
fn random_point(nav: &Nav, me: Vec3, home: Vec3, min: f32, max: f32) -> Option<Vec3> {
    (0..5).find_map(|_| one_point(nav, me, home, min, max))
}

/// `out` refilled with the path from `me` to `to` without `me`'s own point; false (`out` empty): no path.
fn find_path(
    nav: &Nav,
    scratch: &mut gd_sim::nav::PathScratch,
    me: Vec3,
    to: Vec3,
    out: &mut Vec<Vec3>,
) -> bool {
    out.clear();
    match nav.0.find_path(
        scratch,
        me.to_array(),
        to.to_array(),
        crate::nav::PATH_BUDGET,
    ) {
        Some(p) => {
            out.extend(p.into_iter().skip(1).map(Vec3::from));
            true
        }
        None => false,
    }
}

/// `out` refilled with a path to a random point 2 r..7 m from home (empty: none found; a point without a path
/// tries the next).
fn wander_path(
    nav: &Nav,
    scratch: &mut gd_sim::nav::PathScratch,
    me: Vec3,
    home: Vec3,
    radius: f32,
    out: &mut Vec<Vec3>,
) {
    out.clear();
    let _found = (0..5)
        .filter_map(|_| one_point(nav, me, home, 2.0 * radius, 7.0))
        .any(|p| find_path(nav, scratch, me, p, out));
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)] // ECS query tuple and system params
fn cc_states(
    profiles: Res<Profiles>,
    mut commands: Commands,
    mut scratch: Local<gd_sim::nav::PathScratch>,
    time: Res<Time>,
    data: Res<GameData>,
    nav: Res<Nav>,
    mut set: ParamSet<(
        Query<
            (Entity, &Transform, &Combatant),
            (
                Without<gd_game_core::combat::Dead>,
                Without<HiddenFromCombat>,
                // A physics prop has a `Combatant` but is no character.
                Without<crate::physics_decoration::PhysicsDecoration>,
            ),
        >,
        Query<
            (
                Entity,
                &mut Transform,
                &mut MonsterAi,
                &mut Combatant,
                &mut Character,
                &Afflictions,
                &Attackers,
                Option<&mut CcControl>,
                Has<Rooted>,
                Option<&mut MonsterSkills>,
            ),
            (
                Without<gd_game_core::combat::Dead>,
                Without<gd_game_core::player::Player>,
                Without<gd_game_core::world::Dummy>,
                Without<gd_game_core::casting::PathCharge>,
                Without<QuestMove>,
                Without<crate::patrol::PatrolPoint>,
                Without<crate::graeae::ToggleEye>,
                Without<crate::spirit::Spirit>,
                Without<crate::spirit::Dormant>,
            ),
        >,
    )>,
    mut crowd: Query<&mut CrowdAgent>,
    mut scarers: Local<Vec<(Entity, Vec3)>>,
) {
    let dt = time.delta_secs();
    // The feared monsters' last attackers, resolved to the positions of the living characters among them.
    let mut active = false;
    scarers.clear();
    for (.., aff, attackers, ctl, _, _) in set.p1().iter() {
        let cc = aff.cc_state();
        active |= ctl.is_some() || matches!(cc, Some(T::Fear | T::Confusion));
        if matches!(cc, Some(T::Fear))
            && let Some(en) = attackers.last
        {
            scarers.push((en, Vec3::ZERO));
        }
    }
    if !active {
        return;
    }
    {
        let chars = set.p0();
        scarers.retain_mut(|s| match chars.get(s.0) {
            Ok((_, tf, _)) => {
                s.1 = tf.translation;
                true
            }
            Err(_) => false,
        });
    }
    for (e, mut tf, mut ai, mut cb, mut ch, aff, attackers, ctl, rooted, mut ms) in &mut set.p1() {
        let cc = aff.cc_state();
        if !matches!(cc, Some(T::Fear | T::Confusion)) {
            if ctl.is_some() {
                commands.entity(e).try_strip::<CcControl>();
                cb.target = None;
                ai.path.clear();
            }
            continue;
        }
        // Only while running: an unconditional write would mark `Combatant` changed every frame.
        if cb.cooldown > 0.0 {
            cb.cooldown -= dt;
        }
        if matches!(ch.state, CharState::Attack | CharState::Cast) {
            continue;
        }
        // `PathFailed` re-picks.
        let mut agent = crowd.get_mut(e).ok();
        let failed = agent.as_mut().is_some_and(|a| a.take_path_failed());
        let me = tf.translation;
        let can_move = ai.class.can_move() && !rooted;
        let mut attack = ctl
            .as_ref()
            .map_or_else(|| 1.0 + gd_game_core::rng::f32() * 2.0, |c| c.attack);
        let mut repick = ctl.as_ref().map_or(0.0, |c| c.repick);
        let mut moving = false;
        let mut swinging = false;
        let mut casting = false;
        match cc {
            Some(T::Fear) => {
                cb.target = None;
                repick -= dt;
                let enemy = attackers
                    .last
                    .and_then(|en| scarers.iter().find(|s| s.0 == en))
                    .map(|s| s.1);
                if let Some(ep) = enemy {
                    if can_move && (repick <= 0.0 || ai.path.is_empty() || failed) {
                        let to = ai.flee.scare_point(me, ep);
                        find_path(&nav, &mut scratch, me, to, &mut ai.path);
                        repick = 1.0 + gd_game_core::rng::f32();
                    }
                } else {
                    ai.path.clear();
                }
                if can_move {
                    moving = advance_steered(
                        &mut tf,
                        &mut ai.path,
                        run_speed(&ch),
                        dt,
                        &mut ch.turn,
                        agent.as_deref_mut(),
                    );
                }
            }
            Some(T::Confusion) => {
                if cb.target.is_some() {
                    cb.target = None;
                }
                attack -= dt;
                if attack <= 0.0 {
                    attack = 1.0 + gd_game_core::rng::f32() * 2.0;
                    // `ControllerMonsterStateConfused::OnUpdate` → `UseSkillOnPoint`: the best targetless skill
                    // at a point 2 r..5 m from home, used at once.
                    if let Some(point) = random_point(&nav, me, ai.home, 2.0 * cb.radius, 5.0) {
                        let pick = ms.as_deref().map_or(Pick::Plain, |m| m.choose(None));
                        let chosen = ms.as_deref().and_then(|m| skill_of(m, &pick));
                        match (chosen, ms.as_deref_mut()) {
                            (Some((skill, li, kind, _)), Some(m)) => {
                                if m.ready(skill) {
                                    if let Pick::Special(i) = pick {
                                        m.rearm_special(i);
                                    }
                                    m.used(&profiles, &data, &cb, skill, li);
                                    ai.path.clear();
                                    start(
                                        &mut commands,
                                        &data,
                                        e,
                                        &mut tf,
                                        &mut ch,
                                        skill,
                                        li,
                                        kind,
                                        point,
                                        None,
                                    );
                                    casting = true;
                                }
                            }
                            _ if !matches!(pick, Pick::Nothing) => {
                                ai.path.clear();
                                ch.begin_swing(&tf, None, point);
                                ch.state = CharState::Attack;
                                swinging = true;
                            }
                            _ => {}
                        }
                    }
                }
                // Meanwhile it wanders (`WalkRandomly`).
                if can_move && !swinging && !casting {
                    if ai.path.is_empty() || failed {
                        let home = ai.home;
                        wander_path(&nav, &mut scratch, me, home, cb.radius, &mut ai.path);
                    }
                    moving = advance_steered(
                        &mut tf,
                        &mut ai.path,
                        run_speed(&ch),
                        dt,
                        &mut ch.turn,
                        agent.as_deref_mut(),
                    );
                }
            }
            _ => {}
        }
        if let Some(g) = nav
            .0
            .ground([tf.translation.x, tf.translation.y + 0.5, tf.translation.z])
        {
            tf.translation.y = g;
        }
        let want = if swinging {
            CharState::Attack
        } else if moving {
            CharState::Run
        } else {
            CharState::Idle
        };
        if !casting && ch.state != want {
            ch.state = want;
        }
        if let Some(mut c) = ctl {
            c.attack = attack;
            c.repick = repick;
        } else {
            commands.entity(e).try_put(CcControl { attack, repick });
        }
    }
}
