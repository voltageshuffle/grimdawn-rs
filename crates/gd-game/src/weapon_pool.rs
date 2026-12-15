//! Weapon-pool attacks and skill-modifier links of the player (`gd_sim::weapon_pool`, `gd_sim::actor::SkillUse`).
//!
//! [`SkillLinks`] keeps the learned modifiers per skill (their damage adds to every hit of the skill) and the
//! usable pool skills (`Skill_WPAttack*` with a chance weight, weapon requirements met). Each weapon-pool attack
//! (the default attack or a `Skill_WeaponPool_*` cast) rolls [`gd_sim::weapon_pool::select`]; a picked pool skill
//! fires instead as a [`gd_game_core::casting::ProcCast`] with the pool attack as its parent. The roll happens as
//! the action starts (`SkillActivatedWeaponPool::StartAction` → `SkillManager::SelectWeaponPoolSkill`):
//! [`start_swing`] for a plain swing and [`pool_cast_starts`] for a pool-skill cast store it in [`PoolPick`] until
//! the action's hit uses it. The action is then the picked skill's (`SkillActivatedWeaponPool::StartAction` runs the
//! picked `Skill_WPAttack`'s `StartAction`): its `skillSpecialAnimationName` replaces the clip of the swing
//! ([`pool_swing_specials`], a plain swing) or of the cast (the cast states [`pool_cast_starts`] starts, which the
//! hot bar's default attack and Onslaught use), the hit point is that clip's `RightHandHit`, and unless the pick is
//! the default pool skill its `particleEffectName{n}` replace the parent's (`SkillActivatedWeaponPool::GetParticleEffect{n}`:
//! Onslaught's weapon trail is not drawn for a Bloodfangs swing). Shapes per class: [`pool_kind`].
//!
//! Hit effects ([`weapon_target_fx`]): each struck foe of a weapon skill gets `Skill::CreateTargetFx` (the skill's
//! `targetFxPakName`) and a picked pool skill adds its parent's (`Skill_WPAttack::CreateTargetFx`:
//! `SkillActivated::ApplyMeleeDamage` per struck foe, `ApplyRangedDamage` per projectile target). A pick's
//! `additionalProjectileFX` only rides the projectile of a ranged weapon (`SkillActivated::AddProjectileEffects`);
//! a melee swing has none. PORT: the effect is created as the hit is emitted, not after `TakeAttack` accepted it;
//! `targetFxFirstOnly` (checked only by `ApplyRangedDamage`, on an attack whose `AttackInfo` flag marks a secondary
//! hit) limits a shot's effect to its direct target, not the explosion's others. The picked skill's own
//! `PlaySkillSound{n}` forwarding is not ported (the swipe / hit sounds already follow the pick).
//!
//! Monsters run the same code: their `Skill_WPAttack*` skills form their pool and a `Skill_WeaponPool_Charged*`
//! attack keeps [`PoolCharges`]. PORT: the monsters' pool skills' weapon requirements are not checked: the engine
//! tests them at the pick only through `Skill_WPAttack::GetChanceWeight` → `Skill::IsSkillEnabled` (the
//! availability `Skill::SetAvailability` caches: `Skill::QualifyingWeapon`, `Skill::QualifyingHandState`) against the
//! weapons in the monster's own `EquipManager` (`SkillManager::CollectWeaponTypes`), which the port does not model
//! for monsters.
//!
//! Charged pool skills ([`PoolCharges`]):
//! - `Skill_WeaponPool_ChargedFinale` (Cadence): an attack with targets gains a charge (up to `skillChargeLevel`)
//!   unless locked out; the lockout is `skillChargeTime` (`…Ranged` with a ranged weapon) / attack speed, the
//!   charges expire after `skillChargeDuration`. With full charges and the lockout over the next attack is the
//!   finale, decided as it starts: the skill's own hit, no pool roll; a landed finale (or any with
//!   `spendChargesOnMiss`) clears the charges. Other attacks are plain pool attacks without the skill's damage
//!   (`Skill.isDamageParent` cleared).
//! - `Skill_WeaponPool_ChargedScaling` (Righteous Fervor): an attack with targets and the lockout over gains a
//!   charge (up to `skillChargeLevel`) before it hits; each charge lasts `skillChargeDuration`, then one is lost;
//!   the skill's own damage and weapon % scale by `skillChargeMultipliers[charges-1]` % (none without charges).
//!   Lockout = the profile's `skillChargeTime` (never the ranged one) / attack speed.
use crate::prelude::*;
use gd_formats::arz::Record;
use gd_game_core::casting::{Casting, Kind, level_f};
use gd_game_core::character::{CharState, Character};
use gd_game_core::data::GameData;
use gd_game_core::player::{Loadout, Player};
use gd_game_core::weapon_pool::{Charge, PoolCharges, SkillLinks, is_pool_parent};
use gd_rules::Rng;
use gd_sim::equip::WeaponType;

