//! Autocast skills ("procs"): item skills with an `itemSkillAutoController` (base item,
//! affixes, components and their bonus, augments) and devotion celestial powers bound to a
//! skill (save: the bound skill's `autocast_skill` / `autocast_controller`).
//!
//! A controller (`skillautocastcontroller.tpl`) has `triggerType`, `chanceToRun` %,
//! `triggerParam`, `targetType` (Self / Enemy / EnemyLocation / Ally) and `autoTargetRadius`.
//! When it triggers and the skill is off cooldown (`skillCooldownTime`, with its charges), the
//! skill fires the same frame (`casting::ProcCast`: no animation, no energy).
//!
//! Triggers (`SkillAutoCastController`'s trigger objects):
//! `HitByEnemy` any hit taken (combat styles 3 / 6 excluded), `HitByMelee` style 1,
//! `HitByProjectile` style 2, `HitByCrit` a critical hit taken, `Block` a hit the shield
//! blocked; `OnKill` (`EnemyDeath`, only on the killer) a dead enemy — for a celestial power
//! only when the killing skill is its bound skill; `LowHealth` / `LowMana` fire on dropping
//! below `triggerParam` % and re-arm once back above it; `CastBuff` / `CastDebuf` once per character
//! buffed / debuffed ([`BuffApplied`]: `SkillActivated::ApplyBuffOnTarget` → `CastingBuff` / `CastingDebuf`).
//!
//! `SkillServices_Character::AttackingEnemy` / `EnemyDeath` skip a controller whose own skill made the attack, so
//! a proc's hits never trigger itself; every controller fires at most once per update (`IsReady` is false after it
//! ran, `SkillServices_Character::Update` re-arms it).
//!
//! `AttackEnemy(Crit)`: `Character::AttackTarget` calls `AttackingEnemy` for every attack on a
//! target, hit or miss; crit needs a crit multiplier > 1 (`SkillAutoCastController::IsCritical`).
//! A proc granted by a `Weapon*` item (shields and off-hands included) only fires when the
//! attack carries that item among its weapon ids (`SkillAutoCastController::AttackUsesItem`).
//! A celestial power needs its bound skill (a plain swing is the default attack skill); a trigger that names no
//! attack (`LowHealth`, `LowMana`, `CastBuff`, `CastDebuf`) runs for a bound power whatever the skill.
//! `Ally` targets the character the trigger names (the buffed one for `CastBuff`), else the
//! first friendly within `autoTargetRadius` (`SkillAutoCastController::FindAllyTarget`); with
//! no radius, nothing.
//!
//! Celestial powers' chance (`SkillAutoCastController::ModifyChanceToRun`, run by `Character::AttackTarget` before
//! `AttackingEnemy` for a controller the attack counts for): `GameEngine::CalculateNewChanceToRun` evaluates the
//! engine's `autoCastEquation` (`procRate`, `cooldown`, `attackDuration`, each an integer: the controller's
//! `chanceToRun`, the attacking skill's `skillCooldownTime` and `skillActiveDuration` with its modifiers') and the
//! chance becomes the larger of it and `chanceToRun`, at most 100; no change for a `chanceToRun` of 0 or a skill
//! without cooldown, and none for the classes `Skill::CanModifyChanceToRun` refuses ([`can_modify_chance`]). The
//! cooldown reduction only matters when negative (`max(reduced, plain)`).
//!
//! On-hit passives: `Skill_PassiveOnHitBuffSelf::OnHitActivation` skips while its granted buff
//! runs; `Skill_PassiveOnHitBuffShield::OnHitActivation` also skips while its absorb pool has
//! anything left, and counts only a hit carrying one of its `…DamageQualifier` types
//! (`CombatAttributeAccumulator::GetDamageTypes` of the attack → `SkillProfile::IsQualifyingDamage`;
//! no qualifiers: any hit with damage). Both roll integer 0..=100 ≤ `onHitActivationChance`.
//!
//! Skill-level autocasts ([`SkillAutocasts`], monsters and pets): `Skill::LoadResources` creates
//! a child skill from `autoCastSkill` when `autoCastController` is set too; `Skill::Install`
//! sets it to the parent's level and registers a `SkillAutoCastController` with the parent's
//! id. `AttackingEnemy` / `EnemyDeath` then fire only for an attack made with the parent skill, one it grants
//! ([`attack_counts`]: `SkillAutoCastController::IsGrantingSkill`) and never on a `Destructible`; `HitByEnemy` only
//! while the parent is active (`Skill.active`). `AppraiseAndExecute` rolls integer 0..=100 ≤
//! `chanceToRun` (no roll at 0); cooldown reduction applies (not an item skill).
//! `IsGrantingSkill`: the attacking skill's parent is in the controller's list (a `SkillBuff`'s applying skill, a
//! `Skill_WPAttack`'s pool skill: `AttackMade::parent`), a `SkillSecondary` of a listed skill, a sub skill a listed
//! skill grants (`grantedSkills`), or a listed skill is active and not a `Skill_BuffAttackRadiusDrop` (an aura's
//! modifier fires on any attack while the aura runs).
//! PORT: the sub-skill and secondary parents are the player's links and the records' `grantedSkills`; a kill's
//! skill has no parent (`MonsterKilled` carries only the skill); triggers other than AttackEnemy / HitBy* are
//! not run for non-players.
use crate::combat::character;
use crate::combat::{AttackMade, HitLanded, MonsterKilled};
use crate::prelude::*;
use gd_formats::vfs::Database;
use gd_game_core::casting::{Casting, ProcCast, level_f};
use gd_game_core::combat::Combatant;
use gd_game_core::inventory::Inventory;
use gd_game_core::player::{EffectiveSkills, Loadout, Player};
use gd_game_core::weapon_pool::SkillLinks;
use gd_rules::expr::Expr;

pub struct AutocastPlugin;

impl Plugin for AutocastPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Triggered>()
            .add_message::<BuffApplied>()
            .add_systems(
                Update,
                (
                    collect_autocasts.run_if(resource_exists::<Inventory>),
                    run_autocasts.in_set(AutocastStage::Trigger),
                )
                    .chain()
                    .after(gd_game_core::combat::CombatSet),
            );
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Trigger {
    /// `Skill_PassiveOnLifeBuffSelf`: life at or below its threshold.
    LifeMonitor,
    AttackEnemy,
    AttackEnemyCrit,
    HitByEnemy,
    HitByMelee,
    HitByProjectile,
    HitByCrit,
    OnKill,
    Block,
    CastBuff,
    CastDebuf,
    LowHealth,
    LowMana,
    Other,
}

