//! Monster skills: which active skill a monster uses and when, after `ControllerMonster` (Game.dll).
//!
//! `Monster::InitSkillsInController` reads from the monster record, each resolved among the monster's own
//! skills (`skillName1..N` at `skillLevelN`, `SkillManager::FindSkillId`):
//! - `attackSkillName`: replaces the default attack;
//! - `specialAttack[2..8]SkillName` with `…Timeout`, `…Delay` (s), `…Chance` (%) and `…Range` (`ShortRange` 1 /
//!   `MediumRange` 2 / `LongRange` 3, anything else 0 = any distance);
//! - `buffSelf[2,3]SkillName`, `buffOther…`, `heal…`, `berserk…`, `dying…`, `initial…`;
//!   `short/medium/longRangeMin/Max`.
//!
//! `ControllerMonster::ChooseBestSkill` takes the first special slot whose delay and timeout countdowns are both
//! ≤ 0, that passes `rand() % 100 < chance`, and whose target is in range (`IsSkillInProperRange`: centre
//! distance − both radii, at least 0.5, strictly inside the band; band 0 always passes); else the attack skill
//! (in a shapeshift form every pick also passes the form's set gate, [`MonsterSkills::set_active_set`]).
//! `Update` counts the delays down always and the timeouts (initially the timeout) only once the monster found
//! an enemy; `SkillUsed` re-arms the used slot's delay.
//!
//! When (`ControllerMonsterStateAttack::OnUpdate`, `ControllerMonsterStatePursue::OnUpdate`): the next skill is
//! chosen when an attack ends and on finding an enemy; while the chosen skill is out of reach the monster
//! pursues and chooses again every 200 ms, unless `Skill::CanRechooseInPursuit` is false (weapon charges,
//! blinks, path charges, leaps, disengage, evade). A skill is used once the centre distance is within both
//! radii + its `Skill::GetRange` + 0.5 (`ControllerAIStateT::CloseEnoughToUseSkill`) and the swing timer
//! (`ResetSwingTimer`: `min/maxSwingPause`) has run out; the timer is re-armed as the attack starts.
//! `attackSkillName` of any kind, weapon attacks included, is the attack used. Line of sight: only
//! `Skill::IsTargetInLOS` reaches `World::CheckLOS`; `ControllerAIStateT<ControllerMonster>::UseSkill` checks it
//! only when `Skill::GetRequiresLOS` says so, and on failure, when the monster `CanMove`, moves to a nearby spot
//! that sees the target. The rays aim at the target's [`center_of_mass`]. `GetRequiresLOS` is true for the chain
//! skills (`Skill_AttackChain`, `Skill_AttackProjectileChain`, `Skill_AttackRadiusLightning*`, the chain
//! secondaries), conditional for `Skill_AttackProjectileBurst` / `Skill_GiveBonus` ([`requires_los`] /
//! [`los_spot`]), false otherwise.
//!
//! Self buffs (`ChooseBestBuffSelfSkill`, `BuffSelfBehavior`: NeverUseSkill / WhenIdle / WhenEnemyIsSeen
//! (default) / WheneverPossible): unless NeverUseSkill, the first of `buffSelf`, `buffSelf2`, `buffSelf3` that
//! is enabled and not already running is used when an enemy is found and when an attack ends; WheneverPossible
//! also every 4 s, in or out of combat. A monster's toggled skills turn on only when its AI uses them
//! (`AutoActivateNow` runs only for the main player), so a damaging aura that is neither a self buff nor an
//! initial skill stays off. A switched-on radius aura or running timed `Skill_BuffRadius` buffs the monster and
//! its friends in radius (a debuff one its foes) ([`MonsterSkills::emissions`]).
//!
//! Dying skill: `ControllerMonsterStateDying::OnBegin` → `StartDyingSkill` casts `dyingSkillName` at once, with
//! no cast animation (`ActivateSkillConfigCmd`), unless `Character::ShouldSuppressDyingSkill` (set by
//! `SuppressDyingSkill`, a flagged `ReleasePetConfigCmd`, and `Monster::UpdateSelf` for a non-pet monster outside
//! its endless-dungeon region): a summon whose time to live runs out ([`expire_minions`]) fires it.
//!
//! Heal: `Update` counts a timer down from `healSkillDelay` (when above 0) and calls `TryToHealAlly` at 0, then
//! re-arms it. `TryToHealAlly`: the leader (`Monster::GetLeader`) when its life is below
//! `healLeaderHealthPercentage` (default 0), else the friend with the lowest life fraction below
//! `healAllyHealthPercentage` (default 70) in its `ViewDistance` sphere (`MaxYViewDistance` in height when set)
//! other than itself, via `UseSkillOnAlly`. PORT: the candidates are the monsters. Each healer picks on its own.
//! The heal skills are `Skill_GiveBonus` ([`crate::casting::Bonus`]).
//!
//! Initial skills (`initialSkillName`, `initial2SkillName`): `UseInitialSkillIfSet` uses them on the monster
//! itself at startup; here when its skills are first set up. Chains: when the attack state ends after
//! `chainInitialSkill`, `chainNextSkill` follows at once by `chainBehavior`: UseOnCurrentEnemy (0), UseOnLeader
//! (1), UseOnSelf (2), UseOnAllies (3); the data uses only 0 and 2.
//!
//! Berserk: `Character::PlayLowHealthSoundIfNeeded` raises `LowHealth` once life drops to
//! `lowHealthTriggerLevel` % and re-arms at `lowHealthResetLevel` %; `DefaultLowHealthResponse` then flees when
//! `FleeBehavior` is FleeOnLowHealth and `CanFlee`, else pursues its target with `berserkSkillName`.
//!
//! Buff other: only `buffOtherSkillName` is used (`buffOther2/3` are never read), by `BuffAllyBehavior`
//! (default NeverUseSkill): on finding an enemy (WhenEnemyIsSeen) or every 4 s (WheneverPossible),
//! `ChooseBestAllyToBuff` picks among the live friends within `ViewDistance` other than itself and without a
//! leader ([`buff_ally_candidate`]) that lack the buff (`!Character::IsSkillBuffActive(buffSkillName)`), by
//! `BuffAllyTargeting`: BuffClosest (skipping `Npc`s), BuffStrongest (highest life) or BuffWeakest (lowest life
//! fraction). The caster needs the skill enabled and `IsValidTarget` before `UseSkillOnAlly`. The buff lands when
//! the cast goes off (`Skill_BuffOther::TargetResult`). A `Skill_BuffRadius` used there goes off on the caster:
//! one pass at once, heal included, then timed passes when its buff record has a `skillActiveDuration`; without
//! one it is instant. Its cooldown is the buff record's.
//!
//! Channelled skills ([`Kind::Beam`]) are left out of every monster slot: no stock monster has one. In the
//! engine only the player controllers re-use a running channel, so a monster's channel would last one
//! `duration` per attack.
use crate::combat::MonsterAi;
use crate::combat::side_of;
use crate::nav::Nav;
use crate::prelude::*;
use anvil_platform::collections::ArrayVec;
use anvil_scene::assets::Assets;
use gd_formats::msh::Mesh as Msh;
use gd_game_core::casting::level_f;
use gd_game_core::casting::{Casting, Kind, SpawnPet, kind_of};
use gd_game_core::character::{AnimCallback, CharState, Character};
use gd_game_core::combat::{Combatant, Dead};
use gd_game_core::data::GameData;
use gd_game_core::monster_skills::{MIRAGE, Special};
use gd_game_core::monsters::Monster;
use gd_game_core::rules::CombatRules;
use gd_game_core::visuals::spawn_fx;

pub struct MonsterSkillsPlugin;

impl Plugin for MonsterSkillsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<AllyLanded>()
            .add_message::<crate::auras::Activated>()
            .add_systems(
                Update,
                (
                    (
                        init_skills.in_set(MonsterSkillStage::Init),
                        skill_upkeep,
                        choose_skills.in_set(MonsterSkillStage::Choose),
                        buff_allies,
                        heal_allies,
                        ally_casts_land,
                        dying_skills.in_set(MonsterSkillStage::Dying),
                        generators.in_set(MonsterSkillStage::Generators),
                    )
                        .chain()
                        .before(crate::auras::AurasSet),
                    (
                        rebuild_profiles
                            .in_set(MonsterSkillStage::Rebuild)
                            .run_if(resource_exists::<gd_game_core::rules::CombatRules>),
                        spawn_minions.run_if(resource_exists::<gd_game_core::rules::CombatRules>),
                        expire_minions,
                        mirage_availability,
                    )
                        .chain()
                        .after(crate::auras::AurasSet),
                )
                    .chain()
                    .after(crate::casting::CastingSet)
                    .before(gd_game_core::combat::CombatSet),
            );
    }
}

/// Starts parsing, in the background, the bodies and animation clips of every creature a new monster's skills
/// can summon, so its first summon does not parse them on the game thread mid-fight.
fn prefetch_summons(
    new: Query<&MonsterSkills, Added<MonsterSkills>>,
    mut assets: crate::creature::Spawner,
    mut anims: ResMut<gd_game_core::character::AnimCache>,
    mut done: Local<gd_formats::sym::SymSet>,
    mut session: gd_game_core::session::NewSession,
) {
    if session.begun() {
        done.clear();
    }
    for ms in &new {
        let skills = ms
            .attack
            .iter()
            .map(|a| &a.0)
            .chain(ms.specials().iter().map(|s| &s.skill))
            .chain(ms.kit.dying.iter().map(|d| &d.0))
            .chain(ms.initial.iter().map(|i| &i.0));
        for skill in skills {
            let Some(rec) = assets.data.db.get_sym(*skill) else {
                continue;
            };
            for object in rec.strs_iter("spawnObjects") {
                if !done.insert(gd_formats::sym::Sym::new(object)) {
                    continue;
                }
                if let Some(mesh) = gd_game_core::creature::creature_mesh(assets.data.db, object, 0)
                {
                    assets.bodies.ready(&assets.data, mesh);
                }
                for p in gd_game_core::character::creature_clips(&assets.data, object, 0) {
                    anims.ready(&assets.data, p);
                }
            }
        }
    }
}

/// The record keys of special attack slot `i` (`specialAttack`, `specialAttack2` ..): skill, timeout, chance,
/// delay, range band.
pub(crate) const SPECIAL_KEYS: [[&str; 5]; 8] = [
    [
        "specialAttackSkillName",
        "specialAttackTimeout",
        "specialAttackChance",
        "specialAttackDelay",
        "specialAttackRange",
    ],
    [
        "specialAttack2SkillName",
        "specialAttack2Timeout",
        "specialAttack2Chance",
        "specialAttack2Delay",
        "specialAttack2Range",
    ],
    [
        "specialAttack3SkillName",
        "specialAttack3Timeout",
        "specialAttack3Chance",
        "specialAttack3Delay",
        "specialAttack3Range",
    ],
    [
        "specialAttack4SkillName",
        "specialAttack4Timeout",
        "specialAttack4Chance",
        "specialAttack4Delay",
        "specialAttack4Range",
    ],
    [
        "specialAttack5SkillName",
        "specialAttack5Timeout",
        "specialAttack5Chance",
        "specialAttack5Delay",
        "specialAttack5Range",
    ],
    [
        "specialAttack6SkillName",
        "specialAttack6Timeout",
        "specialAttack6Chance",
        "specialAttack6Delay",
        "specialAttack6Range",
    ],
    [
        "specialAttack7SkillName",
        "specialAttack7Timeout",
        "specialAttack7Chance",
        "specialAttack7Delay",
        "specialAttack7Range",
    ],
    [
        "specialAttack8SkillName",
        "specialAttack8Timeout",
        "specialAttack8Chance",
        "specialAttack8Delay",
        "specialAttack8Range",
    ],
];

/// `ControllerAIStateT::GetSkillUseTolerance`.
pub const SKILL_USE_TOLERANCE: f32 = 0.5;

/// `ControllerMonster::Update`: the WheneverPossible buff checks run every 4 s (first after 4 s).
const BUFF_POLL: f32 = 4.0;

/// `ControllerMonsterStatePursue::OnUpdate`: re-choose every 200 ms while pursuing.
const PURSUE_REPICK: f32 = 0.2;

/// `BuffSelfBehavior` / `BuffAllyBehavior` (`ControllerMonster::Load`).
pub(crate) fn behaviour(s: Option<&str>, default: u8) -> u8 {
    match s {
        Some("NeverUseSkill") => 0,
        Some("WhenIdle") => 1,
        Some("WhenEnemyIsSeen") => 2,
        Some("WheneverPossible") => 3,
        _ => default,
    }
}

/// The skill the monster is going for (`ChooseBestSkill`'s result, or the berserk skill).
#[derive(Clone, Copy)]
pub(crate) enum Pick {
    /// `attackSkillName`, else the plain swing.
    Attack,
    /// The plain swing though an attack skill is set: the form's set gate bars the attack skill.
    Plain,
    /// Nothing passes the form's set gate (`ChooseBestSkill` returns 0; PORT: the monster keeps its approach
    /// and chooses again at its next attack turn).
    Nothing,
    Special(usize),
    Skill(Sym, usize, Kind),
}

/// `SkillManager::LoadDefaultSkills`'s default attack (`ControllerMonster.defaultAttackSkill`).
const DEFAULT_ATTACK: &str = "records/skills/default/defaultwpbasicattack.dbr";

fn default_attack() -> Sym {
    gd_game_core::fixed_sym!(DEFAULT_ATTACK)
}