pub struct WeaponPoolPlugin;

impl Plugin for WeaponPoolPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<PoolRng>().add_systems(
            Update,
            (
                rebuild_links.run_if(resource_exists::<gd_game_core::inventory::Inventory>),
                toggles_need_weapons.after(rebuild_links),
                charge_profiles,
                pool_cast_starts
                    .after(crate::casting::CastingSet)
                    .before(gd_game_core::character::CharacterStage::Drive),
                // The swing's clip is picked before the drive plays it.
                pool_swing_specials
                    .in_set(gd_game_core::character::CharacterStage::Drive)
                    .before(crate::character::drive_characters),
            ),
        );
    }
}

/// A toggled skill, learned or from an item, switches off when the worn weapons stop suiting it
/// (`Skill_BuffSelfToggled::Update`, `Skill_BuffRadiusToggled::UpdateSkillController`; the damage auras test none,
/// [`gd_sim::skills::toggle_needs_weapons`]); the auto toggle switches it on again once they do.
fn toggles_need_weapons(
    mut commands: Commands,
    data: Res<GameData>,
    mut q: Query<(Entity, &SkillLinks, &mut Loadout), Changed<SkillLinks>>,
) {
    for (e, links, mut loadout) in &mut q {
        let off: Vec<Sym> = loadout
            .skills
            .skills
            .iter()
            .copied()
            .filter(|&(_, l)| l > 0)
            .chain(loadout.item_toggles())
            .filter(|&(s, _)| !loadout.skills.switched_off(s))
            .filter_map(|(s, _)| {
                data.db
                    .get_sym(s)
                    .filter(|r| gd_sim::skills::toggle_needs_weapons(r.class))
                    .map(|r| (s, r))
            })
            .filter(|&(s, r)| !links.weapons_allow(data.db, r, s))
            .map(|(s, _)| s)
            .collect();
        if off.is_empty() {
            continue;
        }
        for s in off {
            info!(
                "{} switched off: needs other weapons",
                s.as_str().rsplit('/').next().unwrap_or("")
            );
            loadout.skills.inactive.insert(s);
        }
        loadout.skills.touched();
        commands
            .entity(e)
            .try_put(gd_game_core::player::ProfileDirty);
    }
}

#[derive(Resource)]
pub struct PoolRng(pub Rng);

impl Default for PoolRng {
    fn default() -> Self {
        Self(Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF)))
    }
}

/// The cast replacing a weapon-pool attack with the picked pool skill
/// (`parent`: the pool skill cast, `None` for the default attack).
pub fn pick_cast(
    data: &GameData,
    (skill, level_index): (Sym, usize),
    parent: Option<(Sym, usize)>,
    point: Vec3,
    target: Option<Entity>,
    hostile: bool,
) -> Option<Casting> {
    let kind = pool_kind(data.db.get_sym(skill)?);
    debug!(
        "weapon pool: {} (parent {:?})",
        skill.as_str().rsplit('/').next().unwrap_or(""),
        parent
            .as_ref()
            .map(|p| p.0.as_str().rsplit('/').next().unwrap_or(""))
    );
    Some(Casting {
        skill,
        level_index,
        kind,
        point,
        target,
        hostile,
        parent,
    })
}

/// A weapon-pool action's outcome, decided as it starts (`SelectWeaponPoolSkill`, or Cadence's finale when charged)
/// and used by the action's hits.
#[derive(Component, Clone, Debug)]
pub struct PoolPick {
    /// The action's skill: [`gd_game_core::casting::DEFAULT_ATTACK`] for a plain
    /// swing, else the pool skill cast.
    pub skill: Sym,
    /// The pool skill picked to fire instead (record, level index).
    pub pick: Option<(Sym, usize)>,
    /// Cadence's finale (no roll).
    pub finale: bool,
}