impl Trigger {
    /// A controller's trigger name (`triggerType`, `refreshCooldownTrigger`,
    /// `refreshDurationTrigger`).
    pub(crate) fn parse(name: &str) -> Trigger {
        match name {
            "AttackEnemy" => Trigger::AttackEnemy,
            "AttackEnemyCrit" => Trigger::AttackEnemyCrit,
            "HitByEnemy" => Trigger::HitByEnemy,
            "HitByMelee" => Trigger::HitByMelee,
            "HitByProjectile" => Trigger::HitByProjectile,
            "HitByCrit" => Trigger::HitByCrit,
            "OnKill" => Trigger::OnKill,
            "Block" => Trigger::Block,
            "CastBuff" => Trigger::CastBuff,
            "CastDebuf" => Trigger::CastDebuf,
            "LowHealth" => Trigger::LowHealth,
            "LowMana" => Trigger::LowMana,
            _ => Trigger::Other,
        }
    }

    /// A hit taken (`SkillAutoCastController::HitByEnemy`).
    pub(crate) fn taken(self) -> bool {
        matches!(
            self,
            Trigger::HitByEnemy
                | Trigger::HitByMelee
                | Trigger::HitByProjectile
                | Trigger::HitByCrit
                | Trigger::Block
        )
    }
}

/// One trigger event of the player this frame; the refresh controllers react to it as well.
#[derive(Message, Clone, Debug)]
pub(crate) struct Triggered {
    pub(crate) trigger: Trigger,
    /// The skill that attacked / killed (the default attack for a plain
    /// swing); None for hits taken.
    pub(crate) used: Option<Sym>,
    /// The skill `used` belongs to ([`attack_counts`]).
    pub(crate) parent: Option<Sym>,
}

/// `SkillActivated::ApplyBuffOnTarget` put a buff on `target` (`debuf`: a debuff, which
/// `Character::DebufTarget` only lets land on a live target other than the caster): the caster's `CastBuff` /
/// `CastDebuf` triggers fire, once per target. Written by the callers: `Skill_BuffRadius(Toggled)`'s passes
/// ([`crate::auras`]), the curses and projectile debuffs ([`crate::skill_buffs::DebufTarget::cast`]).
/// PORT: only the player's controllers run them; `Skill_BuffOther` / `Skill_ChargedBuffOther` (the third caller
/// of `ApplyBuffOnTarget`) are cast by monsters and pets only.
#[derive(Message, Clone, Copy, Debug)]
pub(crate) struct BuffApplied {
    pub(crate) caster: Entity,
    pub(crate) target: Entity,
    pub(crate) debuf: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Caster,
    Enemy,
    EnemyLocation,
    Ally,
}

#[derive(Clone, Debug)]
struct Auto {
    skill: Sym,
    /// The proc's profile record, resolved once when collecting controllers.
    profile: Sym,
    level: u32,
    trigger: Trigger,
    chance: f32,
    param: f32,
    target: Target,
    radius: f32,
    /// Celestial power: only the bound skill triggers it.
    bound: Option<Sym>,
    /// Granted by a worn weapon (shields and off-hands included).
    weapon: bool,
    /// An item's skill (`Skill.isItemSkill`): its cooldown takes no cooldown reduction.
    item: bool,
    /// How `chance` is rolled: 0 controller `chanceToRun` ([`controller_roll`]), 1 integer 0..=100
    /// ≤ chance (`Skill_PassiveOnHitBuffSelf`), 2 uniform 0.1..100 ≤ chance
    /// (`Skill_OnHitAttackRadius`).
    roll: u8,
    /// A passive proc stays blocked while its buff runs (seconds).
    block: f32,
    /// `thresholdDuration` (life monitor): the buff's time only runs once
    /// life is back above the threshold.
    threshold: bool,
    /// `Skill_PassiveOnHitBuffShield`: the hit must carry a qualifying damage type
    /// (`SkillProfile::IsQualifyingDamage`); empty: any hit with damage.
    qualifiers: u64,
    /// `Skill_PassiveOnHitBuffShield`: stays blocked while its absorb pool has anything left.
    shield: bool,
    /// Held by a running received buff (`buff_autocasts`), not by an item or skill.
    from_buff: bool,
}

#[derive(Component, Default)]
pub struct Autocasts {
    list: Vec<Auto>,
    inv_version: u64,
    dev_version: u64,
    skills_seen: usize,
    cooldowns: gd_game_core::casting::Cooldowns,
    /// LowHealth / LowMana: was below last frame (fires on crossing).
    low: [bool; 2],
    /// Passive procs whose buff is running: (skill, seconds left).
    active: Vec<(Sym, f32)>,
    /// The engine's `autoCastEquation` (`procRate`, `cooldown`, `attackDuration`).
    chance_eq: Option<Expr>,
}

impl Autocasts {
    pub fn has(&self, skill: Sym) -> bool {
        self.list.iter().any(|a| a.skill == skill)
    }

    pub fn cooldown(&self, skill: Sym) -> Option<f32> {
        self.cooldowns.left_of(skill)
    }

    /// A passive proc's running buff got `secs` longer: it stays blocked as long.
    pub(crate) fn extend_block(&mut self, skill: Sym, secs: f32) {
        self.active
            .iter_mut()
            .filter(|a| a.0 == skill)
            .for_each(|a| a.1 += secs);
    }

    /// A life monitor with `thresholdDuration` holds `skill`'s buff time while life
    /// (`life_pct` %) stays at or below its threshold.
    pub(crate) fn holds(&self, skill: Sym, life_pct: f32) -> bool {
        self.list
            .iter()
            .any(|a| a.threshold && life_pct <= a.param && a.skill == skill)
    }

    /// Disruption (`SkillManager::ApplyCooldownDamage`): disruptable procs cool down for
    /// `secs` unless they already do for longer.
    pub(crate) fn disrupt(&mut self, db: &gd_formats::vfs::Database, secs: f32) {
        let mut names: Vec<Sym> = self.list.iter().map(|a| a.skill).collect();
        names.sort();
        names.dedup();
        for n in names {
            if db.get_sym(n).is_some_and(gd_sim::skills::disruptable) {
                self.cooldowns.replace(n, secs);
            }
        }
    }