/// The per-monster state of its skills: what is ready, running, switched on and being chosen. The record facts
/// (its skill list, ranges, chances, behaviours) are the [`SkillKit`] of its (record, level), shared by every
/// monster of them.
#[derive(Clone)]
pub struct MonsterSkills {
    kit: &'static SkillKit,
    /// `attackSkillName`: (skill, level index, kind, `Skill::GetRange`).
    pub attack: Option<(Sym, usize, Kind, f32)>,
    /// The special slots a Graeae or Synergy monster swapped in ([`Self::set_kit`]); else the kit's.
    own: Option<Vec<Special>>,
    /// `(delay left, timeout left)` of each special, by position in [`Self::specials`].
    timers: [(f32, f32); SPECIAL_SLOTS],
    /// Toggled `buffSelf` skills that are on, and the radius auras and damaging toggles among them. At most
    /// [`MAX_TOGGLES`]: each is one of the kit's 3 `buffSelf`s, its 2 initial skills or a Graeae's eye skill, and
    /// [`Self::toggle_on`] skips one already on.
    toggled: ArrayVec<(Sym, usize), MAX_TOGGLES>,
    /// Toggled skills that are on, other than radius auras (those reach it as aura buffs): (stat record,
    /// level index). At most one per toggle.
    pub auras: ArrayVec<(Sym, usize), MAX_TOGGLES>,
    /// `Skill_BuffAttackRadiusToggled`s that are on. At most one per toggle.
    damage_auras: ArrayVec<(Sym, usize), MAX_TOGGLES>,
    pub buffs: gd_game_core::skill_buffs::TimedBuffs,
    /// `skillCooldownTime` left per used skill.
    cooldowns: Vec<(Sym, f32)>,
    /// `healSkillDelay` left.
    heal_timer: f32,
    /// The kit's `initial` skills not used yet.
    initial: &'static [(Sym, usize, Kind)],
    chain_pending: bool,
    poll: f32,
    /// A WheneverPossible ally buff is due.
    ally_poll: bool,
    ally_on_found: bool,
    /// `Skill_MonsterGenerator`s: (skill, level index, seconds to the next spawn).
    pub generators: Vec<(Sym, usize, f32)>,
    /// The low-health trigger fired and not yet reset.
    low_health_fired: bool,
    in_combat: bool,
    was_aggro: bool,
    /// An attack or cast was seen running: its end is next.
    attacking: bool,
    pick: Option<Pick>,
    repick: f32,
    dirty: bool,
    /// Skills `SetAvailability` turns off: a summon skill [`pen_gated`] while one of its summons lives (the
    /// kit's mirages: the attack and up to `SPECIAL_SLOTS` specials).
    unavailable: ArrayVec<Sym, { SPECIAL_SLOTS + 1 }>,
    /// `Character.activeSkillSet` (0 = default) and the skills `Skill::SetAvailability` turns off for it.
    active_set: i32,
    off_set: Vec<Sym>,
    /// The form's `allowedSkillTypes` (empty out of a form): `ChooseBestSkill`'s set gate.
    allowed: Vec<String>,
    form: Option<(Sym, usize)>,
}
anvil_ecs::components!(MonsterSkills);

/// Most special attack slots a monster has (`specialAttack` .. `specialAttack8`).
const SPECIAL_SLOTS: usize = SPECIAL_KEYS.len();

/// Most toggled skills a monster has on at once: 3 `buffSelf`, 2 initial skills and a Graeae's eye skill.
const MAX_TOGGLES: usize = 6;

/// What [`MonsterSkills`] reads from a monster record at one level, baked once per (record, level) by
/// [`SkillKit::of`] and shared by every monster of them. Kits are leaked: one per (record, level) in the record's
/// database layer ([`gd_formats::arz::Side`]), so a mod's records have their own and no session adds any.
pub(crate) struct SkillKit {
    attack: Option<(Sym, usize, Kind, f32)>,
    specials: &'static [Special],
    /// `(min, max)` of the short, medium and long range bands.
    bands: [(f32, f32); 3],
    /// Timed `buffSelf` skills: (skill, level index).
    buff_self: &'static [(Sym, usize)],
    /// Toggled `buffSelf` skills, switched on by their first use.
    toggles: &'static [(Sym, usize)],
    /// `healSkillName`: (skill, level index, `healSkillDelay`).
    heal: Option<(Sym, usize, f32)>,
    heal_pct: f32,
    /// `healLeaderHealthPercentage` (default 0: never).
    heal_leader_pct: f32,
    dying: Option<(Sym, usize, Kind)>,
    /// `initialSkillName` / `initial2SkillName`, until used.
    initial: &'static [(Sym, usize, Kind)],
    /// (`chainInitialSkill`, `chainNextSkill`, on self).
    chain: Option<(Sym, (Sym, usize, Kind), bool)>,
    /// `buffOtherSkillName`: (wrapper skill, level index, buff record, seconds).
    buff_other: Option<(Sym, usize, Sym, f32)>,
    /// `BuffAllyTargeting`: 0 closest, 1 strongest, 2 weakest.
    buff_targeting: u8,
    buff_self_behaviour: u8,
    buff_ally_behaviour: u8,
    berserk: Option<(Sym, usize, Kind)>,
    /// `Skill_MonsterGenerator`s: (skill, level index).
    generators: &'static [(Sym, usize)],
    /// `Skill_OnDeathSpawnActor`s.
    on_death: &'static [(Sym, usize)],
    /// `lowHealthTriggerLevel`, `lowHealthResetLevel`.
    low_health: (f32, f32),
    /// Its [`pen_gated`] skills among the specials and the attack.
    mirages: &'static [Sym],
    /// [`SkillInfo`] of the attack, the specials, the berserk skill and the default attack.
    infos: &'static [(Sym, SkillInfo)],
    /// The toggles `UseInitialSkillIfSet` switches on at startup and the aura lists they imply.
    toggled: &'static [(Sym, usize)],
    auras: &'static [(Sym, usize)],
    damage_auras: &'static [(Sym, usize)],
    /// The monster's other skill components: its modifiers and secondaries, weapon pool, autocasts.
    links: Option<gd_game_core::weapon_pool::SkillLinks>,
    autocasts: Option<crate::autocast::SkillAutocasts>,
    /// A `Skill_WeaponPool_Charged*` skill keeps charges.
    charged: bool,
}

static NO_KIT: SkillKit = SkillKit {
    attack: None,
    specials: &[],
    bands: [(0.0, 4.0), (4.0, 8.0), (8.0, 18.0)],
    buff_self: &[],
    toggles: &[],
    heal: None,
    heal_pct: 70.0,
    heal_leader_pct: 0.0,
    dying: None,
    initial: &[],
    chain: None,
    buff_other: None,
    buff_targeting: 0,
    buff_self_behaviour: 2,
    buff_ally_behaviour: 0,
    berserk: None,
    generators: &[],
    on_death: &[],
    low_health: (0.0, 0.0),
    mirages: &[],
    infos: &[],
    toggled: &[],
    auras: &[],
    damage_auras: &[],
    links: None,
    autocasts: None,
    charged: false,
};

/// The record facts of a skill the per-frame choice, approach and line-of-sight checks read, baked once by
/// [`SkillKit::of`].
#[derive(Clone, Copy)]
pub(crate) struct SkillInfo {
    /// `Skill::GetRange`.
    range: f32,
    /// `distanceProfile` is Melee: the enemy's attack slots are used.
    melee_profile: bool,
    mv: crate::melee::SkillMove,
    /// `maxDistanceBuffer` of the weapon charge, blink and path charge classes (0 otherwise).
    max_dist_buffer: f32,
    requires_los: bool,
    skill_set: i32,
    class: &'static str,
}

impl SkillInfo {
    fn of(data: &GameData, r: &gd_formats::arz::Record) -> Self {
        let profile = r.str("distanceProfile");
        let charges = matches!(
            r.class,
            "Skill_AttackWeaponCharge" | "Skill_AttackWeaponBlink" | "Skill_AttackPathCharge"
        );
        Self {
            range: crate::casting::skill_range(data, r),
            melee_profile: !matches!(
                profile,
                Some("Short" | "Moderate" | "Long" | "Maximum" | "Boss")
            ),
            mv: crate::melee::SkillMove::of_class(r.class),
            max_dist_buffer: if charges {
                r.f32("maxDistanceBuffer").unwrap_or(0.0)
            } else {
                0.0
            },
            requires_los: class_requires_los(r.class),
            skill_set: r.i32("skillSet").unwrap_or(0),
            class: r.class,
        }
    }
}

impl SkillKit {
    /// The kit of `rec` at `level`, baked on first use.
    fn of(data: &GameData, rec: &gd_formats::arz::Record, level: i32) -> &'static Self {
        static KITS: gd_formats::arz::Side<
            anvil_platform::sync::Mutex<Vec<(i32, &'static SkillKit)>>,
        > = gd_formats::arz::Side::new();
        // A record read from the database has a slot.
        let kits = KITS
            .get(rec, || anvil_platform::sync::Mutex::new(Vec::new()))
            .unwrap();
        let mut kits = kits.lock();
        match kits.search_by_key(&level, |k| k.0) {
            Ok(i) => kits[i].1,
            Err(i) => {
                let kit: &'static Self = Box::leak(Box::new(Self::bake(data, rec, level)));
                kits.insert(i, (level, kit));
                kit
            }
        }
    }