impl PoolPick {
    pub fn is_for(&self, skill: Sym) -> bool {
        self.skill == skill
    }
}

/// A plain weapon swing (or shot) starts: roll the pool for it.
pub fn start_swing(
    commands: &mut Commands,
    entity: Entity,
    links: Option<&SkillLinks>,
    rng: &mut Rng,
) {
    let pick = links.and_then(|l| l.roll(rng));
    commands.entity(entity).try_put(PoolPick {
        skill: gd_game_core::casting::default_attack(),
        pick,
        finale: false,
    });
}

/// The special animation a picked skill's action plays (`SkillActivatedWeapon::StartAction` →
/// `Skill::StartSpecialAnimation` of the picked `Skill_WPAttack`): its `skillSpecialAnimationName`, or the first
/// learned modifier's that names one (a character without a skill book: the record's).
fn pick_special(data: &GameData, loadout: Option<&Loadout>, skill: Sym) -> Option<&'static str> {
    match loadout {
        Some(l) => l
            .skills
            .special_animation(data.db, data.skill_trees(), skill),
        None => data
            .db
            .get_sym(skill)
            .and_then(|r| r.str("skillSpecialAnimationName")),
    }
}

/// A weapon-pool proc's swing plays the picked skill's special animation ([`Character::swing_special`]); the hit
/// point is that clip's `RightHandHit`. Runs as the swing starts, after [`PoolPick`] is inserted and before the
/// drive plays its clip; a pick without a special name keeps the plain clip. Pool-skill casts (the default attack
/// of the hot bar, Onslaught…) animate through their Cast state ([`pool_cast_starts`]).
fn pool_swing_specials(
    data: Res<GameData>,
    mut q: Query<(&PoolPick, &mut Character, Option<&Loadout>), Changed<PoolPick>>,
) {
    for (p, mut ch, loadout) in &mut q {
        if ch.state != CharState::Attack {
            continue;
        }
        ch.swing_special = p
            .pick
            .as_ref()
            .and_then(|(skill, _)| pick_special(&data, loadout, *skill));
    }
}

/// A pool skill's action starts: the finale when Cadence is charged, else
/// a roll.
pub fn start_pool_action(
    links: &SkillLinks,
    charges: &PoolCharges,
    rec: &Record,
    skill: Sym,
    level_index: usize,
    rng: &mut Rng,
) -> PoolPick {
    let finale = charges.finale_ready(rec, skill, level_index);
    PoolPick {
        skill,
        pick: if finale { None } else { links.roll(rng) },
        finale,
    }
}

/// The pool skill every roll falls back to (`SkillManager::GetDefaultSkillId(1)`, loaded by `LoadDefaultSkills`):
/// the plain weapon attack, so a pick of it changes nothing.
const DEFAULT_POOL_SKILL: &str = "records/skills/default/defaultwpbasicattack.dbr";

/// Pool-skill casts (the default attack, Fire Strike, Onslaught, Cadence, Righteous Fervor) starting their
/// animation decide their pool outcome now ([`start_pool_action`]), before the drive plays the cast's clip. The
/// action then is the picked skill's: its `skillSpecialAnimationName` replaces the cast's clip
/// (`SkillActivatedWeaponPool::StartAction` runs the picked skill's `StartAction`) and, unless it is the default
/// pool skill, its animation-driven effects replace the parent's (`SkillActivatedWeaponPool::GetParticleEffect{n}`
/// ask the picked `Skill_WPAttack`; [`crate::casting::begin_pfx`]).
fn pool_cast_starts(
    mut commands: Commands,
    data: Res<GameData>,
    mut rng: ResMut<PoolRng>,
    mut q: Query<
        (
            Entity,
            &Casting,
            &SkillLinks,
            &PoolCharges,
            Option<&mut Character>,
            Option<&Loadout>,
        ),
        Added<Casting>,
    >,
) {
    for (e, cast, links, charges, ch, loadout) in &mut q {
        if cast.kind != Kind::Weapon || cast.parent.is_some() {
            continue;
        }
        let Some(rec) = data.db.get_sym(cast.skill).filter(|r| is_pool_parent(r)) else {
            continue;
        };
        let started = start_pool_action(
            links,
            charges,
            rec,
            cast.skill,
            cast.level_index,
            &mut rng.0,
        );
        if let Some((pick, _)) = started.pick {
            if let Some(mut ch) = ch
                && ch.state == CharState::Cast
                && let Some(special) = pick_special(&data, loadout, pick)
                && ch.cast_anim != Some(special)
            {
                ch.cast_anim = Some(special);
                // Restart even when the cast's own clip already plays.
                ch.playing = gd_sim::anim::AnimType::None;
            }
            if pick != gd_game_core::fixed_sym!(DEFAULT_POOL_SKILL)
                && let Some(prec) = data.db.get_sym(pick)
            {
                let mods = gd_game_core::skill_fx::override_mods(
                    data.db,
                    Some(links),
                    loadout.map(|l| &l.skills),
                    pick,
                );
                crate::casting::begin_pfx(&mut commands, e, pick, prec, &mods);
            }
        }
        commands.entity(e).try_put(started);
    }
}