    /// `SkillManager::RefreshCooldown`'s item-list walk.
    pub(crate) fn refresh_cooldowns(&mut self, secs: f32, except: &[Sym]) {
        self.cooldowns.refresh_all(secs, except);
    }
}

fn parse(
    db: &gd_formats::vfs::Database,
    skill: Sym,
    controller: &str,
    level: u32,
    bound: Option<Sym>,
) -> Option<Auto> {
    let c = db.get(controller)?;
    let trigger = Trigger::parse(c.str("triggerType").unwrap_or(""));
    let target = match c.str("targetType").unwrap_or("Self") {
        "Enemy" => Target::Enemy,
        "EnemyLocation" => Target::EnemyLocation,
        "Ally" => Target::Ally,
        _ => Target::Caster,
    };
    Some(Auto {
        skill,
        profile: db
            .get_sym(skill)
            .and_then(gd_sim::skills::profile_name)
            .map_or(skill, Sym::new),
        level: level.max(1),
        trigger,
        chance: c.f32("chanceToRun").unwrap_or(100.0),
        param: c.f32("triggerParam").unwrap_or(0.0),
        target,
        // Loaded without a default (`SkillAutoCastController` ctor): 0.
        radius: c.f32("autoTargetRadius").unwrap_or(0.0),
        bound,
        weapon: false,
        item: false,
        roll: 0,
        block: 0.0,
        threshold: false,
        from_buff: false,
        qualifiers: 0,
        shield: false,
    })
}

fn collect_autocasts(
    mut commands: Commands,
    inv: Res<Inventory>,
    devotion: Option<Res<crate::devotion::DevotionState>>,
    data: Res<gd_game_core::data::GameData>,
    mut players: Query<
        (
            Entity,
            Option<&mut Autocasts>,
            &gd_game_core::player::Loadout,
        ),
        With<Player>,
    >,
) {
    let Some((e, auto, loadout)) = players.single_mut() else {
        return;
    };
    let skills_seen = loadout
        .skills
        .skills
        .iter()
        .map(|s| s.1 as usize)
        .sum::<usize>()
        * 1000
        + loadout.skills.inactive.len()
        + loadout.skills.dispelled.len() * 100_000;
    let dev_version = devotion.as_ref().map_or(0, |d| d.version);
    if auto.as_ref().is_some_and(|a| {
        a.inv_version == inv.version && a.dev_version == dev_version && a.skills_seen == skills_seen
    }) {
        return;
    }
    let db = &data.db;
    let worn = inv.worn();
    let mut list = Vec::new();
    // Worn items' and sets' skills with a controller.
    let grants = gd_sim::skills::item_skill_grants(db, &worn);
    for g in &grants {
        let Some(ctl) = &g.controller else { continue };
        let level = gd_sim::skills::granted_level(&grants, g.skill);
        // A `Weapon` item binds `AttackEnemy(Crit)` to attacks made with it.
        let weapon = g.item.is_some_and(|i| {
            db.get(&worn[i].base_name)
                .is_some_and(|b| b.class.starts_with("Weapon"))
        });
        list.extend(parse(db, g.skill, ctl, level, None).map(|a| Auto {
            weapon,
            item: true,
            ..a
        }));
    }
    if let Some(d) = &devotion {
        for b in &d.bindings {
            list.extend(parse(
                db,
                b.power,
                &b.controller,
                d.power_level(b.power),
                Some(b.skill),
            ));
        }
    }
    // Passive procs of learned and item-granted skills (no controller).
    // `Skill_PassiveOnLifeBuffSelf::Update`: life at or below `lifeMonitorPercent` %, not
    // active; its buff time runs at once, or with `thresholdDuration` (default 1) only once
    // life is back above. `Skill_PassiveOnCritBuffSelf`: `SkillManager::OnCriticalAttack`,
    // integer 0..100 ≤ `onHitActivationChance`. Both buff for `skillActiveDuration`.
    let granted: Vec<Sym> = grants
        .iter()
        .filter(|g| g.controller.is_none())
        .map(|g| g.skill)
        .collect();
    let names: Vec<(Sym, u32)> = loadout
        .skills
        .skills
        .iter()
        .map(|&(n, _)| (n, loadout.skills.level(n)))
        .chain(
            granted
                .iter()
                .map(|&n| (n, gd_sim::skills::granted_level(&grants, n))),
        )
        .collect();
    for &(name, level) in &names {
        if level == 0 {
            continue;
        }
        let Some(r) = db.get_sym(name) else {
            continue;
        };
        let trigger = match r.class {
            "Skill_PassiveOnLifeBuffSelf" => Trigger::LifeMonitor,
            "Skill_PassiveOnCritBuffSelf" => Trigger::AttackEnemyCrit,
            // `Skill_PassiveOnHitBuffSelf::OnHitActivation` / `Skill_PassiveOnHitBuffShield::OnHitActivation`.
            "Skill_PassiveOnHitBuffSelf" | "Skill_PassiveOnHitBuffShield" => Trigger::HitByEnemy,
            // Switched on: `Skill_OnHitAttackRadius::OnHitActivation`, uniform 0.1..100 ≤
            // `onHitActivationChance`, its own cooldown blocks it.
            "Skill_OnHitAttackRadius" if loadout.skill_active(data.db, name) => Trigger::HitByEnemy,
            _ => continue,
        };
        let li = level as usize - 1;
        let chance = if matches!(trigger, Trigger::HitByEnemy | Trigger::AttackEnemyCrit) {
            gd_game_core::casting::level_f(r, "onHitActivationChance", li)
        } else {
            100.0
        };
        let passive = r.class.starts_with("Skill_PassiveOn");
        list.push(Auto {
            skill: name,
            profile: gd_game_core::casting::profile_sym(r).unwrap_or(name),
            level,
            trigger,
            chance,
            param: gd_game_core::casting::level_f(r, "lifeMonitorPercent", li),
            target: Target::Caster,
            radius: 0.0,
            bound: None,
            weapon: false,
            item: false,
            roll: if r.class == "Skill_OnHitAttackRadius" {
                2
            } else {
                1
            },
            block: if passive {
                gd_game_core::casting::level_f(r, "skillActiveDuration", li)
            } else {
                0.0
            },
            threshold: trigger == Trigger::LifeMonitor
                && r.get("thresholdDuration")
                    .is_none_or(|_| r.bool("thresholdDuration")),
            from_buff: false,
            qualifiers: if r.class == "Skill_PassiveOnHitBuffShield" {
                crate::combat::type_mask(&gd_game_core::casting::qualifying_types(r))
            } else {
                0
            },
            shield: r.class == "Skill_PassiveOnHitBuffShield",
        });
    }
    info!(
        "autocast: {} procs ({:?})",
        list.len(),
        list.iter()
            .map(|a| (a.skill.as_str().rsplit('/').next().unwrap_or(""), a.trigger))
            .collect::<Vec<_>>()
    );
    let chance_eq = chance_equation(&data);
    match auto {
        Some(mut a) => {
            a.list = list;
            a.inv_version = inv.version;
            a.dev_version = dev_version;
            a.skills_seen = skills_seen;
            a.chance_eq = chance_eq;
        }
        None => {
            commands.entity(e).try_put(Autocasts {
                list,
                inv_version: inv.version,
                dev_version,
                skills_seen,
                chance_eq,
                ..default()
            });
        }
    }
}