    /// `Monster::InitSkillsInController`'s reads of the record, and the skill components the monster's skill list
    /// makes.
    fn bake(data: &GameData, rec: &gd_formats::arz::Record, level: i32) -> Self {
        let levels = gd_sim::actor::monster_skill_levels(rec, level);
        // `FindSkillId`: only the monster's own skills.
        let own = |key: &str| {
            let name = Sym::new(rec.str(key)?);
            let &(n, l) = levels.iter().find(|(n, _)| *n == name)?;
            Some((n, l as usize - 1, data.db.get_sym(n)?))
        };
        let band = |key: &str| match rec.str(key).unwrap_or("") {
            "ShortRange" => 1,
            "MediumRange" => 2,
            "LongRange" => 3,
            _ => 0,
        };
        let mut specials = Vec::new();
        let mut mirages = Vec::new();
        let mut infos = Vec::new();
        for (slot, [skill_key, timeout_key, chance_key, delay_key, range_key]) in
            SPECIAL_KEYS.into_iter().enumerate()
        {
            let Some((skill, li, r)) = own(skill_key) else {
                continue;
            };
            let kind = kind_of(r);
            if matches!(kind, Kind::Unsupported | Kind::Beam | Kind::Toggle) {
                debug!(
                    rec.name,
                    ": special ", skill, " (", r.class, ") not supported"
                );
                continue;
            }
            if pen_gated(r) {
                mirages.push(skill);
            }
            let info = SkillInfo::of(data, r);
            infos.push((skill, info));
            specials.push(Special {
                slot,
                skill,
                level_index: li,
                kind,
                chance: rec.f32(chance_key).unwrap_or(0.0),
                delay: rec.f32(delay_key).unwrap_or(0.0),
                band: band(range_key),
                range: info.range,
                timeout: rec.f32(timeout_key).unwrap_or(0.0),
            });
        }
        let attack = own("attackSkillName").and_then(|(s, li, r)| {
            let kind = kind_of(r);
            (!matches!(kind, Kind::Unsupported | Kind::Beam | Kind::Toggle)).then(|| {
                if pen_gated(r) {
                    mirages.push(s);
                }
                let info = SkillInfo::of(data, r);
                infos.push((s, info));
                (s, li, kind, info.range)
            })
        });
        infos.extend(own("berserkSkillName").map(|(s, _, r)| (s, SkillInfo::of(data, r))));
        infos.extend(
            data.db
                .get_sym(default_attack())
                .map(|r| (default_attack(), SkillInfo::of(data, r))),
        );
        let f = |k: &str| rec.f32(k).unwrap_or(0.0);
        let mut buff_self = Vec::new();
        let mut toggles = Vec::new();
        for k in [
            "buffSelfSkillName",
            "buffSelf2SkillName",
            "buffSelf3SkillName",
        ] {
            let Some((s, li, r)) = own(k) else { continue };
            if gd_sim::skills::is_toggle(r.class) {
                toggles.push((s, li));
            } else if kind_of(r) == Kind::Buff {
                buff_self.push((s, li));
            }
        }
        let castable = |k: &str| {
            own(k).and_then(|(s, li, r)| {
                let kind = kind_of(r);
                (!matches!(kind, Kind::Unsupported | Kind::Beam | Kind::Toggle))
                    .then_some((s, li, kind))
            })
        };
        let ctl = rec.str("controller").and_then(|c| data.db.get(c));
        // Initial skills that are toggles go on at startup (`UseInitialSkillIfSet`).
        let (mut toggled, mut auras, mut damage_auras) = (Vec::new(), Vec::new(), Vec::new());
        for k in ["initialSkillName", "initial2SkillName"] {
            if let Some((n, li, r)) = own(k)
                && gd_sim::skills::is_toggle(r.class)
            {
                let (aura, damage) = toggle_lists(r, n, li);
                auras.extend(aura);
                damage_auras.extend(damage);
                toggled.push((n, li));
            }
        }
        // Weapon-pool skills (`SkillManager::SelectWeaponPoolSkill`): the list's `Skill_WPAttack*` with a chance
        // weight make the pool (PORT: their weapon requirements are not checked, see [`crate::weapon_pool`]), and a
        // `Skill_WeaponPool_Charged*` skill keeps charges.
        let mut links = gd_game_core::weapon_pool::SkillLinks::of_list(data.db, &levels);
        let autocasts = crate::autocast::SkillAutocasts::of(data.db, &levels);
        let mut charged = false;
        for &(s, level) in &levels {
            let Some(sr) = data.db.get_sym(s) else {
                continue;
            };
            let li = level.max(1) as usize - 1;
            charged |= gd_game_core::weapon_pool::is_pool_parent(sr);
            if sr.class.starts_with("Skill_WPAttack") {
                let mods: Vec<(&gd_formats::arz::Record, usize)> = links
                    .mods_of(s)
                    .iter()
                    .filter_map(|(m, l)| data.db.get_sym(*m).map(|r| (r, *l)))
                    .collect();
                let w = gd_sim::weapon_pool::chance_weight(sr, li, &mods);
                if w > 0 {
                    links.pool.push((s, li, w));
                }
            }
        }
        let has_links = charged
            || !links.pool.is_empty()
            || !links.secondaries.is_empty()
            || !links.mods.is_empty();
        let heal_delay = rec.f32("healSkillDelay").unwrap_or(0.0);
        let kit = Self {
            heal: own("healSkillName").map(|(s, li, _)| (s, li, heal_delay)),
            heal_pct: ctl
                .as_ref()
                .and_then(|c| c.f32("healAllyHealthPercentage"))
                .unwrap_or(70.0),
            heal_leader_pct: ctl
                .as_ref()
                .and_then(|c| c.f32("healLeaderHealthPercentage"))
                .unwrap_or(0.0),
            dying: castable("dyingSkillName"),
            initial: leak(
                ["initialSkillName", "initial2SkillName"]
                    .iter()
                    .filter_map(|k| castable(k))
                    .collect(),
            ),
            chain: rec
                .str("chainInitialSkill")
                .filter(|c| !c.is_empty())
                .and_then(|first| {
                    let next = rec.str("chainNextSkill").filter(|c| !c.is_empty())?;
                    let next_sym = Sym::new(next);
                    let li = levels
                        .iter()
                        .find(|(n, _)| *n == next_sym)
                        .map_or(0, |(_, l)| *l as usize - 1);
                    let kind = kind_of(data.db.get(next)?);
                    (kind != Kind::Unsupported).then(|| {
                        (
                            Sym::new(first),
                            (next_sym, li, kind),
                            rec.str("chainBehavior") == Some("UseOnSelf"),
                        )
                    })
                }),
            berserk: castable("berserkSkillName"),
            generators: leak(
                levels
                    .iter()
                    .filter(|(n, _)| {
                        data.db
                            .get_sym(*n)
                            .is_some_and(|r| r.class == "Skill_MonsterGenerator")
                    })
                    .map(|&(n, l)| (n, l.max(1) as usize - 1))
                    .collect(),
            ),
            on_death: leak(
                levels
                    .iter()
                    .filter(|(n, _)| {
                        data.db
                            .get_sym(*n)
                            .is_some_and(|r| r.class == "Skill_OnDeathSpawnActor")
                    })
                    .map(|&(n, l)| (n, l.max(1) as usize - 1))
                    .collect(),
            ),
            // A `Skill_BuffRadius` without a duration is instant.
            buff_other: own("buffOtherSkillName").and_then(|(s, li, r)| {
                let inner = gd_game_core::casting::profile_sym(r).unwrap_or(s);
                let secs = data
                    .db
                    .get_sym(inner)
                    .map_or(0.0, |b| level_f(b, "skillActiveDuration", li));
                (secs > 0.0 || r.class == "Skill_BuffRadius").then_some((s, li, inner, secs))
            }),
            buff_targeting: match ctl.as_ref().and_then(|c| c.str("BuffAllyTargeting")) {
                Some("BuffStrongest") => 1,
                Some("BuffWeakest") => 2,
                _ => 0,
            },
            buff_self_behaviour: behaviour(ctl.as_ref().and_then(|c| c.str("BuffSelfBehavior")), 2),
            buff_ally_behaviour: behaviour(ctl.as_ref().and_then(|c| c.str("BuffAllyBehavior")), 0),
            low_health: (f("lowHealthTriggerLevel"), f("lowHealthResetLevel")),
            attack,
            specials: leak(specials),
            mirages: leak(mirages),
            bands: [
                (f("shortRangeMin"), f("shortRangeMax")),
                (f("mediumRangeMin"), f("mediumRangeMax")),
                (f("longRangeMin"), f("longRangeMax")),
            ],
            buff_self: leak(buff_self),
            toggles: leak(toggles),
            infos: leak(infos),
            toggled: leak(toggled),
            auras: leak(auras),
            damage_auras: leak(damage_auras),
            links: has_links.then_some(links),
            autocasts,
            charged,
        };
        if !kit.specials.is_empty()
            || kit.attack.is_some()
            || !kit.buff_self.is_empty()
            || !kit.auras.is_empty()
        {
            debug!(
                rec.name,
                ": attack ",
                kit.attack.as_ref().map_or("-", |a| a.0.as_str()),
                ", ",
                kit.specials.len(),
                " specials, ",
                kit.buff_self.len(),
                " buffs, ",
                kit.auras.len(),
                " auras"
            );
        }
        kit
    }
}

fn leak<T>(v: Vec<T>) -> &'static [T] {
    Vec::leak(v)
}

/// What a toggle's switching on adds to the aura lists: its stat record unless it is a radius aura (those come
/// back as aura buffs), and itself when it is a `Skill_BuffAttackRadiusToggled`.
fn toggle_lists(
    rec: &gd_formats::arz::Record,
    skill: Sym,
    li: usize,
) -> (Option<(Sym, usize)>, Option<(Sym, usize)>) {
    (
        (rec.class != "Skill_BuffRadiusToggled")
            .then(|| (gd_game_core::casting::profile_sym(rec).unwrap_or(skill), li)),
        (rec.class == "Skill_BuffAttackRadiusToggled").then_some((skill, li)),
    )
}

impl Default for MonsterSkills {
    fn default() -> Self {
        Self::new(&NO_KIT)
    }
}

impl MonsterSkills {
    /// Dispelled: its timed buffs end and its switched-on toggles switch off (`DispellSelfBuff` → `StopSkill`),
    /// but those `keep` names (`notDispelable`); a toggle comes back only when its AI uses it again. The ended
    /// ones.
    pub fn dispel(
        &mut self,
        db: &gd_formats::vfs::Database,
        keep: impl Fn(Sym) -> bool,
    ) -> Vec<Sym> {
        let mut gone: Vec<Sym> = self
            .buffs
            .list
            .iter()
            .filter(|b| !keep(b.0))
            .map(|b| b.0)
            .collect();
        self.buffs.list.retain(|b| keep(b.0));
        let off: ArrayVec<(Sym, usize), MAX_TOGGLES> = self
            .toggled
            .iter()
            .filter(|t| !keep(t.0))
            .copied()
            .collect();
        for &(s, li) in &off {
            let stats = db
                .get_sym(s)
                .and_then(gd_game_core::casting::profile_sym)
                .unwrap_or(s);
            if let Some(i) = self.auras.iter().position(|a| a.0 == stats && a.1 == li) {
                self.auras.remove(i);
            }
            self.damage_auras.retain(|a| a.0 != s);
            gone.push(s);
        }
        self.toggled.retain(|t| keep(t.0));
        if !gone.is_empty() {
            self.dirty = true;
        }
        gone
    }

    /// `ControllerGraeae` / `ControllerMonsterSynergy` rewrite `ControllerMonster.attackSkill` and the special
    /// slots: the pending choice is dropped.
    pub fn set_kit(&mut self, attack: Option<(Sym, usize, Kind, f32)>, specials: Vec<Special>) {
        debug_assert!(specials.len() <= SPECIAL_SLOTS);
        self.attack = attack;
        self.timers = [(0.0, 0.0); SPECIAL_SLOTS];
        for (t, s) in self.timers.iter_mut().zip(&specials) {
            *t = (0.0, s.timeout);
        }
        self.own = Some(specials);
        self.pick = None;
    }

    /// The special attack slots in `ChooseBestSkill`'s order.
    pub fn specials(&self) -> &[Special] {
        self.own.as_deref().unwrap_or(self.kit.specials)
    }

    /// `SkillManager::SkillUsed` re-arms the used special's delay.
    pub(crate) fn rearm_special(&mut self, i: usize) {
        self.timers[i].0 = self.specials()[i].delay;
    }