/// `Skill::CreateTargetFx` of a weapon hit landing at `at` (`SkillActivated::ApplyMeleeDamage` per struck foe,
/// `ApplyRangedDamage` per projectile target): the skill's `targetFxPakName` ([`gd_game_core::skill_fx::target_fx`])
/// and, for a picked pool skill, its `parent`'s too (`Skill_WPAttack::CreateTargetFx`). A skill without one and
/// without learned modifiers (which may override it) costs one lookup.
pub fn weapon_target_fx(
    commands: &mut Commands,
    data: &GameData,
    links: Option<&SkillLinks>,
    book: Option<&gd_sim::skills::SkillBook>,
    (skill, level_index): (Sym, usize),
    parent: Option<(Sym, usize)>,
    at: Vec3,
) {
    let mut create = |s: Sym, li: usize| {
        let Some(rec) = data.db.get_sym(s) else {
            return;
        };
        if rec.get("targetFxPakName").is_none() && links.is_none_or(|l| l.mods_of(s).is_empty()) {
            return;
        }
        let mods = gd_game_core::skill_fx::override_mods(data.db, links, book, s);
        if let Some(fx) = gd_game_core::skill_fx::target_fx(rec, li, &mods) {
            gd_game_core::visuals::spawn_fx(commands, data, fx, Transform::from_translation(at));
        }
    };
    create(skill, level_index);
    if let Some((p, pl)) = parent {
        create(p, pl);
    }
}

/// How a pool skill hits, by class: `…_Radius` hits the foes around the target (`skillTargetRadius`),
/// `…_AttackWave` sends a wave (`waveDistance`), `…_ProjectileBurst` fires `projectileLaunchNumber` projectiles;
/// `…_BasicAttack` and `…_RadialCrit` keep the weapon hit's targeting (the target plus `skillTargetNumber` foes in
/// `skillTargetAngle`).
pub fn pool_kind(rec: &Record) -> Kind {
    match rec.class {
        "Skill_WPAttack_Radius" => Kind::TargetRadius,
        "Skill_WPAttack_AttackWave" => Kind::Wave,
        "Skill_WPAttack_ProjectileBurst" => Kind::Projectile,
        _ => Kind::Weapon,
    }
}

/// A charged `Skill_WeaponPool_ChargedScaling` adds its passive part to the player
/// (`gd_sim::skills::charged_scaling_passive`): the profile is rebuilt when the set of charged ones changes.
fn charged_profiles(
    profiles: Res<Profiles>,
    mut commands: Commands,
    data: Res<GameData>,
    q: Query<(Entity, &PoolCharges, &gd_game_core::combat::Combatant), With<Player>>,
    (now, built): &mut (Vec<Sym>, Vec<Sym>),
) {
    for (e, charges, cb) in &q {
        now.clear();
        now.extend(
            charges
                .0
                .iter()
                .filter(|(s, c)| {
                    c.count > 0
                        && data
                            .db
                            .get_sym(**s)
                            .is_some_and(|r| r.class == "Skill_WeaponPool_ChargedScaling")
                })
                .map(|(&s, _)| s),
        );
        now.sort_unstable();
        built.clear();
        built.extend(profiles[cb.profile].charged.iter().map(|c| c.0));
        built.sort_unstable();
        if now != built {
            commands
                .entity(e)
                .try_put(gd_game_core::player::ProfileDirty);
        }
    }
}