/// The buff autocasts, then the autocast and skill autocast triggers.
fn run_autocasts(
    mut s: ParamSet<(
        (
            Res<gd_game_core::data::GameData>,
            Query<
                (
                    &gd_game_core::skill_buffs::ReceivedBuffs,
                    Option<&mut Autocasts>,
                ),
                With<Player>,
            >,
        ),
        (
            Res<Profiles>,
            Res<Time>,
            Res<gd_game_core::data::GameData>,
            MessageReader<HitLanded>,
            MessageReader<AttackMade>,
            MessageReader<crate::combat::LinkedAttack>,
            MessageReader<MonsterKilled>,
            Query<
                (
                    Entity,
                    &Transform,
                    &Combatant,
                    Option<&gd_game_core::casting::Caster>,
                    &mut Autocasts,
                    &gd_game_core::player::Loadout,
                    Option<&SkillLinks>,
                    Option<&EffectiveSkills>,
                ),
                With<Player>,
            >,
            MessageReader<BuffApplied>,
            Query<
                (Entity, &Transform),
                (
                    With<crate::combat::MonsterAi>,
                    Without<gd_game_core::combat::Dead>,
                ),
            >,
            Query<&Transform, Without<Player>>,
            Query<&gd_game_core::casting::Shields, With<Player>>,
            MessageWriter<ProcCast>,
            MessageWriter<Triggered>,
        ),
        (
            Res<Profiles>,
            Res<Time>,
            Res<gd_game_core::data::GameData>,
            MessageReader<HitLanded>,
            MessageReader<AttackMade>,
            MessageReader<crate::combat::LinkedAttack>,
            Query<
                (
                    Entity,
                    &Transform,
                    &Combatant,
                    &mut SkillAutocasts,
                    Option<&crate::monster_skills::MonsterSkills>,
                    Option<&crate::pets::Pet>,
                    Option<&gd_game_core::casting::DamageAuras>,
                ),
                (Without<Player>, Without<gd_game_core::combat::Dead>),
            >,
            Query<
                (Entity, &Transform, crate::combat::VictimSide),
                Without<gd_game_core::combat::Dead>,
            >,
            Query<crate::combat::SideData>,
            MessageWriter<ProcCast>,
        ),
    )>,
    mut events: Local<Vec<Event>>,
    mut skill_events: Local<Vec<SkillEvent>>,
) {
    let (a0, a1) = s.p0();
    buff_autocasts(a0, a1);
    let (p, a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12) = s.p1();
    trigger_autocasts(
        p,
        a0,
        a1,
        a2,
        a3,
        a4,
        a5,
        a6,
        a7,
        a8,
        a9,
        a10,
        a11,
        a12,
        &mut events,
    );
    let (p, a0, a1, a2, a3, a4, a5, a6, a7, a8) = s.p2();
    trigger_skill_autocasts(p, a0, a1, a2, a3, a4, a5, a6, a7, a8, &mut skill_events);
}

/// (owner, trigger, skill used, character involved, the skill `used` belongs to)
type SkillEvent = (Entity, Trigger, Option<Sym>, Entity, Option<Sym>);

/// A running received buff with an `autoCastSkill` / `autoCastController` (the Shattered
/// Realm's buff shrines, `SkillBuff_PassiveEndless`) gives the player that proc while it lasts.
/// `Skill::LoadResources` creates the child skill from those fields (an item skill with suppressed level titles:
/// no cooldown reduction); `Skill::Install` (via `SkillBuff::Install`) sets its level to the buff's and, unless the
/// character's skill services already hold it, registers the controller (`SkillManager::RegisterAutoCastSkill` →
/// `SkillServices_Character::AddAutoCastController`); `Skill::UnInstall` removes it. The fields are resolved when
/// the buff is made (`ReceivedBuff::autocast`); each frame compares the procs' (skill, level) with the buffs' and
/// rebuilds the buff procs only when they differ (a buff gone, added, or replaced at another level).
fn buff_autocasts(
    data: Res<gd_game_core::data::GameData>,
    mut players: Query<
        (
            &gd_game_core::skill_buffs::ReceivedBuffs,
            Option<&mut Autocasts>,
        ),
        With<Player>,
    >,
) {
    let Some((buffs, Some(mut auto))) = players.single_mut() else {
        return;
    };
    let want = buffs.list.iter().filter_map(|b| {
        b.autocast
            .map(|(skill, ctl)| (skill, b.level_index as u32 + 1, ctl))
    });
    let have = auto
        .list
        .iter()
        .filter(|a| a.from_buff)
        .map(|a| (a.skill, a.level));
    if want
        .clone()
        .map(|(skill, level, _)| (skill, level))
        .eq(have)
    {
        return;
    }
    auto.list.retain(|a| !a.from_buff);
    for (skill, level, ctl) in want {
        auto.list.extend(
            parse(data.db, skill, ctl.as_str(), level, None).map(|a| Auto {
                item: true,
                from_buff: true,
                ..a
            }),
        );
    }
}