    /// `Skill_OnDeathSpawnActor`s: (skill, level index).
    pub fn on_death(&self) -> &'static [(Sym, usize)] {
        self.kit.on_death
    }

    pub(crate) fn toggle_is_on(&self, skill: Sym) -> bool {
        self.toggled.iter().any(|t| t.0 == skill)
    }

    /// A toggled skill switches on or off by its use (`ActivateNow`).
    pub(crate) fn set_toggle(
        &mut self,
        db: &gd_formats::vfs::Database,
        skill: Sym,
        li: usize,
        on: bool,
    ) {
        if on {
            if let Some(r) = db.get_sym(skill).filter(|_| !self.toggle_is_on(skill)) {
                self.toggle_on(r, skill, li);
            }
            return;
        }
        let Some(i) = self.toggled.iter().position(|t| t.0 == skill) else {
            return;
        };
        let (s, li) = self.toggled.remove(i);
        let stats = db
            .get_sym(s)
            .and_then(gd_game_core::casting::profile_sym)
            .unwrap_or(s);
        if let Some(i) = self.auras.iter().position(|a| a.0 == stats && a.1 == li) {
            self.auras.remove(i);
        }
        self.damage_auras.retain(|a| a.0 != s);
        self.dirty = true;
    }

    /// The rules changed (the Crucible's ramp / mutators).
    pub fn mark_profile_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn add_buff(&mut self, skill: Sym, li: usize, secs: f32) {
        self.buffs.add(skill, li, secs);
        self.dirty = true;
    }

    pub fn toggled(&self) -> &[(Sym, usize)] {
        &self.toggled
    }

    /// `Skill.active`: a toggle switched on or a timed buff running.
    pub(crate) fn skill_running(&self, skill: Sym) -> bool {
        self.toggled
            .iter()
            .map(|t| t.0)
            .chain(self.buffs.list.iter().map(|b| b.0))
            .any(|s| s == skill)
    }

    /// A toggled skill switches on: its stats (a radius aura's come back as aura buffs), and its damage when
    /// it is a `Skill_BuffAttackRadiusToggled`.
    fn toggle_on(&mut self, rec: &gd_formats::arz::Record, skill: Sym, li: usize) {
        let (aura, damage) = toggle_lists(rec, skill, li);
        self.auras.extend(aura);
        self.damage_auras.extend(damage);
        self.toggled.push((skill, li));
        self.dirty = true;
    }

    /// Its auras on (a non-debuff one buffs the monster too): switched-on radius toggles and running
    /// `Skill_BuffRadius` buffs. Reads only the toggles' and buffs' skills and levels (`auras::CachedEmissions`
    /// relies on it).
    pub fn emissions(&self, db: &gd_formats::vfs::Database) -> Vec<crate::auras::Emission> {
        let toggles = self
            .toggled
            .iter()
            .filter(|(s, _)| {
                db.get_sym(*s)
                    .is_some_and(|r| r.class == "Skill_BuffRadiusToggled")
            })
            .copied();
        let timed = self
            .buffs
            .list
            .iter()
            .filter(|b| {
                db.get_sym(b.0)
                    .is_some_and(|r| r.class == "Skill_BuffRadius")
            })
            .map(|b| (b.0, b.1));
        toggles
            .chain(timed)
            .filter_map(|(s, li)| crate::auras::emission(db, s, li, &[], true))
            .collect()
    }

    /// The skills of a `record` monster at `level`; the default (no skills) for a record the database lacks.
    pub(crate) fn of(data: &GameData, record: Sym, level: i32) -> Self {
        Self::new(
            data.db
                .get_sym(record)
                .map_or(&NO_KIT, |rec| SkillKit::of(data, rec, level)),
        )
    }

    fn new(kit: &'static SkillKit) -> Self {
        let mut timers = [(0.0, 0.0); SPECIAL_SLOTS];
        for (t, s) in timers.iter_mut().zip(kit.specials) {
            *t = (0.0, s.timeout);
        }
        Self {
            kit,
            attack: kit.attack,
            own: None,
            timers,
            toggled: kit.toggled.into(),
            auras: kit.auras.into(),
            damage_auras: kit.damage_auras.into(),
            buffs: gd_game_core::skill_buffs::TimedBuffs::default(),
            cooldowns: Vec::new(),
            heal_timer: kit.heal.map_or(0.0, |h| h.2),
            initial: kit.initial,
            chain_pending: false,
            poll: BUFF_POLL,
            ally_poll: false,
            ally_on_found: false,
            generators: kit.generators.iter().map(|&(s, li)| (s, li, 0.0)).collect(),
            low_health_fired: false,
            in_combat: false,
            was_aggro: false,
            attacking: false,
            pick: None,
            repick: 0.0,
            dirty: !kit.toggled.is_empty(),
            unavailable: ArrayVec::new(),
            active_set: 0,
            off_set: Vec::new(),
            allowed: Vec::new(),
            form: None,
        }
    }

    /// Not turned off by `SetAvailability` (a mirage with live copies, a skill of another set).
    pub fn available(&self, skill: Sym) -> bool {
        !self.unavailable.contains(&skill) && !self.off_set.contains(&skill)
    }

    pub fn ready(&self, skill: Sym) -> bool {
        !self.cooldowns.iter().any(|c| c.0 == skill) && self.available(skill)
    }

    /// The active skill set changes (a timed shapeshift form starts or ends) with the form's
    /// `allowedSkillTypes` (empty coming out). `Skill::SetAvailability`: a skill whose `skillSet` is not 0 is
    /// usable only while it equals the active set. `ChooseBestSkill`: every pick (special slots, the attack
    /// skill, the default attack) also needs `skillSet == set`, or a set other than 0 and
    /// `SkillManager::IsGlobalSkillTypeAndAllowed` (a global class, and no allowed types = all, else the class name
    /// among them, case-insensitive): in a form, set 0 skills are chosen only when their class is allowed
    /// ([`Self::barred`]); buffs, heal and berserk are not gated.
    pub fn set_active_set(&mut self, data: &GameData, set: i32, allowed: &[String]) {
        self.active_set = set;
        self.allowed.clear();
        self.allowed.extend_from_slice(allowed);
        let kit = self.kit;
        let Self {
            own,
            attack,
            initial,
            off_set,
            ..
        } = self;
        let specials = own.as_deref().unwrap_or(kit.specials);
        off_set.clear();
        off_set.extend(
            specials
                .iter()
                .map(|s| s.skill)
                .chain(attack.iter().map(|a| a.0))
                .chain(kit.buff_self.iter().map(|b| b.0))
                .chain(kit.toggles.iter().map(|b| b.0))
                .chain(kit.berserk.iter().map(|b| b.0))
                .chain(initial.iter().map(|b| b.0))
                .chain(kit.heal.iter().map(|b| b.0))
                .filter(|n| {
                    data.db
                        .get_sym(*n)
                        .and_then(|r| r.i32("skillSet"))
                        .is_some_and(|k| k != 0 && k != set)
                }),
        );
    }

    /// A timed form's stats count while it lasts (it is a `BuffSelfToggled`).
    pub fn set_form_stats(&mut self, form: Option<(Sym, usize)>) {
        self.form = form;
        self.dirty = true;
    }

    /// A skill is used: its `skillCooldownTime` starts; a `Skill_BuffRadius`'s is its `buffSkillName`
    /// record's.
    pub fn used(
        &mut self,
        profiles: &Profiles,
        data: &GameData,
        cb: &Combatant,
        skill: Sym,
        li: usize,
    ) {
        let cd = data.db.get_sym(skill).map_or(0.0, |r| {
            let profile = (r.class == "Skill_BuffRadius")
                .then(|| gd_sim::skills::profile_name(r).and_then(|b| data.db.get(b)))
                .flatten()
                .unwrap_or(r);
            crate::casting::cooldown_for(
                profile,
                li,
                &[],
                profiles[cb.profile].skill_attribute(gd_sim::actor::SkillAttr::CooldownReduction),
            )
        });
        if cd > 0.0 {
            self.cooldowns.push((skill, cd));
        }
    }

    /// Disruption (`SkillManager::ApplyCooldownDamage`): every skill disruption reaches cools down for `secs`
    /// unless it already does for longer.
    pub(crate) fn disrupt(&mut self, db: &gd_formats::vfs::Database, secs: f32) {
        let kit = self.kit;
        let Self {
            own,
            attack,
            initial,
            cooldowns,
            ..
        } = self;
        let specials = own.as_deref().unwrap_or(kit.specials);
        // A skill named twice is replaced twice, which `replace_cooldown` makes the same as once.
        let names = specials
            .iter()
            .map(|s| s.skill)
            .chain(attack.iter().map(|a| a.0))
            .chain(kit.buff_self.iter().map(|b| b.0))
            .chain(kit.toggles.iter().map(|b| b.0))
            .chain(kit.heal.iter().map(|b| b.0))
            .chain(kit.berserk.iter().map(|b| b.0))
            .chain(initial.iter().map(|b| b.0))
            .chain(kit.buff_other.iter().map(|b| b.0))
            .chain(
                kit.chain
                    .into_iter()
                    .flat_map(|(first, (next, ..), _)| [first, next]),
            );
        for n in names {
            if db.get_sym(n).is_some_and(gd_sim::skills::disruptable) {
                gd_game_core::casting::replace_cooldown(cooldowns, n, secs);
            }
        }
    }

    /// `ControllerMonster::Update`'s special-slot countdowns: the delays always, the timeouts once an enemy was
    /// found; in any state but Dying, casting included.
    fn count_specials(&mut self, aggro: bool, dt: f32) {
        if aggro {
            self.in_combat = true;
        }
        let in_combat = self.in_combat;
        for t in &mut self.timers {
            if t.0 > 0.0 {
                t.0 -= dt;
            }
            if in_combat && t.1 > 0.0 {
                t.1 -= dt;
            }
        }
    }

    /// `ControllerMonster::IsSkillInProperRange` for a gap (centre distance − radii); `None`: no target, only
    /// band 0 passes.
    fn in_band(&self, band: usize, gap: Option<f32>) -> bool {
        if band == 0 {
            return true;
        }
        let Some(gap) = gap else { return false };
        let (lo, hi) = self.kit.bands[band - 1];
        let g = gap.max(0.5);
        g > lo && g < hi
    }

    /// `ChooseBestSkill`. In a form the set gate bars specials and the attack skill: then the plain swing when
    /// allowed, else nothing.
    pub(crate) fn choose(&self, gap: Option<f32>) -> Pick {
        let barred = |s: Sym| self.barred(s);
        let specials = self.specials();
        (0..specials.len())
            .find(|&i| {
                let s = &specials[i];
                self.timers[i].0 <= 0.0
                    && self.timers[i].1 <= 0.0
                    && (gd_game_core::rng::u32(..100) as f32) < s.chance
                    && self.ready(s.skill)
                    && self.in_band(s.band, gap)
                    && !barred(s.skill)
            })
            .map_or_else(
                || match &self.attack {
                    Some(a) if !barred(a.0) => Pick::Attack,
                    _ if !self.barred(default_attack()) => Pick::Plain,
                    _ => Pick::Nothing,
                },
                Pick::Special,
            )
    }

    /// `ChooseBestSkill`'s set gate fails for `skill`: its `skillSet` is not the active set and, in a form,
    /// its class is not allowed.
    pub fn barred(&self, skill: Sym) -> bool {
        let Some(i) = self.info(skill) else {
            return false;
        };
        i.skill_set != self.active_set
            && (self.active_set == 0
                || !gd_sim::skills::global_skill_allowed(i.class, &self.allowed))
    }

    /// The baked facts of the attack, a special, the berserk skill or the default attack.
    fn info(&self, skill: Sym) -> Option<&SkillInfo> {
        self.kit.infos.iter().find(|i| i.0 == skill).map(|i| &i.1)
    }

    /// The controller's state has a skill (the state data's skill id, read by `Skill_Shapeshift::Update`).
    pub(crate) fn has_pick(&self) -> bool {
        self.pick
            .as_ref()
            .is_some_and(|p| !matches!(p, Pick::Nothing))
    }

    /// `ChooseBestBuffSelfSkill`: the first self buff that is ready and not running.
    fn best_self_buff(&self) -> Option<(Sym, usize, bool)> {
        let toggles = self
            .kit
            .toggles
            .iter()
            .filter(|(s, _)| !self.toggled.iter().any(|t| t.0 == *s))
            .map(|&(s, li)| (s, li, true));
        let timed = self
            .kit
            .buff_self
            .iter()
            .filter(|(s, _)| !self.buffs.list.iter().any(|b| b.0 == *s))
            .map(|&(s, li)| (s, li, false));
        toggles.chain(timed).find(|&(s, ..)| self.ready(s))
    }
}

/// The monster skill pipeline's stages: `Init` creates a monster's skills, `Choose` picks what it casts.
pub enum MonsterSkillStage {
    Init,
    Choose,
    Dying,
    Generators,
    /// After the aura buffs.
    Rebuild,
}
anvil_ecs::system_sets!(MonsterSkillStage {
    Init,
    Choose,
    Dying,
    Generators,
    Rebuild
});

/// The summon prefetch, the quest skill uses, the skill timers and the ally cast callbacks, in this order.
fn skill_upkeep(
    mut s: ParamSet<(
        (
            Query<&MonsterSkills, Added<MonsterSkills>>,
            crate::creature::Spawner,
            ResMut<gd_game_core::character::AnimCache>,
            Local<gd_formats::sym::SymSet>,
            gd_game_core::session::NewSession,
        ),
        (
            Commands,
            Res<GameData>,
            Query<
                (
                    Entity,
                    &mut Transform,
                    &mut Character,
                    &Monster,
                    &QuestUseSkill,
                ),
                (
                    Without<Dead>,
                    Without<Casting>,
                    Without<crate::movement::Stunned>,
                ),
            >,
        ),
        (
            Res<Time>,
            Query<(&MonsterAi, &mut MonsterSkills), Without<Dead>>,
        ),
        (
            Commands,
            MessageReader<AnimCallback>,
            Query<(&AllyCast, &gd_game_core::character::Character)>,
            MessageWriter<AllyLanded>,
        ),
    )>,
) {
    let (a0, a1, a2, a3, a4) = s.p0();
    prefetch_summons(a0, a1, a2, a3, a4);
    let (a0, a1, a2) = s.p1();
    quest_use_skill(a0, a1, a2);
    let (a0, a1) = s.p2();
    skill_timers(a0, a1);
    let (a0, a1, a2, a3) = s.p3();
    ally_cast_callbacks(a0, a1, a2, a3);
}

pub(crate) fn init_skills(
    mut commands: Commands,
    data: Res<GameData>,
    q: Query<(Entity, &Monster), (With<MonsterAi>, Without<MonsterSkills>)>,
) {
    for (e, m) in &q {
        let s = MonsterSkills::of(&data, m.record, m.level);
        let kit = s.kit;
        sync_damage_auras(&mut commands, &data, e, &s);
        commands.entity(e).try_put(s);
        if let Some(a) = &kit.autocasts {
            commands.entity(e).try_put(a.clone());
        }
        if kit.charged {
            commands
                .entity(e)
                .try_put(gd_game_core::weapon_pool::PoolCharges::default());
        }
        if let Some(links) = &kit.links {
            commands.entity(e).try_put(links.clone());
        }
    }
}

/// The damaging toggles that are on, as [`gd_game_core::casting::DamageAuras`].
pub(crate) fn sync_damage_auras(
    commands: &mut Commands,
    data: &GameData,
    e: Entity,
    ms: &MonsterSkills,
) {
    let auras: Vec<_> = ms
        .damage_auras
        .iter()
        .filter_map(|&(n, li)| {
            data.db
                .get_sym(n)
                .map(|r| gd_game_core::casting::DamageAura::new(r, n, li, true))
        })
        .collect();
    if !auras.is_empty() {
        commands
            .entity(e)
            .try_put(gd_game_core::casting::DamageAuras(auras));
    }
}

/// A script's `UseSkillAction` (`Character::QuestCommandUseSkill`): the monster uses one of its own skills on a
/// target in the "QuestUseSkill" state, which ignores enemy events; a target that is not a Character makes it
/// use the skill on itself (`ControllerMonsterStateQuestUseSkill::OnBegin`).
pub struct QuestUseSkill {
    pub skill: Sym,
    pub target: Option<Entity>,
    pub point: Vec3,
}
anvil_ecs::components!(QuestUseSkill);

/// `Character:ToggleSkills(false)` (`Monster::EnableSkills`, gated in `ChooseBestSkill`): the monster chooses no
/// skill, it only swings.
pub struct SkillsDisabled;
anvil_ecs::components!(SkillsDisabled);

/// Starts the commanded casts once the monster is free.
fn quest_use_skill(
    mut commands: Commands,
    data: Res<GameData>,
    mut q: Query<
        (
            Entity,
            &mut Transform,
            &mut Character,
            &Monster,
            &QuestUseSkill,
        ),
        (
            Without<Dead>,
            Without<Casting>,
            Without<crate::movement::Stunned>,
        ),
    >,
) {
    for (e, mut tf, mut ch, m, cmd) in &mut q {
        commands.entity(e).try_strip::<QuestUseSkill>();
        let Some(rec) = data.db.get_sym(m.record) else {
            continue;
        };
        // `FindSkillId`: only the monster's own skills.
        let levels = gd_sim::actor::monster_skill_levels(rec, m.level);
        let Some(&(name, level)) = levels.iter().find(|(n, _)| *n == cmd.skill) else {
            debug!(
                "quest skill ",
                cmd.skill, ": ", m.record, " does not have it"
            );
            continue;
        };
        let Some(sk) = data.db.get_sym(name) else {
            continue;
        };
        let kind = kind_of(sk);
        if matches!(kind, Kind::Unsupported | Kind::Toggle) {
            debug!("quest skill ", name, " (", sk.class, ") not supported");
            continue;
        }
        start(
            &mut commands,
            &data,
            e,
            &mut tf,
            &mut ch,
            name,
            level.max(1) as usize - 1,
            kind,
            cmd.point,
            cmd.target,
        );
    }
}