/// The charges' ticks, then the charged profiles.
fn charge_profiles(
    mut s: ParamSet<(
        (
            Res<Time>,
            Res<GameData>,
            Query<&mut PoolCharges>,
            MessageReader<crate::combat::HitLanded>,
        ),
        (
            Res<Profiles>,
            Commands,
            Res<GameData>,
            Query<(Entity, &PoolCharges, &gd_game_core::combat::Combatant), With<Player>>,
        ),
    )>,
    mut bufs: Local<(Vec<Sym>, Vec<Sym>)>,
) {
    let (a0, a1, a2, a3) = s.p0();
    tick_charges(a0, a1, a2, a3);
    let (p, a0, a1, a2) = s.p1();
    charged_profiles(p, a0, a1, a2, &mut bufs);
}

fn tick_charges(
    time: Res<Time>,
    data: Res<GameData>,
    mut q: Query<&mut PoolCharges>,
    mut landed: MessageReader<crate::combat::HitLanded>,
) {
    let dt = time.delta_secs();
    for h in landed.read() {
        if let (Ok(mut pc), Some(s)) = (q.get_mut(h.attacker), &h.skill)
            && data
                .db
                .get_sym(*s)
                .is_some_and(|r| r.class == "Skill_WeaponPool_ChargedFinale")
            && let Some(c) = pc.0.get_mut(s)
        {
            *c = Charge::default();
        }
    }
    for mut pc in &mut q {
        for (skill, c) in pc.0.iter_mut() {
            c.lockout -= dt;
            if c.count == 0 {
                continue;
            }
            c.decay -= dt;
            if c.decay > 0.0 {
                continue;
            }
            let Some(rec) = data.db.get_sym(*skill) else {
                continue;
            };
            if rec.class == "Skill_WeaponPool_ChargedScaling" {
                c.count -= 1;
                c.decay = if c.count > 0 {
                    level_f(rec, "skillChargeDuration", c.count as usize - 1)
                } else {
                    0.0
                };
            } else {
                c.count = 0;
            }
        }
    }
}

/// An item's `modifiedSkillName{n}` / `modifierSkillName{n}` pairs, n = 1..=8.
const MODIFIED_SKILL_KEYS: [(&str, &str); 8] = [
    ("modifiedSkillName1", "modifierSkillName1"),
    ("modifiedSkillName2", "modifierSkillName2"),
    ("modifiedSkillName3", "modifierSkillName3"),
    ("modifiedSkillName4", "modifierSkillName4"),
    ("modifiedSkillName5", "modifierSkillName5"),
    ("modifiedSkillName6", "modifierSkillName6"),
    ("modifiedSkillName7", "modifierSkillName7"),
    ("modifiedSkillName8", "modifierSkillName8"),
];