/// One trigger event of the player this frame: what its controllers' `AttackingEnemy`, `HitByEnemy`, `EnemyDeath`,
/// `CastingBuff`, ... calls pass.
pub(crate) struct Event {
    trigger: Trigger,
    /// The skill that attacked / killed (the default attack for a plain swing); none for the rest.
    used: Option<Sym>,
    /// The skill `used` belongs to ([`attack_counts`]).
    parent: Option<Sym>,
    /// The enemy the trigger names: the one attacked / killed, the attacker of a hit taken, the one debuffed.
    enemy: Option<Entity>,
    /// The ally it names: the one buffed.
    ally: Option<Entity>,
    /// A weapon attack: it carries the attacker's weapon ids.
    weapon: bool,
    /// The damage types of the hit taken.
    types: Option<u64>,
}

impl Event {
    const NONE: Self = Self {
        trigger: Trigger::Other,
        used: None,
        parent: None,
        enemy: None,
        ally: None,
        weapon: false,
        types: None,
    };
}

/// Whether an attack made with `used` counts for a controller of the skills `list` (the check of
/// `SkillAutoCastController::AttackingEnemy` / `EnemyDeath` on a skill-level controller): `used` is listed, or
/// `SkillAutoCastController::IsGrantingSkill` — `parent` (a `SkillBuff`'s applying skill, a `Skill_WPAttack`'s pool
/// skill) is listed, `used` is a secondary of a listed skill (`links`) or one it grants (`grantedSkills`), or a listed
/// skill is active (`active`) and not a `Skill_BuffAttackRadiusDrop`.
pub(crate) fn attack_counts(
    db: &Database,
    links: Option<&SkillLinks>,
    list: &[Sym],
    used: Sym,
    parent: Option<Sym>,
    active: impl Fn(Sym) -> bool,
) -> bool {
    list.contains(&used)
        || parent.is_some_and(|p| list.contains(&p))
        || list.iter().any(|&s| {
            links.is_some_and(|l| l.all_secondaries_of(s).any(|&(x, _)| x == used))
                || db.get_sym(s).is_some_and(|r| {
                    r.strs_iter("grantedSkills")
                        .any(|g| Sym::get(g) == Some(used))
                })
        })
        || list.iter().any(|&s| {
            active(s)
                && db
                    .get_sym(s)
                    .is_some_and(|r| r.class != "Skill_BuffAttackRadiusDrop")
        })
}

/// `Skill::CanModifyChanceToRun`: false for the summons, the curses and projectile debuffs, the aura toggles and
/// `Skill_OnHitAttackRadius`.
fn can_modify_chance(class: &str) -> bool {
    !matches!(
        class,
        "Skill_AktaiosMirage"
            | "Skill_AttackBuff"
            | "Skill_AttackBuffRadius"
            | "Skill_AttackProjectileDebuf"
            | "Skill_BuffRadiusToggled"
            | "Skill_OnHitAttackRadius"
            | "Skill_SpawnMiniPet"
            | "Skill_SpawnPet"
            | "Skill_SpawnPetMonster"
            | "Skill_SpawnQuestPet"
            | "Skill_TargetedSpawnPet"
    )
}

/// The engine's `autoCastEquation`, its variables in slots `procRate`, `cooldown`, `attackDuration`.
fn chance_equation(data: &gd_game_core::data::GameData) -> Option<Expr> {
    let src = data
        .db
        .get(gd_game_core::rules::GAME_ENGINE)?
        .str("autoCastEquation")?;
    Expr::parse_with(src, &|n| match n {
        "procRate" => Some(0),
        "cooldown" => Some(1),
        "attackDuration" => Some(2),
        _ => None,
    })
    .ok()
}

/// A celestial power's chance after an attack with `used` (module docs: `SkillAutoCastController::ModifyChanceToRun`,
/// `GameEngine::CalculateNewChanceToRun`): `chance` itself, or the equation's result when it is larger, at most 100.
fn scaled_chance(
    eq: &Expr,
    db: &Database,
    loadout: &Loadout,
    effective: Option<&EffectiveSkills>,
    links: Option<&SkillLinks>,
    used: Sym,
    chance: f32,
) -> f32 {
    let Some(rec) = db.get_sym(used) else {
        return chance;
    };
    // `CalculateNewChanceToRun` runs for an integer chance above 0 only.
    if chance.trunc() <= 0.0 || !can_modify_chance(rec.class) {
        return chance;
    }
    let profile = gd_sim::skills::profile_record_ref(db, used.as_str()).unwrap_or(rec);
    let li = effective
        .map_or(1, |e| loadout.skill_level(db, &e.0, used))
        .max(1) as usize
        - 1;
    let mods = || {
        links
            .map_or(&[][..], |l| l.mods_of(used))
            .iter()
            .filter_map(|&(m, ml)| db.get_sym(m).map(|r| (r, ml)))
    };
    let sum =
        |k: &str| level_f(profile, k, li) + mods().map(|(r, l)| level_f(r, k, l)).sum::<f32>();
    // The cooldown with the modifiers' counts when positive, never less than the profile's own.
    let total = sum("skillCooldownTime");
    let cooldown = if total > 0.0 {
        level_f(profile, "skillCooldownTime", li).max(total)
    } else {
        0.0
    };
    let cdr = gd_game_core::casting::own_skill_attribute(
        core::iter::once((profile, li)).chain(mods()),
        "skillCooldownReduction",
    );
    let reduced = (1.0 - 0.01 * cdr) * cooldown;
    if reduced <= 0.0 {
        return chance;
    }
    let cooldown = reduced.max(cooldown);
    let raw = chance.trunc();
    let result =
        eq.eval_slots(&[raw, cooldown.trunc(), sum("skillActiveDuration").trunc()]) as i32 as f32;
    raw.max(result).min(100.0)
}