/// Starts a monster cast of `skill` at `target`.
pub fn start(
    commands: &mut Commands,
    data: &GameData,
    e: Entity,
    tf: &mut Transform,
    ch: &mut Character,
    skill: Sym,
    li: usize,
    kind: Kind,
    point: Vec3,
    target: Option<Entity>,
) {
    let Some(rec) = data.db.get_sym(skill) else {
        return;
    };
    let special = rec.str("skillSpecialAnimationName");
    if !ch.start_cast(&gd_sim::skills::skill_class(rec), special) {
        ch.start_cast(
            &gd_sim::skills::SkillClassInfo::of_class("Skill_AttackSpell", false),
            None,
        );
    }
    // `AttackAction::Execute`: the caster turns to its target as the skill starts.
    if kind != Kind::Buff {
        ch.begin_cast(tf, target.map(|t| (t, point)), point);
    }
    commands.entity(e).try_put(Casting {
        skill,
        level_index: li,
        kind,
        point,
        target,
        hostile: true,
        parent: None,
    });
    if gd_game_core::skill_fx::timed_aura(rec).is_none()
        && let Some(fx) = gd_game_core::skill_fx::activated_aura(rec)
    {
        spawn_fx(
            commands,
            data,
            fx,
            Transform::from_translation(tf.translation + Vec3::Y),
        );
    }
    crate::casting::begin_pfx(commands, e, skill, rec, &[]);
    debug!("monster ", e, ": ", gd_game_core::leaf(skill.as_str()));
}

/// A toggle switches on with the cast animation, a timed buff is cast.
fn use_self_buff(
    profiles: &Profiles,
    commands: &mut Commands,
    data: &GameData,
    e: Entity,
    tf: &mut Transform,
    ch: &mut Character,
    ms: &mut MonsterSkills,
    cb: &Combatant,
    (s, li, toggle): (Sym, usize, bool),
) {
    ms.used(profiles, data, cb, s, li);
    if toggle {
        let Some(r) = data.db.get_sym(s) else {
            return;
        };
        ch.start_cast(
            &gd_sim::skills::skill_class(r),
            r.str("skillSpecialAnimationName"),
        );
        ms.toggle_on(r, s, li);
        sync_damage_auras(commands, data, e, ms);
        debug!("monster ", e, ": toggles ", gd_game_core::leaf(s.as_str()));
    } else {
        let here = tf.translation;
        start(commands, data, e, tf, ch, s, li, Kind::Buff, here, None);
    }
}

/// The chosen skill with its `Skill::GetRange`; `None` for the plain swing.
pub(crate) fn skill_of(ms: &MonsterSkills, pick: &Pick) -> Option<(Sym, usize, Kind, f32)> {
    match pick {
        Pick::Attack => ms.attack.as_ref().map(|a| (a.0, a.1, a.2, a.3)),
        Pick::Plain | Pick::Nothing => None,
        Pick::Special(i) => ms
            .specials()
            .get(*i)
            .map(|x| (x.skill, x.level_index, x.kind, x.range)),
        Pick::Skill(s, li, kind) => Some((
            *s,
            *li,
            *kind,
            ms.info(*s)
                .map_or(gd_game_core::combat::MELEE_RANGE, |i| i.range),
        )),
    }
}

/// The centre distance to use the chosen skill: both radii + its range + the tolerance; a weapon attack or the
/// plain swing with a ranged weapon reaches as far as the weapon.
fn reach_of(
    ms: &MonsterSkills,
    pick: &Pick,
    radii: f32,
    ranged: Option<&gd_game_core::casting::RangedWeapon>,
) -> f32 {
    match (skill_of(ms, pick), ranged) {
        (Some((_, _, Kind::Weapon, _)) | None, Some(w)) => radii + w.reach,
        (Some((.., range)), _) => radii + range + SKILL_USE_TOLERANCE,
        (None, None) => radii + gd_game_core::combat::MELEE_RANGE + SKILL_USE_TOLERANCE,
    }
}

/// What the approach states need of the chosen skill: the key (the state data's skill),
/// `CloseEnoughToUseSkill`'s centre distance, `Skill::GetRange` and whether the range profile is Melee
/// (`Character::GetMoveToPoint`: only those use the enemy's attack slots).
pub fn approach(
    ms: Option<&MonsterSkills>,
    radii: f32,
    ranged: Option<&gd_game_core::casting::RangedWeapon>,
    starts: Option<&gd_game_core::casting::ChargeStarts>,
) -> crate::melee::Approach {
    let attack = Pick::Attack;
    let pick = ms.and_then(|m| m.pick.as_ref()).unwrap_or(&attack);
    let picked = ms.and_then(|m| skill_of(m, pick));
    let kind = picked.map(|p| p.2);
    let range = picked.map_or(gd_game_core::combat::MELEE_RANGE, |p| p.3);
    let key = picked.map(|p| p.0);
    let info = ms.zip(key).and_then(|(m, k)| m.info(k));
    let melee_profile = info.is_none_or(|i| i.melee_profile);
    let mv = info.map_or_else(Default::default, |i| i.mv);
    let charge_limit = info.filter(|i| i.max_dist_buffer != 0.0).and_then(|i| {
        starts
            .and_then(|s| s.0.get(&key?).copied())
            .map(|at| (at, i.max_dist_buffer))
    });
    match ranged.filter(|_| matches!(kind, Some(Kind::Weapon) | None)) {
        Some(w) => crate::melee::Approach {
            key,
            reach: radii + w.reach,
            range: w.reach,
            melee: false,
            plain: picked.is_none() && !matches!(pick, Pick::Nothing),
            mv,
            charge_limit,
        },
        None => crate::melee::Approach {
            key,
            reach: radii + range + SKILL_USE_TOLERANCE,
            range,
            melee: melee_profile,
            plain: picked.is_none() && !matches!(pick, Pick::Nothing),
            mv,
            charge_limit,
        },
    }
}

/// The skill timers of every living monster, whatever it is doing: `SkillManager::Update` runs every frame
/// regardless of the controller state, so a stun or a cast does not pause them; [`choose_skills`] skips
/// casting / stunned / quest-moving monsters, so they tick here.
fn skill_timers(time: Res<Time>, mut q: Query<(&MonsterAi, &mut MonsterSkills), Without<Dead>>) {
    let dt = time.delta_secs();
    for (ai, mut ms) in &mut q {
        ms.cooldowns.iter_mut().for_each(|c| c.1 -= dt);
        ms.cooldowns.retain(|c| c.1 > 0.0);
        ms.count_specials(ai.aggro, dt);
    }
}

pub(crate) fn choose_skills(
    profiles: Res<Profiles>,
    mut commands: Commands,
    (mut scratch, mut monster_targets): (
        Local<gd_sim::nav::PathScratch>,
        Local<anvil_platform::collections::IdMap<Entity, (Transform, f32)>>,
    ),
    time: Res<Time>,
    data: Res<GameData>,
    meshes: Res<Assets<Msh>>,
    mut q: Query<
        (
            Entity,
            &mut Transform,
            &mut MonsterAi,
            &mut Combatant,
            &mut Character,
            &mut MonsterSkills,
            Option<&gd_game_core::casting::RangedWeapon>,
            Has<crate::graeae::ToggleEye>,
            Has<SkillsDisabled>,
        ),
        (
            Without<Dead>,
            Without<Casting>,
            Without<crate::movement::Stunned>,
            Without<crate::combat::QuestMove>,
            Without<crate::spirit::Spirit>,
            Without<crate::spirit::Dormant>,
        ),
    >,
    foes: Query<(&Transform, &Combatant, Option<&Character>), (Without<MonsterAi>, Without<Dead>)>,
    (coll, nav): (Res<crate::collision::WorldCollision>, Res<Nav>),
    rooted: Query<(), With<crate::movement::Rooted>>,
    (mode, paths, pets): (
        Res<gd_game_core::session::GameMode>,
        Query<&crate::movement::MovePath>,
        Query<&crate::pets::Pet>,
    ),
) {
    let dt = time.delta_secs();
    // The monsters a monster of a foe faction may target (not in `foes`), only when some monster's target is
    // one of them.
    monster_targets.clear();
    if q.iter()
        .any(|(_, _, _, cb, ..)| cb.target.is_some_and(|t| !foes.contains(t)))
    {
        monster_targets.extend(q.iter().map(|(e, tf, _, cb, ..)| (e, (*tf, cb.radius))));
    }
    for (e, mut tf, mut ai, mut cb, mut ch, mut ms, ranged, toggling_eye, skills_off) in &mut q {
        ms.repick -= dt;
        // `ControllerMonster::Update`'s WheneverPossible poll.
        ms.poll -= dt;
        let poll = ms.poll <= 0.0;
        if poll {
            ms.poll = BUFF_POLL;
            if ms.kit.buff_ally_behaviour == 3 {
                ms.ally_poll = true;
            }
        }
        // The Graeae's "ToggleEye" state chooses nothing, nor does "AlertBeforePursue" (its handlers are empty),
        // nor a monster down or getting up.
        if toggling_eye
            || skills_off
            || matches!(
                ch.state,
                CharState::Alert | CharState::KnockedDown | CharState::GettingUp
            )
        {
            continue;
        }
        if matches!(
            ch.state,
            CharState::Attack | CharState::Cast | CharState::Death
        ) {
            ms.attacking = true;
            ms.pick = None;
            continue;
        }
        let ended = core::mem::take(&mut ms.attacking);
        // `DefaultEnemyFoundResponse`.
        let found = ai.aggro && !ms.was_aggro;
        ms.was_aggro = ai.aggro;
        if found && ms.kit.buff_ally_behaviour == 2 {
            ms.ally_on_found = true;
        }
        if let Some((&(s, li, kind), rest)) = ms.initial.split_first() {
            ms.initial = rest;
            ms.used(&profiles, &data, &cb, s, li);
            let here = tf.translation;
            start(
                &mut commands,
                &data,
                e,
                &mut tf,
                &mut ch,
                s,
                li,
                kind,
                here,
                Some(e),
            );
            continue;
        }
        let buff_now = match ms.kit.buff_self_behaviour {
            0 => false,
            b => found || (ended && ai.aggro) || (b == 3 && poll),
        };
        if buff_now && let Some(b) = ms.best_self_buff() {
            use_self_buff(
                &profiles,
                &mut commands,
                &data,
                e,
                &mut tf,
                &mut ch,
                &mut ms,
                &cb,
                b,
            );
            continue;
        }
        if core::mem::take(&mut ms.chain_pending)
            && let Some((_, (s, li, kind), on_self)) = ms.kit.chain
        {
            let (point, t) = match cb.target.and_then(|t| {
                foes.get(t)
                    .ok()
                    .map(|(f, ..)| f.translation)
                    .or_else(|| monster_targets.get(&t).map(|m| m.0.translation))
                    .map(|p| (p, t))
            }) {
                Some((p, t)) if !on_self => (p, Some(t)),
                _ => (tf.translation, Some(e)),
            };
            debug!("monster ", e, ": chain -> ", s);
            ms.used(&profiles, &data, &cb, s, li);
            start(
                &mut commands,
                &data,
                e,
                &mut tf,
                &mut ch,
                s,
                li,
                kind,
                point,
                t,
            );
            continue;
        }
        if !ai.aggro || ai.flee.run.is_some() {
            ms.pick = None;
            continue;
        }
        if ai.reposition.is_some() {
            continue;
        }
        let (ttf, tradius, tch): (&Transform, f32, Option<&Character>) =
            match cb.target.and_then(|t| foes.get(t).ok()) {
                Some((t, c, ch)) => (t, c.radius, ch),
                None => match cb.target.and_then(|t| monster_targets.get(&t)) {
                    Some((t, r)) => (t, *r, None),
                    None => continue,
                },
            };
        let target = cb.target;
        let to = ttf.translation;
        let dist = (to - tf.translation).with_y(0.0).length();
        let radii = cb.radius + tradius;
        let gap = dist - radii;
        // `PlayLowHealthSoundIfNeeded`.
        let pct = 100.0 * cb.life / profiles[cb.profile].sheet.life.max(1.0);
        let (trig, reset) = ms.kit.low_health;
        let fired = ms.low_health_fired;
        if fired && pct >= reset {
            ms.low_health_fired = false;
        } else if !fired && pct <= trig {
            ms.low_health_fired = true;
            // `DefaultLowHealthResponse`: FleeOnLowHealth flees when `CanFlee`, else berserk.
            let fled = target.is_some_and(|t| ai.flee.trigger(crate::flee::Behavior::LowHealth, t));
            if !fled
                && let Some((s, li, kind)) = ms.kit.berserk
                && ms.ready(s)
            {
                debug!("monster ", e, ": berserk at ", Fixed(pct, 0), "%");
                ms.pick = Some(Pick::Skill(s, li, kind));
                ms.repick = PURSUE_REPICK;
            }
        }
        let pursuing = |ms: &MonsterSkills| {
            ms.pick.as_ref().is_some_and(|p| {
                dist > reach_of(ms, p, radii, ranged)
                    && skill_of(ms, p)
                        .and_then(|s| ms.info(s.0))
                        .is_none_or(|i| i.mv.rechooses)
            })
        };
        if ms.pick.is_none() || (ms.repick <= 0.0 && pursuing(&ms)) {
            let p = ms.choose(Some(gap));
            ms.pick = Some(p);
            ms.repick = PURSUE_REPICK;
        } else if ms.repick <= 0.0 {
            ms.repick = PURSUE_REPICK;
        }
        // Only the Attack state uses the skill, wherever the enemy now is (`AttackEnemyOrReturn` → `UseSkill`
        // has no range test), and only before it has attacked: an ended attack re-chooses and re-checks the
        // reach first (`ControllerMonsterStateAttack::OnUpdate`).
        if !ai.melee.may_attack() || cb.cooldown > 0.0 {
            continue;
        }
        let Some(pick) = ms.pick else {
            continue;
        };
        if matches!(pick, Pick::Nothing) {
            ms.pick = None;
            continue;
        }
        let Some((skill, li, kind, range)) = skill_of(&ms, &pick) else {
            continue;
        };
        if !ms.ready(skill) {
            ms.pick = None;
            continue;
        }
        // `ControllerAIStateT<ControllerMonster>::UseSkill`: a skill that needs line of sight is used only when
        // the target is in it, else the monster moves to a spot that sees it.
        if ms.info(skill).is_some_and(|i| i.requires_los) {
            let (head, aim) = sight_ray(&meshes, &ch, &tf, ttf, tch);
            if !target_in_los(&coll, head, to, aim) {
                // `ControllerMonster::CanMove` gates the search (PORT: "not rooted" and the controller class).
                let spot = if rooted.contains(e) || !ai.class.can_move() {
                    None
                } else {
                    los_spot(
                        &coll,
                        &nav,
                        &mut scratch,
                        tf.translation,
                        to,
                        range,
                        ch.center().y,
                    )
                };
                match spot {
                    Some(spot) => {
                        debug!(
                            "monster ",
                            e, ": ", skill, " needs sight of its target, moving"
                        );
                        ai.reposition = Some(spot);
                    }
                    // No such spot: a monster with a leader enters "Return", else "RepositionForAttack" with
                    // zeroed state data, which idles and ends in "Return": the monster gives up the fight and
                    // finds its enemy again at a later `FindEnemyUpdate`.
                    None => {
                        debug!(
                            "monster ",
                            e, ": ", skill, " has no spot that sees its target, returning"
                        );
                        ai.give_up = true;
                    }
                }
                continue;
            }
        }
        if let Pick::Special(i) = pick {
            ms.rearm_special(i);
        }
        ms.used(&profiles, &data, &cb, skill, li);
        ms.chain_pending = ms.kit.chain.is_some_and(|c| c.0 == skill);
        ms.pick = None;
        // `ResetSwingTimer` as the attack starts.
        cb.cooldown = ai.swing_pause.0
            + gd_game_core::rng::f32() * (ai.swing_pause.1 - ai.swing_pause.0).max(0.0);
        // `LeadTarget` (a ranged weapon's projectile leads for every skill).
        let mut point = to;
        if crate::lead::roll(&ai.lead, mode.0.difficulty)
            && let Some(rec) = data.db.get_sym(skill)
        {
            let path_target = target.and_then(|t| {
                paths
                    .get(t)
                    .ok()
                    .and_then(|p| p.points.last().copied())
                    .or_else(|| pets.get(t).ok().and_then(|p| p.path_target()))
            });
            let vel = crate::lead::velocity(to, path_target, tch);
            let led = match ranged {
                Some(rw) => crate::lead::aim_projectile(
                    &data,
                    rw.projectile,
                    tf.translation,
                    (to, vel),
                    crate::lead::delay(&data, &ch),
                    range.max(rw.reach),
                ),
                None => crate::lead::aim(
                    &data,
                    rec,
                    li,
                    tf.translation,
                    (to, vel),
                    crate::lead::delay(&data, &ch),
                    range,
                ),
            };
            if let Some(p) = led {
                debug!("monster ", e, ": ", skill, " leads its target to ", p);
                point = p;
                if ranged.is_some() {
                    commands.entity(e).try_put(crate::casting::AimPoint(p));
                }
            }
        }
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
            target,
        );
    }
}