/// The [`SkillLinks`] of a loadout with the skill modifiers of the worn items `gear` and the weapon types `hands`
/// (right, left); also built for the tooltip's DPS compare (`Player::CompareItems` equips the candidate, so its
/// modifiers count and the replaced item's do not).
pub fn build_links(
    data: &GameData,
    trees: &gd_sim::skills::SkillTrees,
    loadout: &Loadout,
    gear: &[gd_formats::save::item::Item],
    hands: (Option<WeaponType>, Option<WeaponType>),
) -> SkillLinks {
    let book = loadout.effective_skills(data.db, trees);
    let (right, left) = hands;
    let mut links = SkillLinks::default();
    // Skill → its learned and gear modifiers / its gear modifiers that are off, interned into `links` once collected.
    let mut mods_of: SymMap<Vec<(Sym, usize)>> = SymMap::default();
    let mut off_mods_of: SymMap<Vec<(Sym, usize)>> = SymMap::default();
    // Pool skills: (record, level index, learned modifiers), qualified once
    // the gear modifiers are known.
    let mut pool_candidates: Vec<(Sym, usize, Vec<(Sym, usize)>)> = Vec::new();
    links.hands = (right, left);
    links.proj = gd_game_core::casting::ProjMods::learned(data.db, &trees.parents, &loadout.skills);
    // Skill → its learned modifiers (to tell them from gear ones).
    let mut learned_of: SymMap<Vec<Sym>> = SymMap::default();
    for (s, l) in &book.skills {
        if *l == 0 || gd_sim::skills::is_modifier_class(data.db.get_sym(*s).map_or("", |r| r.class))
        {
            continue;
        }
        let mods = book.modifiers_of(data.db, trees, *s);
        let Some(rec) = data.db.get_sym(*s) else {
            continue;
        };
        let li = book.effective_level(data.db, *s).max(1) as usize - 1;
        if rec.class.starts_with("Skill_WPAttack") {
            pool_candidates.push((*s, li, mods.clone()));
        }
        learned_of.insert(*s, mods.iter().map(|(m, _)| *m).collect());
        let (sec, mods): (Vec<_>, Vec<_>) = mods.into_iter().partition(|(m, _)| {
            data.db
                .get_sym(*m)
                .is_some_and(|r| gd_sim::skills::is_secondary_class(r.class))
        });
        // Wrapper skills cast (and hit) as their `buffSkillName` record:
        // key the links under both names.
        let mut keys = vec![*s];
        if let Some(b) = gd_sim::skills::profile_name(rec) {
            keys.push(Sym::new(b));
        }
        for k in keys {
            if !mods.is_empty() {
                mods_of.insert(k, mods.clone());
            }
            if !sec.is_empty() {
                links.secondaries.insert(k, sec.clone());
            }
        }
    }
    // Gear skill modifiers (`modifiedSkillName{n}` → `modifierSkillName{n}`) join the learned ones at level index 0
    // (`SkillManager::AddItemSkillModifiers`, once each for the item, its component and its augment). A modifier of
    // skill S whose call also modifies a `Skill_Transmuter` of S held by S's learned modifiers is exclusive to it
    // and off while that transmuter is enabled (`SetExclusiveItemSkillModifier` / `IsSkillEnabled`). An off
    // modifier adds nothing and has no target effect, so it is kept apart ([`SkillLinks::off_mods`]): only
    // `Skill::CreateWarmUpFx` runs it.
    for it in gear {
        for names in [
            &[
                &it.base_name,
                &it.prefix_name,
                &it.suffix_name,
                &it.modifier_name,
                &it.ascendant_name,
            ][..],
            &[&it.relic_name, &it.relic_bonus][..],
            &[&it.augment_name][..],
        ] {
            let pairs: Vec<(Sym, Sym)> = names
                .iter()
                .filter(|n| !n.is_empty())
                .filter_map(|n| data.db.get(n.as_str()))
                .flat_map(|r| {
                    MODIFIED_SKILL_KEYS.iter().filter_map(move |&(target, m)| {
                        let target = r.str(target)?;
                        let m = r.str(m)?;
                        (!target.is_empty() && !m.is_empty())
                            .then(|| (Sym::new(target), Sym::new(m)))
                    })
                })
                .collect();
            for &(target, m) in &pairs {
                let secondary = data
                    .db
                    .get_sym(m)
                    .is_some_and(|mr| gd_sim::skills::is_secondary_class(mr.class));
                let learned = learned_of.get(&target);
                let off = !secondary
                    && pairs.iter().any(|&(t, _)| {
                        t != target
                            && learned.is_some_and(|l| l.contains(&t))
                            && data
                                .db
                                .get_sym(t)
                                .is_some_and(|tr| tr.class == "Skill_Transmuter")
                    });
                let mut keys = vec![target];
                if let Some(b) = data
                    .db
                    .get_sym(target)
                    .and_then(gd_game_core::casting::profile_sym)
                {
                    keys.push(b);
                }
                for k in keys {
                    let map = if secondary {
                        &mut links.item_secondaries
                    } else if off {
                        &mut off_mods_of
                    } else {
                        &mut mods_of
                    };
                    map.entry(k).or_default().push((m, 0));
                }
            }
        }
    }
    links.set_mods(mods_of, off_mods_of);
    // Weapon requirement overrides (`overwriteBaseSkill`): first learned
    // modifier, else the last gear one.
    for (k, list) in &links.mods {
        let learned = learned_of.get(k).cloned().unwrap_or_default();
        let recs: Vec<(&Record, bool)> = list
            .iter()
            .filter_map(|(m, _)| data.db.get_sym(*m).map(|r| (r, learned.contains(m))))
            .collect();
        let l: Vec<&Record> = recs.iter().filter(|(_, x)| *x).map(|(r, _)| *r).collect();
        let g: Vec<&Record> = recs.iter().filter(|(_, x)| !*x).map(|(r, _)| *r).collect();
        if let Some(o) = gd_sim::weapon_pool::weapon_list_override(&l, &g) {
            links.weapon_override.insert(*k, Sym::new(o.name));
        }
    }
    for (s, li, mods) in pool_candidates {
        let Some(rec) = data.db.get_sym(s) else {
            continue;
        };
        let mrefs: Vec<(&Record, usize)> = mods
            .iter()
            .filter_map(|(m, ml)| data.db.get_sym(*m).map(|r| (r, *ml)))
            .collect();
        let gear: Vec<&Record> = links
            .mods_of(s)
            .iter()
            .filter(|(m, _)| !mods.iter().any(|(l, _)| l == m))
            .filter_map(|(m, _)| data.db.get_sym(*m))
            .collect();
        let learned: Vec<&Record> = mrefs.iter().map(|(r, _)| *r).collect();
        let over = gd_sim::weapon_pool::weapon_list_override(&learned, &gear);
        if !gd_sim::weapon_pool::qualifies(rec, over, right, left) {
            continue;
        }
        let w = gd_sim::weapon_pool::chance_weight(rec, li, &mrefs);
        if w > 0 {
            links.pool.push((s, li, w));
        }
    }
    // `Skill::GetPotionScale` of each secondary (resolved here, once per loadout change, not per hit).
    let secondaries: Vec<Sym> = links
        .secondaries
        .values()
        .flatten()
        .map(|(s, _)| *s)
        .collect();
    for s in secondaries {
        let scale = gd_sim::skills::potion_scale(data.db, trees, &book, s);
        if scale != 1.0 {
            links.potion_scale.insert(s, scale);
        }
    }
    links
}