#[allow(clippy::too_many_arguments)] // the engine system params
pub(crate) fn trigger_autocasts(
    profiles: Res<Profiles>,
    time: Res<Time>,
    data: Res<gd_game_core::data::GameData>,
    mut landed: MessageReader<HitLanded>,
    mut made: MessageReader<AttackMade>,
    mut linked: MessageReader<crate::combat::LinkedAttack>,
    mut killed: MessageReader<MonsterKilled>,
    mut players: Query<
        (
            Entity,
            &Transform,
            &Combatant,
            Option<&gd_game_core::casting::Caster>,
            &mut Autocasts,
            &Loadout,
            Option<&SkillLinks>,
            Option<&EffectiveSkills>,
        ),
        With<Player>,
    >,
    mut applied: MessageReader<BuffApplied>,
    others: Query<
        (Entity, &Transform),
        (
            With<crate::combat::MonsterAi>,
            Without<gd_game_core::combat::Dead>,
        ),
    >,
    allies: Query<&Transform, Without<Player>>,
    shields: Query<&gd_game_core::casting::Shields, With<Player>>,
    mut procs: MessageWriter<ProcCast>,
    mut triggered: MessageWriter<Triggered>,
    events: &mut Vec<Event>,
) {
    let Some((me, tf, cb, caster, mut auto, loadout, links, effective)) = players.single_mut()
    else {
        landed.clear();
        made.clear();
        linked.clear();
        killed.clear();
        applied.clear();
        return;
    };
    let db = &data.db;
    let auto = &mut *auto;
    let dt = time.delta_secs();
    auto.cooldowns.tick(dt);
    let life_pct = 100.0 * cb.life / profiles[cb.profile].sheet.life.max(1.0);
    // A life monitor with `thresholdDuration` holds its time ([`Autocasts::holds`]).
    for i in 0..auto.active.len() {
        if !auto.holds(auto.active[i].0, life_pct) {
            auto.active[i].1 -= dt;
        }
    }
    auto.active.retain(|a| a.1 > 0.0);
    events.clear();
    for m in made.read() {
        if m.attacker == me {
            let used = m
                .skill
                .or_else(|| Some(gd_game_core::casting::default_attack()));
            let parent = m.parent;
            for (on, trigger) in [
                (true, Trigger::AttackEnemy),
                (m.critical, Trigger::AttackEnemyCrit),
            ] {
                if on {
                    events.push(Event {
                        trigger,
                        used,
                        parent,
                        enemy: Some(m.target),
                        weapon: m.weapon,
                        ..Event::NONE
                    });
                }
            }
        }
    }
    for m in linked.read() {
        if m.attacker == me {
            let used = m
                .skill
                .or_else(|| Some(gd_game_core::casting::default_attack()));
            for (on, trigger) in [
                (true, Trigger::AttackEnemy),
                (m.critical, Trigger::AttackEnemyCrit),
            ] {
                if on {
                    events.push(Event {
                        trigger,
                        used,
                        enemy: Some(m.target),
                        weapon: m.weapon,
                        ..Event::NONE
                    });
                }
            }
        }
    }
    for h in landed.read() {
        if h.target == me {
            let types = Some(h.types);
            for (on, trigger) in [
                (true, Trigger::HitByEnemy),
                (
                    true,
                    if h.melee {
                        Trigger::HitByMelee
                    } else {
                        Trigger::HitByProjectile
                    },
                ),
                (h.critical, Trigger::HitByCrit),
                (h.blocked, Trigger::Block),
            ] {
                if on {
                    events.push(Event {
                        trigger,
                        enemy: Some(h.attacker),
                        types,
                        ..Event::NONE
                    });
                }
            }
        }
    }
    // OnKill: `used` is the killing skill (bound powers need their skill).
    for k in killed.read() {
        if let Some((e, skill)) = k.killer
            && e == me
        {
            events.push(Event {
                trigger: Trigger::OnKill,
                used: Some(skill.unwrap_or_else(gd_game_core::casting::default_attack)),
                ..Event::NONE
            });
        }
    }
    // `CastingBuff` / `CastingDebuf`: one per character buffed / debuffed, naming it.
    for b in applied.read() {
        if b.caster == me {
            events.push(if b.debuf {
                Event {
                    trigger: Trigger::CastDebuf,
                    enemy: Some(b.target),
                    ..Event::NONE
                }
            } else {
                Event {
                    trigger: Trigger::CastBuff,
                    ally: Some(b.target),
                    ..Event::NONE
                }
            });
        }
    }
    if cb.life > 0.0
        && auto
            .list
            .iter()
            .any(|a| a.trigger == Trigger::LifeMonitor && life_pct <= a.param)
    {
        events.push(Event {
            trigger: Trigger::LifeMonitor,
            ..Event::NONE
        });
    }
    let energy_pct = caster.map_or(100.0, |c| {
        100.0 * c.energy / profiles[cb.profile].sheet.energy.max(1.0)
    });
    for (k, (t, pct)) in [
        (Trigger::LowHealth, life_pct),
        (Trigger::LowMana, energy_pct),
    ]
    .into_iter()
    .enumerate()
    {
        let below = auto.list.iter().any(|a| a.trigger == t && pct < a.param);
        if below && !auto.low[k] {
            events.push(Event {
                trigger: t,
                ..Event::NONE
            });
        }
        auto.low[k] = below;
    }
    triggered.write_batch(
        events
            .iter()
            .filter(|e| e.trigger != Trigger::LifeMonitor)
            .map(|e| Triggered {
                trigger: e.trigger,
                used: e.used,
                parent: e.parent,
            }),
    );
    if events.is_empty() {
        return;
    }
    let list = core::mem::take(&mut auto.list);
    for a in &list {
        if !auto.cooldowns.usable(a.skill) || auto.active.iter().any(|c| c.0 == a.skill) {
            continue;
        }
        for ev in events.iter() {
            let t = ev.trigger;
            if a.trigger != t {
                continue;
            }
            if a.trigger == Trigger::LifeMonitor && life_pct > a.param {
                continue;
            }
            if a.weapon
                && matches!(t, Trigger::AttackEnemy | Trigger::AttackEnemyCrit)
                && !ev.weapon
            {
                continue;
            }
            let attack = matches!(
                t,
                Trigger::AttackEnemy | Trigger::AttackEnemyCrit | Trigger::OnKill
            );
            // `SkillServices_Character::AttackingEnemy` / `EnemyDeath`: not for the controller's own skill.
            if attack && ev.used.is_some_and(|u| u == a.skill || u == a.profile) {
                continue;
            }
            // Bound powers (skill-level controllers): an attack counts when its skill is the bound one's or granted
            // by it ([`attack_counts`]); hits taken count while the bound skill is active (`Skill.active`); the
            // other triggers (`CastingBuff` / `CastingDebuf` / `Update`) do not check.
            let active = |b: Sym| loadout.skill_active(db, b);
            if let Some(b) = a.bound {
                let counts = if t.taken() {
                    active(b)
                } else if attack {
                    ev.used
                        .is_some_and(|u| attack_counts(db, links, &[b], u, ev.parent, active))
                } else {
                    true
                };
                if !counts {
                    continue;
                }
            }
            if a.shield {
                // The shield's own absorb pool blocks it while anything is left
                // (`Skill_PassiveOnHitBuffShield::OnHitActivation`).
                if shields
                    .get(me)
                    .is_ok_and(|s| s.0.iter().any(|x| x.skill == a.skill && !x.absorb.spent()))
                {
                    continue;
                }
                // Only a hit carrying a qualifying damage type counts
                // (`SkillProfile::IsQualifyingDamage`; no qualifiers: any damage).
                let Some(types) = ev.types else { continue };
                if types == 0 || (a.qualifiers != 0 && types & a.qualifiers == 0) {
                    continue;
                }
            }
            // `Character::AttackTarget`'s `ModifyChanceToRun`: a bound celestial power's chance follows the
            // attacking skill's cooldown and duration.
            let chance = match (&auto.chance_eq, a.bound, ev.used) {
                (Some(eq), Some(_), Some(u))
                    if a.roll == 0
                        && matches!(t, Trigger::AttackEnemy | Trigger::AttackEnemyCrit) =>
                {
                    scaled_chance(eq, db, loadout, effective, links, u, a.chance)
                }
                _ => a.chance,
            };
            let passes = match a.roll {
                1 => gd_game_core::rng::u32(0..=100) as f32 <= chance,
                2 => 0.1 + gd_game_core::rng::f32() * 99.9 <= chance,
                _ => controller_roll(chance),
            };
            if !passes {
                continue;
            }
            let Some(rec) = db.get_sym(a.skill) else {
                continue;
            };
            let li = (a.level - 1) as usize;
            // The enemy involved, else the nearest in range.
            let foe = ev.enemy.and_then(|e| others.get(e).ok()).or_else(|| {
                others
                    .iter()
                    .filter(|(_, t)| t.translation.distance(tf.translation) <= a.radius)
                    .min_by(|x, y| {
                        x.1.translation
                            .distance(tf.translation)
                            .total_cmp(&y.1.translation.distance(tf.translation))
                    })
            });
            let (point, target) = match a.target {
                Target::Caster => (tf.translation, None),
                // The character the trigger names (the buffed one for `CastBuff`), else the first friend within
                // the radius (`FindAllyTarget`): the player stands inside its own.
                Target::Ally => match ev.ally {
                    Some(e) if e == me => (tf.translation, None),
                    Some(e) => match allies.get(e) {
                        Ok(at) => (at.translation, Some(e)),
                        Err(_) => continue,
                    },
                    None if a.radius > 0.0 => (tf.translation, None),
                    None => continue,
                },
                Target::Enemy => match foe {
                    Some((e, t)) => (t.translation, Some(e)),
                    None => continue,
                },
                Target::EnemyLocation => match foe {
                    Some((_, t)) => (t.translation, None),
                    None => continue,
                },
            };
            let (cd, charges) = proc_cooldown(&profiles, db, rec, a.skill, li, a.item, cb);
            auto.cooldowns.start(a.skill, cd, charges);
            if a.block > 0.0 {
                auto.active.push((a.skill, a.block));
            }
            debug!("autocast {} ({:?})", a.skill, t);
            procs.write(ProcCast {
                left_hand: false,
                caster: me,
                cast: Casting {
                    skill: a.skill,
                    level_index: li,
                    kind: proc_kind(rec),
                    point,
                    target,
                    hostile: false,
                    parent: None,
                },
            });
            break;
        }
    }
    auto.list = list;
}