/// `Skill::GetRequiresLOS` (per class): the chain classes, and `Skill_AttackProjectileBurst` / `Skill_GiveBonus`
/// for a non-player owner.
pub(crate) fn requires_los(data: &GameData, skill: Sym) -> bool {
    data.db
        .get_sym(skill)
        .is_some_and(|r| class_requires_los(r.class))
}

fn class_requires_los(class: &str) -> bool {
    matches!(
        class,
        "Skill_AttackChain"
            | "Skill_AttackProjectileChain"
            | "Skill_AttackRadiusLightning"
            | "Skill_AttackRadiusLightningSpawnPet"
            | "Skill_AttackProjectileBurst"
            | "Skill_GiveBonus"
    )
}

/// `GetCenterOfMass`, in the entity's frame: a player's is (0, `actorHeight` × scale × ½, 0); any other actor's
/// is the centre of its mesh's bounding box, unscaled (`Actor::GetCenterOfMass`). No bounding box: the origin.
pub fn center_of_mass(
    is_player: bool,
    actor_height: f32,
    scale: f32,
    body: &gd_formats::msh::Mesh,
) -> Vec3 {
    if is_player {
        return Vec3::Y * (actor_height * scale * 0.5);
    }
    body.bounding_box.map_or(Vec3::ZERO, |(min, max)| {
        (Vec3::from(min) + Vec3::from(max)) * 0.5
    })
}

/// The ray of `Skill::IsTargetInLOS(character, id)`: from `ch`'s `HeadEffect` attach point (PORT: 1.6 m above
/// its feet without one) to the target's centre of mass in the world.
pub(crate) fn sight_ray(
    meshes: &Assets<Msh>,
    ch: &Character,
    tf: &Transform,
    ttf: &Transform,
    tch: Option<&Character>,
) -> (Vec3, Vec3) {
    let head = gd_game_core::casting::attach_point_bind(ch.mesh(meshes), "HeadEffect")
        .map_or(tf.translation + Vec3::Y * 1.6, |l| tf.transform_point(l));
    (
        head,
        ttf.translation + ttf.rotation * tch.map_or(Vec3::ZERO, |c| c.center()),
    )
}

/// `UseSkill`'s test: `IsTargetInLOS(character, id)` to the target's centre of mass (`aim`) or
/// `IsTargetInLOS(character, position)` to its coordinates (`target`) is clear.
pub(crate) fn target_in_los(
    coll: &crate::collision::WorldCollision,
    head: Vec3,
    target: Vec3,
    aim: Vec3,
) -> bool {
    coll.los_clear(head, aim) || coll.los_clear(head, target)
}

/// The search of `UseSkill`: starting at a random one of the angles 0, 36 … 180 degrees, up to 5 tries (each 36
/// degrees further, wrapping to 0 past 180): the spot at distance min(range, current distance) from the target
/// along its direction to the monster turned by that angle (x' = x·sin − z·cos, z' = x·cos + z·sin), on the
/// floor and raised by the monster's centre of mass, qualifies when the `IsTargetInLOS(position, position)` ray
/// from it to the target is clear and the monster can reach it.
pub(crate) fn los_spot(
    coll: &crate::collision::WorldCollision,
    nav: &Nav,
    scratch: &mut gd_sim::nav::PathScratch,
    me: Vec3,
    target: Vec3,
    range: f32,
    center_y: f32,
) -> Option<Vec3> {
    let to = (me - target).with_y(0.0);
    let dist = to.length();
    let dir = to.normalize_or_zero();
    let r = dist.min(range);
    let mut a = gd_game_core::rng::u32(0..=5) as f32 * 0.628_318_55;
    for _ in 0..5 {
        let (s, c) = a.sin_cos();
        let mut spot = target + Vec3::new(dir.x * s - dir.z * c, 0.0, dir.x * c + dir.z * s) * r;
        if let Some(g) = nav.0.ground([spot.x, target.y + 0.5, spot.z]) {
            spot.y = g;
        }
        if coll.los_clear(spot + Vec3::Y * center_y, target)
            && nav.0.can_reach(
                scratch,
                me.to_array(),
                spot.to_array(),
                crate::nav::PATH_BUDGET,
            )
        {
            return Some(spot);
        }
        a += 0.628_318_55;
        if a > core::f32::consts::PI {
            a = 0.0;
        }
    }
    None
}

/// A skill used on an ally (`UseSkillOnAlly`): it lands when the caster's cast goes off.
#[derive(Clone, Copy)]
pub(crate) struct AllyCast {
    pub(crate) caster: Entity,
    pub(crate) target: Entity,
    pub(crate) skill: Sym,
    pub(crate) level_index: usize,
    /// A buff-other's (buff record, seconds); `None` for a heal.
    pub(crate) buff: Option<(Sym, f32)>,
}
anvil_ecs::components!(AllyCast);

/// Starts an ally cast; without an animation it lands at once (returned).
pub(crate) fn cast_on_ally(
    commands: &mut Commands,
    data: &GameData,
    caster: Entity,
    ch: &mut Character,
    cast: AllyCast,
) -> Option<AllyCast> {
    let rec = data.db.get_sym(cast.skill)?;
    if ch.start_cast(
        &gd_sim::skills::skill_class(rec),
        rec.str("skillSpecialAnimationName"),
    ) {
        commands.entity(caster).try_put(cast);
        None
    } else {
        Some(cast)
    }
}

/// `TryToHealAlly` every `healSkillDelay` seconds.
fn heal_allies(
    profiles: Res<Profiles>,
    time: Res<Time>,
    data: Res<GameData>,
    mut commands: Commands,
    mut q: Query<
        (
            Entity,
            &Transform,
            &Combatant,
            Option<&mut MonsterSkills>,
            &MonsterAi,
            &mut Character,
        ),
        (Without<Dead>, Without<Casting>, Without<AllyCast>),
    >,
    leaders: Query<&Combatant, Without<Dead>>,
    mut land: MessageWriter<AllyLanded>,
    mut snapshot: Local<
        Vec<(
            Entity,
            Vec3,
            f32,
            Option<gd_game_core::monsters::FactionPack>,
        )>,
    >,
) {
    let dt = time.delta_secs();
    let mut due = false;
    for (_, _, _, ms, _, ch) in q.iter_mut() {
        let Some(mut ms) = ms else { continue };
        let Some(h) = ms.kit.heal else { continue };
        if h.2 <= 0.0 {
            continue;
        }
        if ms.heal_timer > 0.0 {
            ms.heal_timer -= dt;
        }
        if ms.heal_timer <= 0.0
            && !matches!(
                ch.state,
                CharState::Attack | CharState::Cast | CharState::Death
            )
        {
            due = true;
        }
    }
    if !due {
        return;
    }
    let pct_of = |c: &Combatant| c.life.max(0.0) / profiles[c.profile].sheet.life.max(1.0) * 100.0;
    snapshot.clear();
    snapshot.extend(
        q.iter()
            .map(|(e, t, c, _, ai, _)| (e, t.translation, pct_of(c), ai.faction)),
    );
    for (e, tf, _, ms, ai, mut ch) in &mut q {
        let Some(mut ms) = ms else { continue };
        let (pct, leader_pct) = (ms.kit.heal_pct, ms.kit.heal_leader_pct);
        let Some(h) = ms.kit.heal else { continue };
        if h.2 <= 0.0
            || ms.heal_timer > 0.0
            || matches!(
                ch.state,
                CharState::Attack | CharState::Cast | CharState::Death
            )
        {
            continue;
        }
        ms.heal_timer = h.2;
        let leader = ai
            .patrol
            .leader
            .filter(|l| leaders.get(*l).is_ok_and(|c| pct_of(c) < leader_pct));
        let target = leader.or_else(|| {
            let me = tf.translation;
            let reach = if ai.view > 0.0 { ai.view } else { 15.0 };
            snapshot
                .iter()
                .filter(|(o, p, l, pack)| {
                    *o != e
                        && *l < pct
                        && p.distance(me) <= reach
                        && (ai.view_y() <= 0.0 || (p.y - me.y).abs() <= ai.view_y())
                        && match (&ai.faction, pack) {
                            (Some(a), Some(b)) => a.is_friend(b),
                            _ => true,
                        }
                })
                .min_by(|a, b| a.2.total_cmp(&b.2))
                .map(|a| a.0)
        });
        if let Some(t) = target {
            let cast = AllyCast {
                caster: e,
                target: t,
                skill: h.0,
                level_index: h.1,
                buff: None,
            };
            if let Some(c) = cast_on_ally(&mut commands, &data, e, &mut ch, cast) {
                land.write(AllyLanded(c));
            }
        }
    }
}

/// The caster a [`buff_ally_candidate`] test is for.
pub(crate) struct BuffSphere<'a> {
    pub side: &'a crate::combat::Side,
    pub at: Vec3,
    pub view: f32,
    pub view_y: f32,
}

/// `ControllerMonster::GetCharactersInSphere` with both flags false, for `ChooseBestAllyToBuff`: in the
/// caster's `ViewDistance` sphere, within `MaxYViewDistance` in height when set, a friend of the caster and
/// [`buff_candidate_by_leader`].
pub(crate) fn buff_ally_candidate(
    sphere: &BuffSphere,
    at: Vec3,
    other: crate::combat::SideRef,
    by_leader: bool,
) -> bool {
    by_leader
        && !sphere.side.foe(other)
        && at.distance(sphere.at) <= sphere.view
        && (sphere.view_y == 0.0 || (at.y - sphere.at.y).abs() <= sphere.view_y)
}

/// `GetCharactersInSphere`'s leader test: a character without a leader (`GetLeader` 0) or a quest pet
/// (`IsQuestPet`). A pet is always led.
pub(crate) fn buff_candidate_by_leader(
    ai: Option<&MonsterAi>,
    pet: Option<&crate::pets::Pet>,
) -> bool {
    match pet {
        Some(p) => p.quest,
        None => ai.is_none_or(|ai| ai.patrol.leader.is_none()),
    }
}