fn rebuild_links(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    data: Res<GameData>,
    inv: Res<gd_game_core::inventory::Inventory>,
    players: Query<(Entity, Ref<Loadout>), With<Player>>,
    mut sig: Local<u64>,
) {
    if fresh.begun() {
        *sig = Default::default();
    }
    use core::hash::{Hash, Hasher};
    let Some((e, loadout)) = players.single() else {
        return;
    };
    // Only actual mutations wake this (UI reads don't tick the resource); the signature hash below dedups.
    if !loadout.is_changed() && !inv.is_changed() {
        return;
    }
    // Only skills and gear matter (the loadout also changes with buffs).
    let mut h = anvil_platform::collections::hasher();
    (e, &loadout.skills.skills).hash(&mut h);
    for i in &loadout.items {
        (
            &i.base_name,
            &i.prefix_name,
            &i.suffix_name,
            &i.relic_name,
            &i.augment_name,
        )
            .hash(&mut h);
    }
    // Detached (requirement-failing) gear grants nothing: hash, gear and
    // weapon types all come from attached slots only.
    let attached = |i: usize| {
        inv.is_attached(i)
            .then(|| inv.equipped[i].as_ref())
            .flatten()
    };
    for i in 0..inv.equipped.len() {
        attached(i)
            .map(|i| {
                (
                    &i.base_name,
                    &i.prefix_name,
                    &i.suffix_name,
                    &i.modifier_name,
                    &i.relic_name,
                    &i.augment_name,
                )
            })
            .hash(&mut h);
    }
    if core::mem::replace(&mut *sig, h.finish()) == *sig {
        return;
    }
    let trees = data.skill_trees();
    let wtype = |i: usize| {
        attached(i)
            .and_then(|it| data.db.get(&it.base_name))
            .and_then(|r| WeaponType::from_class(r.class))
    };
    let gear = inv.worn();
    let links = build_links(&data, trees, &loadout, &gear, (wtype(12), wtype(13)));
    debug!(
        "skill links: pool {:?}, {} modified skills",
        links
            .pool
            .iter()
            .map(|p| (p.0.as_str().rsplit('/').next().unwrap_or(""), p.2))
            .collect::<Vec<_>>(),
        links.mods.len()
    );
    commands.entity(e).try_put(links);
    commands.entity(e).try_insert_if_new(PoolCharges::default());
}