/// A proc's cooldown (`Skill::GetCooldownTime`): the profile record's cooldown (a wrapper's
/// `buffSkillName`) × (1 − `skillCooldownReduction` %), the skill's own plus the character's;
/// item skills (`Skill.isItemSkill`) take no reduction.
fn proc_cooldown(
    profiles: &Profiles,
    db: &gd_formats::vfs::Database,
    rec: &gd_formats::arz::Record,
    skill: Sym,
    li: usize,
    item: bool,
    cb: &Combatant,
) -> (f32, u32) {
    let cdr = if item {
        0.0
    } else {
        gd_game_core::casting::own_skill_attribute(
            core::iter::once((rec, li)),
            "skillCooldownReduction",
        ) + profiles[cb.profile].skill_attribute(gd_sim::actor::SkillAttr::CooldownReduction)
    };
    let profile = gd_sim::skills::profile_record_ref(db, skill.as_str()).unwrap_or(rec);
    let cd = gd_game_core::casting::level_f(profile, "skillCooldownTime", li) * (1.0 - cdr * 0.01);
    let charges = gd_game_core::casting::level_f(profile, "cooldownCharges", li).max(1.0) as u32;
    (cd, charges)
}

/// `SkillAutoCastController::AppraiseAndExecute`'s roll: no roll at a chance ≤ 0 (it fires),
/// else integer 0..=100 ≤ chance.
fn controller_roll(chance: f32) -> bool {
    chance <= 0.0 || gd_game_core::rng::u32(0..=100) as f32 <= chance
}

/// Passive self-buff procs fire as buffs, `Skill_OnHitAttackRadius` as a radius attack, the
/// rest by class.
fn proc_kind(rec: &gd_formats::arz::Record) -> gd_game_core::casting::Kind {
    match rec.class {
        c if c.starts_with("Skill_PassiveOn") => gd_game_core::casting::Kind::Buff,
        "Skill_OnHitAttackRadius" => gd_game_core::casting::Kind::SelfRadius,
        _ => gd_game_core::casting::kind_of(rec),
    }
}

/// A monster's or pet's skill-level autocasts (module docs) and their cooldowns.
#[derive(Component, Default, Debug, Clone)]
pub struct SkillAutocasts {
    list: Vec<Auto>,
    cooldowns: gd_game_core::casting::Cooldowns,
}

impl SkillAutocasts {
    /// The autocast children of a character's skills `(record, level)`; None when it has none.
    pub(crate) fn of(db: &gd_formats::vfs::Database, skills: &[(Sym, u32)]) -> Option<Self> {
        let list: Vec<Auto> = skills
            .iter()
            .filter(|(_, level)| *level > 0)
            .filter_map(|&(parent, level)| {
                let r = db.get_sym(parent)?;
                let child = r.str("autoCastSkill").filter(|s| !s.is_empty())?;
                let ctl = r.str("autoCastController").filter(|s| !s.is_empty())?;
                parse(db, Sym::new(child), ctl, level, Some(parent))
            })
            .collect();
        (!list.is_empty()).then(|| Self {
            list,
            cooldowns: gd_game_core::casting::Cooldowns::default(),
        })
    }