/// The characters a buff-other may pick.
type AllyQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Transform,
        &'static Combatant,
        crate::combat::SideData,
        Option<&'static MonsterSkills>,
        Option<&'static gd_game_core::skill_buffs::ReceivedBuffs>,
        Option<&'static gd_game_core::player::Loadout>,
        Option<&'static crate::pets::Pet>,
    ),
    (Without<Dead>, Without<gd_game_core::world::Breakable>),
>;

/// A [`buff_allies`] candidate; its running buffs are `on` of the shared list.
struct BuffAlly {
    e: Entity,
    at: Vec3,
    life: f32,
    frac: f32,
    on: core::ops::Range<usize>,
    side: crate::combat::Side,
    by_leader: bool,
}

/// Buff-other skills on allies (`BuffAllyBehavior`): the player and pets are candidates too, busy monsters as
/// well.
fn buff_allies(
    profiles: Res<Profiles>,
    data: Res<GameData>,
    mut commands: Commands,
    mut set: ParamSet<(
        AllyQuery,
        Query<
            (
                Entity,
                &Transform,
                &MonsterAi,
                Has<crate::combat::Allied>,
                &Combatant,
                &mut Character,
                &mut MonsterSkills,
            ),
            (Without<Dead>, Without<Casting>, Without<AllyCast>),
        >,
    )>,
    mut land: MessageWriter<AllyLanded>,
    mut scratch: Local<(Vec<BuffAlly>, Vec<Sym>)>,
) {
    let due = set.p1().iter().any(|(.., ch, ms)| {
        (ms.ally_poll || ms.ally_on_found)
            && !matches!(
                ch.state,
                CharState::Attack | CharState::Cast | CharState::Death
            )
    });
    if !due {
        return;
    }
    let (snapshot, on_all) = &mut *scratch;
    snapshot.clear();
    on_all.clear();
    for (e, t, c, sd, ms, received, loadout, pet) in set.p0().iter() {
        // `Character::IsSkillBuffActive`.
        let start = on_all.len();
        on_all.extend(ms.iter().flat_map(|m| m.buffs.list.iter().map(|b| b.0)));
        on_all.extend(
            loadout
                .iter()
                .flat_map(|l| l.buffs.list.iter().map(|b| b.0)),
        );
        on_all.extend(pet.iter().flat_map(|p| p.buffs().iter().map(|b| b.0)));
        on_all.extend(received.iter().flat_map(|a| a.list.iter().map(|b| b.buff)));
        snapshot.push(BuffAlly {
            e,
            at: t.translation,
            life: c.life,
            frac: c.life / profiles[c.profile].sheet.life.max(1.0),
            on: start..on_all.len(),
            side: side_of(&sd),
            by_leader: buff_candidate_by_leader(sd.0, pet),
        });
    }
    let (snapshot, on_all) = (&*snapshot, &*on_all);
    for (e, tf, ai, allied, cb, mut ch, mut ms) in &mut set.p1() {
        if !(ms.ally_poll || ms.ally_on_found)
            || matches!(
                ch.state,
                CharState::Attack | CharState::Cast | CharState::Death
            )
        {
            continue;
        }
        ms.ally_poll = false;
        ms.ally_on_found = false;
        let Some((skill, li, inner, secs)) = ms.kit.buff_other.filter(|b| ms.ready(b.0)) else {
            continue;
        };
        // `FactionManager::IsFriend`: two monsters by their packs (one without a pack is everyone's friend);
        // PORT: the player's side by the `Allied` mark.
        let side = crate::combat::Side::Monster {
            pack: ai.faction,
            allied,
        };
        let sphere = BuffSphere {
            side: &side,
            at: tf.translation,
            view: if ai.view > 0.0 { ai.view } else { 15.0 },
            view_y: ai.view_y,
        };
        // `ChooseBestAllyToBuff`.
        let cands = snapshot.iter().filter(|a| {
            a.e != e
                && buff_ally_candidate(&sphere, a.at, a.side.as_ref(), a.by_leader)
                && !on_all[a.on.start..a.on.end].contains(&inner)
        });
        let pick = match ms.kit.buff_targeting {
            0 => cands.min_by(|a, b| {
                a.at.distance(tf.translation)
                    .total_cmp(&b.at.distance(tf.translation))
            }),
            2 => cands.min_by(|a, b| a.frac.total_cmp(&b.frac)),
            _ => cands.max_by(|a, b| a.life.total_cmp(&b.life)),
        };
        let Some(t) = pick.map(|a| a.e) else { continue };
        ms.used(&profiles, &data, cb, skill, li);
        debug!(
            "monster buff ",
            gd_game_core::leaf(inner.as_str()),
            " on ",
            t
        );
        let cast = AllyCast {
            caster: e,
            target: t,
            skill,
            level_index: li,
            buff: Some((inner, secs)),
        };
        if let Some(c) = cast_on_ally(&mut commands, &data, e, &mut ch, cast) {
            land.write(AllyLanded(c));
        }
    }
}

/// An ally cast that lands this frame.
pub(crate) struct AllyLanded(pub(crate) AllyCast);
anvil_ecs::messages!(AllyLanded);

/// Ally casts land, monsters' and pets' alike. A buff-other lands on its target for its duration; a
/// `Skill_BuffRadius` goes off on the caster instead ([`crate::auras::Activated`]), reaching the target with its
/// other allies.
#[inline(never)]
fn ally_casts_land(
    mut commands: Commands,
    data: Res<GameData>,
    mut now: MessageReader<AllyLanded>,
    mut targets: Query<
        (
            &Transform,
            &mut Combatant,
            Option<&mut MonsterSkills>,
            Option<&mut crate::pets::Pet>,
            Option<&mut gd_game_core::player::Loadout>,
        ),
        Without<Dead>,
    >,
    mut activated: MessageWriter<crate::auras::Activated>,
    mut landed: Local<Vec<AllyCast>>,
) {
    // The same landing twice this frame (a hit and the `End` together) lands once.
    landed.clear();
    for l in now.read() {
        if !landed
            .iter()
            .any(|c| c.target == l.0.target && c.skill == l.0.skill)
        {
            landed.push(l.0);
        }
    }
    for &c in landed.iter() {
        let radius = data
            .db
            .get_sym(c.skill)
            .is_some_and(|r| r.class == "Skill_BuffRadius");
        if radius {
            // `Skill_BuffRadius::ActivateNow` on the caster: the first pass now, and a lasting one runs as the
            // caster's timed buff.
            activated.write(crate::auras::Activated {
                caster: c.caster,
                skill: c.skill,
                level_index: c.level_index,
                mods: &[],
            });
            let secs = c.buff.as_ref().map_or(0.0, |b| b.1);
            if secs > 0.0
                && let Ok((_, _, Some(mut ms), _, _)) = targets.get_mut(c.caster)
            {
                debug!(
                    "ally buff ",
                    gd_game_core::leaf(c.skill.as_str()),
                    " on ",
                    c.caster
                );
                ms.add_buff(c.skill, c.level_index, secs);
            }
            continue;
        }
        let on = c.target;
        let Ok((ttf, _, ms, pet, loadout)) = targets.get_mut(on) else {
            continue;
        };
        match c.buff {
            Some((name, secs)) => {
                debug!("ally buff ", gd_game_core::leaf(name.as_str()), " on ", on);
                // `Skill_BuffOther::TargetResult`: the buff, then the profile's bonus.
                if let Some(brec) = data.db.get_sym(name) {
                    crate::casting::Bonus::of_record(data.db, brec, c.level_index, &[])
                        .queue(&mut commands, on);
                }
                if let Some(mut ms) = ms {
                    ms.add_buff(name, c.level_index, secs);
                } else if let Some(mut pet) = pet {
                    pet.add_buff(name, c.level_index, secs);
                } else if let Some(mut loadout) = loadout {
                    loadout.buffs.add(name, c.level_index, secs);
                    commands
                        .entity(on)
                        .try_put(gd_game_core::player::ProfileDirty);
                }
            }
            None => {
                let Some(rec) = data.db.get_sym(c.skill) else {
                    continue;
                };
                // `Skill_GiveBonus` → `CharacterBio::TakeBonus`.
                crate::casting::Bonus::of_record(data.db, rec, c.level_index, &[])
                    .queue(&mut commands, on);
                debug!(
                    "monster heal ",
                    gd_game_core::leaf(c.skill.as_str()),
                    " on ",
                    c.target
                );
                if let Some(fx) = gd_game_core::skill_fx::bonus_effect(rec) {
                    spawn_fx(
                        &mut commands,
                        &data,
                        fx,
                        Transform::from_translation(ttf.translation + Vec3::Y),
                    );
                }
            }
        }
    }
}

/// The ally casts whose clip reached its hit or `End` this frame land. Runs before [`choose_skills`]: a cast
/// started later this frame would make the previous clip's callbacks look stale.
fn ally_cast_callbacks(
    mut commands: Commands,
    mut events: MessageReader<AnimCallback>,
    casters: Query<(&AllyCast, &gd_game_core::character::Character)>,
    mut land: MessageWriter<AllyLanded>,
) {
    for ev in events.read() {
        if !matches!(
            ev.name,
            gd_formats::anm::Callback::RightHandHit
                | gd_formats::anm::Callback::LeftHandHit
                | gd_formats::anm::Callback::End
        ) {
            continue;
        }
        let Ok((c, ch)) = casters.get(ev.entity) else {
            continue;
        };
        if !ch.callbacks_after_cast() {
            continue;
        }
        commands.entity(ev.entity).try_strip::<AllyCast>();
        land.write(AllyLanded(*c));
    }
}

/// `StartDyingSkill`: the dying skill goes off where the monster died.
pub fn dying_skills(
    mut procs: MessageWriter<gd_game_core::casting::ProcCast>,
    q: Query<(Entity, &Transform, &MonsterSkills), Added<Dead>>,
) {
    for (e, tf, ms) in &q {
        if let Some((skill, li, kind)) = ms.kit.dying {
            debug!("monster ", e, " dying skill ", skill);
            procs.write(gd_game_core::casting::ProcCast {
                left_hand: false,
                caster: e,
                cast: Casting {
                    skill,
                    level_index: li,
                    kind,
                    point: tf.translation,
                    target: None,
                    hostile: true,
                    parent: None,
                },
            });
        }
    }
}

/// `Skill_MonsterGenerator::Update`: while the owner is alive and no spawn is pending, a timer (0 at first)
/// counts down; at 0 it tops the owner's live spawns of this skill up by `petBurstSpawn`, at most to `petLimit`
/// (both per level), then re-arms with `petPeriod`. Not gated on combat.
pub fn generators(
    time: Res<Time>,
    mut q: Query<(Entity, &Transform, &mut MonsterSkills), Without<Dead>>,
    data: Res<GameData>,
    mut pets: MessageWriter<SpawnPet>,
) {
    let dt = time.delta_secs();
    for (e, tf, mut ms) in &mut q {
        for (skill, li, timer) in ms.generators.iter_mut() {
            *timer -= dt;
            if *timer > 0.0 {
                continue;
            }
            *timer = data
                .db
                .get_sym(*skill)
                .map_or(10.0, |r| level_f(r, "petPeriod", *li));
            pets.write(SpawnPet {
                owner: e,
                skill: *skill,
                level_index: *li,
                point: tf.translation,
                target: None,
            });
        }
    }
}

/// Buffs and auras change a monster's profile: rebuilt from its record with them added, keeping the life
/// fraction.
pub(crate) fn rebuild_profiles(
    mut profiles: ResMut<Profiles>,
    data: Res<GameData>,
    rules: Res<CombatRules>,
    areas: Res<crate::challenge_areas::ChallengeAreas>,
    mut built: Local<anvil_platform::sync::PerThread<Vec<(Entity, gd_sim::actor::Profile)>>>,
    mut q: Query<(
        Entity,
        &Monster,
        &mut MonsterSkills,
        &mut Combatant,
        Option<&gd_game_core::monsters::Worn>,
        Option<&mut gd_game_core::skill_buffs::ReceivedBuffs>,
        Option<&crate::challenge_areas::AreaRules>,
        Has<gd_game_core::monsters::InEndlessDungeon>,
    )>,
) {
    // Each monster's rebuild reads only shared records / rules and writes its own components; the new profiles
    // go into a per-thread buffer, then into the table.
    let base = &rules.0;
    let sink = &*built;
    q.par_iter_mut()
        .for_each(|(e, m, mut ms, _, worn, mut auras, area, in_dungeon)| {
            let rules = area.map_or(base, |a| areas.rules_of(*a));
            // Read before taking: taking through `DerefMut` would flag `ReceivedBuffs` / `MonsterSkills` changed
            // for every monster every frame.
            let received = auras.as_ref().is_some_and(|a| a.changed)
                && auras.as_mut().is_some_and(|a| a.take_changed());
            if !ms.dirty && !received {
                return;
            }
            ms.dirty = false;
            let mut extra = Vec::new();
            for (s, li) in ms
                .auras
                .iter()
                .copied()
                .chain(ms.buffs.list.iter().map(|b| (b.0, b.1)))
                .chain(ms.form)
            {
                let Some(r) = data.db.get_sym(s) else {
                    continue;
                };
                if r.class == "Skill_BuffRadius" {
                    continue;
                }
                let r = gd_sim::skills::profile_name(r)
                    .and_then(|b| data.db.get(b))
                    .unwrap_or(r);
                extra.push((r, li));
            }
            let received_recs = auras
                .as_ref()
                .map(|a| a.stat_records(data.db))
                .unwrap_or_default();
            extra.extend(received_recs.iter().map(|(r, li)| (&**r, *li)));
            let worn = worn.map_or(&[][..], |w| &w.resolved[..]);
            let Some(p) = gd_sim::actor::monster_full(
                data.db,
                rules,
                m.record,
                m.level,
                gd_sim::actor::Side::Monster,
                in_dungeon,
                &extra,
                worn,
            ) else {
                return;
            };
            sink.scope(|v| v.push((e, p)));
        });
    for v in built.iter_mut() {
        for (e, p) in v.drain(..) {
            let Ok((_, _, _, mut cb, ..)) = q.get_mut(e) else {
                continue;
            };
            let life = profiles[cb.profile].sheet.life;
            let frac = if life > 0.0 { cb.life / life } else { 1.0 };
            cb.life = p.sheet.life * frac;
            profiles.replace(&mut cb.profile, p);
        }
    }
}