    pub fn has(&self, skill: Sym) -> bool {
        self.list.iter().any(|a| a.skill == skill)
    }

    /// `SkillManager::RefreshCooldown`'s sub-skill-list walk.
    pub(crate) fn refresh_cooldowns(&mut self, secs: f32, except: &[Sym]) {
        self.cooldowns.refresh_all(secs, except);
    }
}

/// Runs the [`SkillAutocasts`] of monsters and pets on their attacks and the hits they take.
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // the engine system params
pub(crate) fn trigger_skill_autocasts(
    profiles: Res<Profiles>,
    time: Res<Time>,
    data: Res<gd_game_core::data::GameData>,
    mut landed: MessageReader<HitLanded>,
    mut made: MessageReader<AttackMade>,
    mut linked: MessageReader<crate::combat::LinkedAttack>,
    mut owners: Query<
        (
            Entity,
            &Transform,
            &Combatant,
            &mut SkillAutocasts,
            Option<&crate::monster_skills::MonsterSkills>,
            Option<&crate::pets::Pet>,
            Option<&gd_game_core::casting::DamageAuras>,
        ),
        (Without<Player>, Without<gd_game_core::combat::Dead>),
    >,
    all: Query<
        (Entity, &Transform, crate::combat::VictimSide),
        Without<gd_game_core::combat::Dead>,
    >,
    sides: Query<crate::combat::SideData>,
    mut procs: MessageWriter<ProcCast>,
    events: &mut Vec<SkillEvent>,
) {
    let dt = time.delta_secs();
    events.clear();
    let mut attack = |attacker: Entity,
                      target: Entity,
                      skill: Option<Sym>,
                      parent: Option<Sym>,
                      critical: bool| {
        if !owners.contains(attacker) {
            return;
        }
        let used = skill.or_else(|| Some(gd_game_core::casting::default_attack()));
        if critical {
            events.push((attacker, Trigger::AttackEnemyCrit, used, target, parent));
        }
        events.push((attacker, Trigger::AttackEnemy, used, target, parent));
    };
    for m in made.read() {
        attack(m.attacker, m.target, m.skill, m.parent, m.critical);
    }
    for m in linked.read() {
        attack(m.attacker, m.target, m.skill, None, m.critical);
    }
    for h in landed.read() {
        if !owners.contains(h.target) {
            continue;
        }
        let style = if h.melee {
            Trigger::HitByMelee
        } else {
            Trigger::HitByProjectile
        };
        for (t, on) in [
            (Trigger::HitByEnemy, true),
            (style, true),
            (Trigger::HitByCrit, h.critical),
            (Trigger::Block, h.blocked),
        ] {
            if on {
                events.push((h.target, t, None, h.attacker, None));
            }
        }
    }
    for (me, tf, cb, mut auto, ms, pet, auras) in &mut owners {
        let auto = &mut *auto;
        auto.cooldowns.tick(dt);
        if !events.iter().any(|e| e.0 == me) {
            continue;
        }
        let side = crate::combat::Side::lookup(&sides, me, pet.is_none());
        // The parent skill's `Skill.active`: a toggle on, a timed buff or damage aura running.
        let active = |s: Sym| {
            ms.is_some_and(|m| m.skill_running(s))
                || pet.is_some_and(|p| p.skill_running(s))
                || auras.is_some_and(|a| a.0.iter().any(|x| x.skill == s))
        };
        let list = core::mem::take(&mut auto.list);
        for a in &list {
            if !auto.cooldowns.usable(a.skill) {
                continue;
            }
            for (_, t, used, other, grand) in events.iter().filter(|e| e.0 == me) {
                if a.trigger != *t {
                    continue;
                }
                // `SkillServices_Character::AttackingEnemy`: not for the controller's own skill.
                if used.is_some_and(|u| u == a.skill || u == a.profile) {
                    continue;
                }
                // Bound to the parent (controller type 2): its attacks and the ones it grants
                // ([`attack_counts`]), hits taken while it is active.
                let Some(parent) = a.bound else { continue };
                let bound_ok = if t.taken() {
                    active(parent)
                } else {
                    used.is_some_and(|u| attack_counts(data.db, None, &[parent], u, *grand, active))
                };
                if !bound_ok {
                    continue;
                }
                if !controller_roll(a.chance) {
                    continue;
                }
                let Some(rec) = data.db.get_sym(a.skill) else {
                    continue;
                };
                let li = (a.level - 1) as usize;
                // The character involved (`AttackingEnemy` skips a `Destructible`), else the
                // nearest foe within `autoTargetRadius`.
                let foe = all
                    .get(*other)
                    .ok()
                    .filter(|(_, _, v)| character(v) && side.hits(v))
                    .map(|(e, t, _)| (e, t.translation))
                    .or_else(|| {
                        all.iter()
                            .filter(|(e, t, v)| {
                                *e != me
                                    && character(v)
                                    && side.hits(v)
                                    && t.translation.distance(tf.translation) <= a.radius
                            })
                            .map(|(e, t, _)| (e, t.translation))
                            .min_by(|x, y| {
                                x.1.distance(tf.translation)
                                    .total_cmp(&y.1.distance(tf.translation))
                            })
                    });
                let (point, target) = match a.target {
                    Target::Caster => (tf.translation, None),
                    Target::Ally if a.radius > 0.0 => (tf.translation, None),
                    Target::Ally => continue,
                    Target::Enemy => match foe {
                        Some((e, at)) => (at, Some(e)),
                        None => continue,
                    },
                    Target::EnemyLocation => match foe {
                        Some((_, at)) => (at, None),
                        None => continue,
                    },
                };
                let (cd, charges) = proc_cooldown(&profiles, data.db, rec, a.skill, li, false, cb);
                auto.cooldowns.start(a.skill, cd, charges);
                debug!("{me}: skill autocast {} ({t:?}, {parent})", a.skill);
                procs.write(ProcCast {
                    left_hand: false,
                    caster: me,
                    cast: Casting {
                        skill: a.skill,
                        level_index: li,
                        kind: proc_kind(rec),
                        point,
                        target,
                        hostile: side.hostile(),
                        parent: None,
                    },
                });
                break;
            }
        }
        auto.list = list;
    }
}

/// Autocasts triggered: what reacts orders after `Trigger`.
#[derive(crate::prelude::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AutocastStage {
    Trigger,
}