pub struct Minion {
    pub owner: Entity,
    pub summon: Sym,
    spawned_at: f32,
    /// Seconds left to live (`Monster::SetLifetime`, `spawnObjectsTimeToLive`); None = forever.
    pub time_to_live: Option<f32>,
    /// `overkillOnDismiss` (`Character::GetDismissBehavior`): its `KillMe` on expiry and on the pet limit gibs.
    pub overkill_on_dismiss: bool,
}
anvil_ecs::components!(Minion);

/// Monster summons: each one's record from `gd_sim::skills::spawn_object` at the owner's level, on the owner's
/// side and sharing its anger; `petLimit` per owner and skill, oldest first.
fn spawn_minions(
    mut profiles: ResMut<Profiles>,
    mut commands: Commands,
    mut events: MessageReader<SpawnPet>,
    rules: Res<CombatRules>,
    mut owners: Query<(
        &mut Transform,
        &Monster,
        &MonsterAi,
        Option<&mut crate::movement::MovePath>,
        Option<&mut Character>,
    )>,
    minions: Query<(Entity, &Minion), Without<Dead>>,
    flagged: Query<(), With<gd_game_core::monsters::InEndlessDungeon>>,
    others: Query<(&Transform, Option<&crate::pets::Pet>), (Without<Monster>, Without<Dead>)>,
    combatants: Query<&Combatant>,
    nav: Res<Nav>,
    time: Res<Time>,
    mut assets: crate::creature::Spawner,
    mut scratch: Local<(
        Vec<(Entity, Entity, Sym, f32)>,
        Vec<Entity>,
        Vec<(Entity, f32)>,
    )>,
) {
    // This run's spawns and dismissals: the queries see neither until the commands apply, so a second event for
    // the same skill this frame counts them here against `petLimit`. `mine`: the summons of the event's skill,
    // oldest first.
    let (fresh, culled, mine) = &mut *scratch;
    fresh.clear();
    culled.clear();
    for ev in events.read() {
        let Ok((otf, owner, oai, ..)) = owners.get(ev.owner) else {
            continue;
        };
        let (otf, level, slot) = (*otf, owner.level, owner.slot.0);
        let owner_record = owner.record;
        let owner_radius = combatants.get(ev.owner).map_or(0.5, |c| c.radius);
        let owner_aggro = oai.aggro;
        // `Monster::InitialUpdate`: the summon appears in the owner's region.
        let in_dungeon = flagged.contains(ev.owner);
        let db = assets.data.db;
        let Some(rec) = db.get_sym(ev.skill) else {
            continue;
        };
        // The level's `spawnObjects`: the pet object the placement measures; each summon picks its own record
        // below.
        let Some(base_name) = rec
            .strs_iter("spawnObjects")
            .nth(ev.level_index)
            .or_else(|| rec.strs_iter("spawnObjects").last())
        else {
            continue;
        };
        // Casts spawn `petBurstSpawn` up to the limit but at least one (`Skill_SpawnPet::ActivateNow`), then the
        // oldest beyond `petLimit` die (`Skill_TargetedSpawnPet::SpawnPet`); generators only top up.
        let limit = level_f(rec, "petLimit", ev.level_index).max(0.0) as usize;
        let burst = level_f(rec, "petBurstSpawn", ev.level_index).max(0.0) as usize;
        let generator = rec.class == "Skill_MonsterGenerator";
        let ttl = crate::pets::spawn_time_to_live(assets.data.db, rec, ev.level_index, &[]);
        mine.clear();
        mine.extend(
            minions
                .iter()
                .filter(|(e, m)| m.owner == ev.owner && m.summon == ev.skill && !culled.contains(e))
                .map(|(e, m)| (e, m.spawned_at))
                .chain(
                    fresh
                        .iter()
                        .filter(|f| f.0 == ev.owner && f.2 == ev.skill && !culled.contains(&f.1))
                        .map(|f| (f.1, f.3)),
                ),
        );
        mine.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mirage = rec.class == MIRAGE;
        let db = &assets.data.db;
        let pet = db.get(base_name);
        // The spots: a `Skill_TargetedSpawnPet` packs all `petBurstSpawn` around its target / point, the hit
        // spawners around what their attack hit, a generator tops up around the caster clear of its footprint,
        // the `Skill_SpawnPet` classes fill the set around the caster (its own spot first).
        let target = ev
            .target
            .and_then(|t| match owners.get(t) {
                Ok((tf, m, ..)) => Some((tf.translation, db.get_sym(m.record))),
                Err(_) => others
                    .get(t)
                    .ok()
                    .map(|(tf, p)| (tf.translation, p.and_then(|p| db.get_sym(p.record)))),
            })
            .map(|(p, r)| (p, gd_game_core::pets::placement::extents(r)));
        let mut spots: Vec<Vec3> = if rec.class == "Skill_TargetedSpawnPet" {
            crate::pets::placement::targeted_spots(
                db,
                &nav,
                rec,
                level_f(rec, "petBurstSpawn", ev.level_index),
                pet,
                &crate::pets::placement::Aim {
                    caster: otf.translation,
                    point: ev.point,
                    target,
                },
            )
        } else if crate::pets::placement::spawns_on_hit(rec.class) {
            crate::pets::placement::hit_spots(
                db,
                &nav,
                rec,
                level_f(rec, "petBurstSpawn", ev.level_index),
                pet,
                ev.point,
                target,
            )
        } else if generator {
            let n = burst.min(limit.saturating_sub(mine.len())) as u32;
            crate::pets::placement::generator_spots(
                &nav,
                otf.translation,
                owner_radius,
                gd_game_core::pets::placement::pet_extents(pet),
                n,
            )
        } else {
            let n = gd_game_core::pets::placement::spawn_pet_count(
                rec.class,
                limit as u32,
                mine.len() as u32,
                burst as u32,
            );
            let caster = gd_game_core::pets::placement::extents(db.get_sym(owner_record));
            let radii = crate::pets::placement::spawn_pet_radii(rec.class, caster, pet);
            let mut set = if n == 0 {
                Vec::new()
            } else {
                crate::pets::placement::spawn_pet_set(&nav, otf.translation, radii, n)
            };
            // Base `GetNewCasterCoords`: the first point (the caster's) is dropped.
            if !mirage && !set.is_empty() {
                set.remove(0);
            }
            set
        };
        // `Skill_AktaiosMirage::GetNewCasterCoords`: the caster takes a random spot of the set (its own
        // included), the copies the rest; the draw past the end keeps it in place.
        if mirage {
            let m = spots.len() as i32;
            let i = gd_game_core::rng::i32(0..=m);
            if m > 1 && i < m {
                let to = spots.remove(i as usize);
                if let Ok((mut tf, _, _, path, ch)) = owners.get_mut(ev.owner) {
                    tf.translation = to;
                    if let Some(mut p) = path {
                        p.points.clear();
                    }
                    // `SetCasterCoords`: animation type 19 on the caster.
                    if let Some(mut ch) = ch {
                        ch.play_scripted(gd_sim::anim::AnimType::Spawn);
                    }
                }
                debug!(
                    "mirage ",
                    ev.owner, ": the caster goes to spot ", i, " of ", m
                );
            }
        }
        for at in spots {
            // `SpawnPet` per point (a monster's skills have no modifiers, so no `modSpawnObjects`
            // overrides and no `petChanges`).
            let rec_name = gd_sim::skills::spawn_object(
                assets.data.db,
                rec,
                ev.level_index,
                &[],
                &[],
                &[],
                |n| gd_game_core::rng::u32(0..n),
            )
            .unwrap_or(base_name);
            // `KillExtraPets`: the oldest beyond the limit die through `KillMe(overkillOnDismiss)`.
            while !generator && limit > 0 && mine.len() >= limit {
                let (old, _) = mine.remove(0);
                culled.push(old);
                let overkill = minions.get(old).is_ok_and(|(_, m)| m.overkill_on_dismiss);
                dismiss(&mut commands, old, overkill);
            }
            let rec_sym = Sym::new(rec_name);
            let Some(profile) = gd_sim::actor::monster_full(
                assets.data.db,
                &rules.0,
                rec_sym,
                level,
                gd_sim::actor::Side::Monster,
                in_dungeon,
                &[],
                &[],
            ) else {
                break;
            };
            let rot = if generator {
                Quat::from_rotation_y(gd_game_core::rng::f32() * core::f32::consts::TAU)
            } else {
                otf.rotation
            };
            let tf = Transform::from_translation(at).with_rotation(rot);
            let Some(e) = crate::creature::spawn(
                &mut commands,
                &mut assets,
                tf,
                rec_name,
                gd_game_core::rng::u32(..),
            ) else {
                break;
            };
            let radius = gd_game_core::combat::get_radius(assets.data.db.get(rec_name), 0.5);
            let mut ai = MonsterAi::from_record(&assets.data, rec_name, tf.translation);
            // `Monster::TransferAnger`.
            ai.aggro = owner_aggro;
            // `Monster::JoinMe`: the owner leads.
            ai.patrol.join(ev.owner);
            // `Skill_SpawnPet::SpawnPet` / `Skill_MonsterGenerator::SkillSpawnObject`: every spawn plays its
            // Spawn animation.
            ai.enable_spawn_animation();
            commands.entity(e).insert((
                Monster {
                    record: rec_sym,
                    level,
                    slot: (slot, u32::MAX, usize::MAX),
                },
                profiles.combatant(profile, radius),
                ai,
                Minion {
                    owner: ev.owner,
                    summon: ev.skill,
                    spawned_at: time.elapsed_secs(),
                    time_to_live: ttl,
                    overkill_on_dismiss: assets
                        .data
                        .db
                        .get(rec_name)
                        .is_some_and(|r| r.bool("overkillOnDismiss")),
                },
            ));
            if in_dungeon {
                commands
                    .entity(e)
                    .put(gd_game_core::monsters::InEndlessDungeon);
            }
            mine.push((e, time.elapsed_secs()));
            fresh.push((ev.owner, e, ev.skill, time.elapsed_secs()));
            debug!("monster ", ev.owner, " summons ", rec_name);
        }
    }
}

/// Summon skills a monster cannot cast again while a summon of theirs lives: `Skill_AktaiosMirage::SetAvailability`,
/// and `Skill_TargetedSpawnPet::Update` for a `Monster` owner unless the record sets `ignorePetLimit` (which does
/// not touch the `petLimit` cull).
fn pen_gated(r: &gd_formats::arz::Record) -> bool {
    r.class == MIRAGE || (r.class == "Skill_TargetedSpawnPet" && !r.bool("ignorePetLimit"))
}

/// [`pen_gated`]: the skill is off while any summon of it lives.
fn mirage_availability(
    mut q: Query<(Entity, &mut MonsterSkills)>,
    minions: Query<&Minion, Without<Dead>>,
) {
    for (e, mut ms) in &mut q {
        if ms.kit.mirages.is_empty() {
            if !ms.unavailable.is_empty() {
                ms.unavailable.clear();
            }
            continue;
        }
        let kit = ms.kit;
        let live = |s: &&Sym| minions.iter().any(|m| m.owner == e && m.summon == **s);
        if !kit.mirages.iter().filter(live).eq(ms.unavailable.iter()) {
            ms.unavailable = kit.mirages.iter().filter(live).copied().collect();
        }
    }
}

/// Summons with a time to live die when it runs out (`ControllerMonster::Update` → `ControllerCombat::KillMe`
/// with `overkillOnDismiss`); the dying skill still goes off.
fn expire_minions(
    mut commands: Commands,
    time: Res<Time>,
    mut q: Query<(Entity, &mut Minion), Without<Dead>>,
) {
    let dt = time.delta_secs();
    for (e, mut m) in &mut q {
        let overkill = m.overkill_on_dismiss;
        let Some(left) = m.time_to_live.as_mut() else {
            continue;
        };
        *left -= dt;
        if *left <= 0.0 {
            dismiss(&mut commands, e, overkill);
        }
    }
}

/// A summon's `ControllerCombat::KillMe(overkillOnDismiss)`: an ordinary death, or an overkill (the gib death)
/// when the flag is set (inserted first: the death systems see it).
fn dismiss(commands: &mut Commands, e: Entity, overkill: bool) {
    if overkill {
        commands.entity(e).try_put(crate::combat::Overkill);
    }
    crate::combat::kill_me(commands, e);
}
