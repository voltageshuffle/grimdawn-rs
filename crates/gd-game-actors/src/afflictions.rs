//! Damage over time, debuffs and crowd control on characters, after `DurationDamageManager` (Game.dll):
//!
//! - DoTs (`AddDamage`): one entry per damage type and attacker, each a 100 ms timeline with its own tick clock,
//!   `dps × 0.1` per slot for the duration; the
//!   same source keeps the larger value, different sources stack (`gd_sim::combat::DotManager`). The
//!   source is the owning object + attribute (`DamageAttributeDur::AddDamageToAccumulator`): the attacker's own
//!   object id for its record's attributes (`Character::ContributeMiscOffensiveDamageAttributes`), a skill object's
//!   for a skill's (each character has its own), an item's; so two monsters of one record stack, and the attacker
//!   is mixed into the key here (`gd_sim::actor::Profile::dot_sources`, [`gd_sim::actor::dot_source_key`]). A pet
//!   bonus's carries the main player's id whichever pet attacks and is not mixed. PORT: a `PetPlayerScaling` pet's
//!   attack (the owner's profile) is mixed with the pet, not the owner.
//! - Debuffs (`AddFixedDamage`, slows, OA/DA/armor/resistance/damage reductions, fumble): per type every
//!   slot keeps the largest value (`GetFixedDamage`); not scaled by critical hits
//!   (`CombatAttributeDurFixedDamage`).
//! - Type 61 (`offensiveSlowDamageMult*`, `CombatAttributeDur_DamageMultiplier::Execute`): a fixed entry
//!   of value % and duration s; the active value is the largest (`AddFixedSlot`'s `fmaxf`), entries do
//!   not stack. Never scaled by the damage-taken multiplier (`ScaleDamage`'s `includeType61 = false`).
//!   It adds to the damage taken by every later hit (`gd_sim::actor::defender`) and lights the HUD's
//!   sundered overlay; the tick deals no damage.
//! - Crowd control (`CombatAttributeReflexDamage`): a re-application keeps `max(remaining, new)`
//!   (`AddFixedSlot`), never stacks. One involuntary effect at a time, by priority immobilize > petrify >
//!   freeze > trap > sleep > stun > knockdown > take-hit, then confusion > fear while none of those runs
//!   (`UpdateFxAndInfluence`). Stun, sleep, knockdown, freeze, petrify and immobilize stop all actions
//!   (freeze/petrify also stop the pose); trap stops movement only (`ControllerMonsterStateTrapped`
//!   still uses a skill). A knockdown lays the body down and throws it (`BeginKnockdown`,
//!   [`crate::ragdoll::KnockedDown`]). A take-hit (type 49, `Character::ExecuteTakeHit`) plays the
//!   flinch once (animation type 46, no stun); no stock record applies one.
//! - Sleep wake (`DurationDamageManager::BeginNewAttack`, at `TakeAttack`'s start): every attack style
//!   other than retaliation (3) / debuff (4) / reflection (6) removes the type-43 entries, a miss too.
//! - Fear / confusion: exerted through the controller only while no hard crowd control runs —
//!   `ControllerMonster::Confuse` (`WalkRandomly` 2 r..7 m from home; every `rand() % 2000 + 1000` ms a
//!   random attack at a point 2 r..5 m from home) and `ControllerMonster::ScareMe` (`PickRunToPoint`:
//!   `max(fleeDistance, 5)` m from the last attacker, ±1 m jitter, re-picked every 1–2 s and on the
//!   path's end). [`crate::combat::cc_states`] drives both for monsters. The player's controller
//!   ignores both. PORT: Pet-class pets keep their own AI.
//! - Speed debuffs (`TotalSpeed` + the specific one) scale the run/attack/cast animations:
//!   `Character::GetRunSpeed` / `GetAttackSpeed` / `GetSpellCastSpeed` multiply (1 - slow %) into the
//!   uncapped speed before the `Cap*Speed` clamp (floor `*SpeedCapMin` % of the base speed;
//!   `gd_sim::actor::SpeedCap`). The animation factor is the slowed capped speed / the unslowed one.
//! - Effects: `gameengine.dbr` `<type>DamageFxPak` character FX while active.
//! - DoT combat numbers (`DurationDamageManager::Update`): the main player's own DoT damage (not its
//!   pets') and the largest multiplier accumulate; every 1000 ms (per-character clock from spawn) the sum
//!   is sent when ≥ 1, then both zero ([`DotNumbers`] → `crate::floating`).
//! - Kill credit: every DoT entry (one per damage type and attacker, a reflected hit's attacker being the reflecting
//!   defender) keeps its attacker and its hit's skill. `DurationDamageManager::ExecuteDamage` sets the defender's
//!   attacker to the entry's before each `CombatManager::ApplyDamage` (types other than 21), in list order, so the
//!   DoT kill is the applier of the entry whose damage took the last life (`crate::combat::KillCredit`) and reports
//!   its skill (`ActivateOnEnemyDeathSecondarySkills`; the slot's first application's, the others of the slot
//!   entries are not passed on). Each entry's call registers its own damage (`GameEngine::RegisterDamage`).
//! - Life and mana leech (`offensiveSlowLifeLeach` / `offensiveSlowManaLeach`, types 20 / 21) are entries of the same
//!   list, so a re-application keeps the larger value per slot like any DoT. Type 20 damages the target through
//!   `ApplyDamage` and gives the attacker `min(entry damage, the target's life before)` when the call dealt
//!   something; type 21 skips `ApplyDamage` and gives `min(entry damage, the target's energy)` (the HUD lists
//!   neither).
//! - Racial pool: `TakeAttack` refills `CombatManager.racialBonusAbsoluteDefense` for every attack that reaches the
//!   defender (a miss too) and `ApplyDamage` soaks it from every damage, so the DoT ticks and direct damage after an
//!   attack drain what is left of it ([`Afflictions::receive`], [`absorb_damage`]).
//! - Stun sound: `UpdateFxAndInfluence` calls `End*` / `Begin*` only when the effect changes;
//!   `BeginStun` / `BeginSleep` → the controller's `Stunned` / `Sleep` state → `TakeStunAction` /
//!   `TakeSleepAction`, whose `Execute` on a living character plays `Character::PlayStunSound`
//!   (`crate::combat_sounds::StunSound`): once per entry into the state, not on a refresh. Trap and
//!   freeze play none. Every monster controller state does: `ControllerMonsterState::BeginStun` /
//!   `BeginSleep` (one template per controller class, no state overrides it) clear the temporary states and
//!   `SetState` `Stunned` / `Sleep`. The player's `ControllerPlayer::BeginStun` asks the current state;
//!   PORT: the player's `ControllerPlayerStateJumpToUseSkill` ignores the stun and sleep while its skill answers
//!   a boolean virtual (not traced), which the port does not model.
//! - Sickness (`Skill_BuffSelfSick`, the Burr witch brew): a `Skill_BuffSelfDuration` reading
//!   `stunDuration` / `stunPeriod` (s → whole ms) and `stunChance` (int, × 0.01); `ActivateNow` zeroes
//!   its timer; `Update` while active: timer -= frame ms, at ≤ 0 a `rand() / 32767 < chance` stuns a
//!   player holder (`ControllerAI::StunMe`) for `stunDuration`, timer = `stunPeriod` ([`Sickness`],
//!   [`sick_stuns`]). PORT: the stun is the afflictions' stun entry ([`Afflictions::hold`]).
//! - Icy look ([`Icy`], drawn by grimdawn `icy.rs`): `BeginFreeze` / `BeginPetrify` enable the
//!   `freezeDamageHandler` / `petrifyDamageHandler` (`SpecialCharHandler_IcyCharacter`), `EndFreeze` /
//!   `EndPetrify` disable it. `Start` plays `freezeSound` and gives the mesh and attached items the
//!   `icyEffectName` texture; `End` plays `shatterSound` when dead, else `thawSound`. On a death the look
//!   stays 250 ms (`Character.damageFxLinger`), then shatters ([`shatter_icy`]). The `iceCubeName` actor
//!   is never spawned (nothing fills `iceCubes`). `Disable` (the handler's end, at the death timer) plays
//!   `shatterSound` only for a dead character whose every death handler answers true to a boolean virtual
//!   (`DeathManager`'s handlers; [`crate::combat::DeleteBehavior::all_handlers_keep_body`]: the default,
//!   `PlayEffect` and `PlaySound` ones do, the dissolve (`Delete`, `Dissolve`, `DissolveOnCallback`), fade,
//!   spawn-actor and spawn-bones ones do not); otherwise it plays `thawSound`. PORT: spawn-actor
//!   (`chanceToSpawnOnDeath`) and spawn-bones handlers are not ported; the death timer counts from the first frame
//!   the port sees `Dead`.
//! - Death ([`clear_on_death`], `DurationDamageManager::ImDead`): both entry lists are emptied, the
//!   involuntary effect is zeroed without its `End*` call (the icy handler stays the 250 ms) and every
//!   damage effect stops. [`tick`] skips a character whose life is already 0 (a same-frame script kill
//!   has not marked it `Dead` yet).
use crate::combat::kill;
use crate::prelude::*;
use anvil_platform::collections::ArrayVec;
use gd_game_core::afflictions::{
    AfflictionStage, BUFF_SELF_SICK, DotNumbers, ICY_DEATH_MS, Icy, Sickness, icy_handler,
    icy_kind, sick_profile,
};
use gd_game_core::character::{CharState, Character};
use gd_game_core::combat::{Combatant, Dead};
use gd_game_core::data::GameData;
use gd_game_core::monsters::Monster;
use gd_game_core::monsters::ProxyStates;
use gd_game_core::player::Player;
use gd_sim::actor::{Debuffs, Hit, is_dot_damage};
use gd_sim::attributes::CombatType as T;
use gd_sim::combat::{AttackKind, DotManager};

pub struct AfflictionsPlugin;

impl Plugin for AfflictionsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<DotNumbers>().add_systems(
            Update,
            (
                add_afflictions,
                sick_stuns,
                tick.in_set(AfflictionStage::Tick),
                death_cleanup,
            )
                .chain()
                .after(gd_game_core::combat::CombatSet),
        );
        #[cfg(feature = "dev")]
        app.add_systems(
            Update,
            debuffs_hook
                .after(add_afflictions)
                .before(sick_stuns)
                .run_if(|h: Res<gd_game_core::hooks::Hooks>| h.gameplay.debuffs),
        );
    }
}

/// The dead's afflictions cleared, then the icy dead shattered.
fn death_cleanup(
    mut s: ParamSet<(
        (Commands, Query<(Entity, &mut Afflictions), Added<Dead>>),
        (
            Commands,
            Res<Time>,
            Res<GameData>,
            Query<(Entity, &mut Icy, &Transform, Option<&crate::combat::Corpse>), With<Dead>>,
            Local<f32>,
        ),
    )>,
) {
    let (a0, a1) = s.p0();
    clear_on_death(a0, a1);
    let (a0, a1, a2, a3, a4) = s.p1();
    shatter_icy(a0, a1, a2, a3, a4);
}

pub use crate::movement::{Rooted, Stunned};

#[derive(Default)]
pub struct Afflictions {
    dots: DotManager,
    /// (type, value, seconds left).
    fixed: Vec<(T, f32, f32)>,
    /// (type, seconds left).
    cc: Vec<(T, f32)>,
    /// `DurationDamageManager.involuntaryEffect`: the involuntary effect it last switched to.
    state: Option<T>,
    /// The damage fx attached, one per type, only types of [`Afflictions::active_types`] (at most 10).
    fx: ArrayVec<(T, Entity), 10>,
    /// `CombatManager.racialBonusAbsoluteDefense`: what is left of the pool the last attack set.
    racial_pool: f32,
    /// `DurationDamageManager.textClock` / `.textDamage` / `.textMultiplier`.
    text: (i32, f32, f32),
    /// Damage without an attacker (`CombatManager::ApplyDamage`, no resistances), taken at the next
    /// [`tick`] through the DoT filters: (type, amount).
    direct: Vec<(T, f32)>,
}
anvil_ecs::components!(Afflictions);

impl Afflictions {
    /// `CombatManager::ApplyDamage` with no attacker.
    pub fn apply_damage(&mut self, ty: T, amount: f32) {
        self.direct.push((ty, amount));
    }
}

/// `SoundPak::Play3D` of the icy handler's `field`.
fn icy_sound(commands: &mut Commands, data: &GameData, petrify: bool, field: &str, at: Vec3) {
    if let Some(pak) = icy_handler(data, petrify).and_then(|r| r.str(field)) {
        commands.write_message(gd_game_core::visuals::PlaySound { pak, at: Some(at) });
    }
}

fn clear_on_death(mut commands: Commands, mut q: Query<(Entity, &mut Afflictions), Added<Dead>>) {
    for (e, mut a) in &mut q {
        for fx in a.died() {
            commands.entity(fx).try_despawn();
        }
        commands
            .entity(e)
            .try_remove::<(Stunned, Rooted, crate::ragdoll::KnockedDown)>();
    }
}

/// A dead character's icy look shatters [`ICY_DEATH_MS`] after the death.
fn shatter_icy(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    mut q: Query<(Entity, &mut Icy, &Transform, Option<&crate::combat::Corpse>), With<Dead>>,
    mut carry: Local<f32>,
) {
    let ms = gd_game_core::session::frame_ms(&mut carry, &time);
    for (e, mut icy, tf, corpse) in &mut q {
        icy.bypass_change_detection().dead_ms += ms;
        if icy.dead_ms >= ICY_DEATH_MS {
            // `Disable`: the shatter sound only when every death handler keeps the body (see the module doc).
            let field = if corpse.is_none_or(|c| c.delete_behavior.all_handlers_keep_body()) {
                "shatterSound"
            } else {
                "thawSound"
            };
            icy_sound(&mut commands, &data, icy.petrify, field, tf.translation);
            commands.entity(e).try_strip::<Icy>();
        }
    }
}

/// `DurationDamageManager::UpdateFxAndInfluence`: hard crowd control first, then confusion before fear.
const CC_PRIORITY: [T; 10] = [
    T::Immobilize,
    T::Petrify,
    T::Freeze,
    T::Trap,
    T::Sleep,
    T::Stun,
    T::Knockdown,
    T::TakeHit,
    T::Confusion,
    T::Fear,
];

impl Afflictions {
    /// A DoT whose slot is keyed by `source` too (the `GD_DEBUFFS` hook).
    pub fn add_dot(&mut self, ty: T, dps: f32, secs: f32, source: Entity) {
        self.dots
            .add(ty, dps, secs, source.to_bits(), source.to_bits());
    }

    /// `dispelDamageOverTime`.
    pub fn clear_dots(&mut self) {
        self.dots = DotManager::default();
    }

    /// Ends everything and returns the attached effects to remove; the icy look is left to [`shatter_icy`].
    fn died(&mut self) -> ArrayVec<Entity, 10> {
        self.clear_dots();
        self.fixed.clear();
        self.cc.clear();
        self.state = None;
        let fx = self.fx.iter().map(|f| f.1).collect();
        self.fx.clear();
        fx
    }

    fn is_idle(&self) -> bool {
        self.dots.types().next().is_none()
            && self.fixed.is_empty()
            && self.cc.is_empty()
            && self.state.is_none()
            && self.fx.is_empty()
            && self.direct.is_empty()
    }

    /// A fixed crowd-control entry `ty` for `secs` (a trap / freeze debuff, Blade Barrier's refresh).
    pub(crate) fn hold(&mut self, ty: T, secs: f32) {
        self.refresh_cc(ty, secs);
    }

    /// `DurationDamageManager::AddFixedSlot`: the timeline only grows and every slot keeps `fmaxf`, so a
    /// re-application keeps `max(remaining, new)`. PORT: `ModifyDuration`'s PvP scaling is not ported.
    fn refresh_cc(&mut self, ty: T, secs: f32) {
        if secs <= 0.0 {
            return;
        }
        match self.cc.iter_mut().find(|c| c.0 == ty) {
            Some(c) => c.1 = c.1.max(secs),
            None => self.cc.push((ty, secs)),
        }
    }

    /// `Character::GetFumbleDamage` / `GetProjectileFumbleDamage`: the received type 26 / 27 totals.
    pub fn fumble(&self) -> [f32; 2] {
        let get = |ty| {
            self.fixed
                .iter()
                .filter(|f| f.0 == ty)
                .fold(0.0, |m, f| f32::max(m, f.1))
        };
        [get(T::Fumble), get(T::ProjectileFumble)]
    }

    /// Fills `out` (cleared first) with the fixed entries' (type, value): the caller owns and reuses the buffer.
    pub fn fill_debuffs(&self, out: &mut Debuffs) {
        out.0.clear();
        out.0.extend(self.fixed.iter().map(|f| (f.0, f.1)));
    }

    /// Action state 11 (`Character::ExecuteSleep`), read by `ignoreSleepingEnemies`.
    pub fn asleep(&self) -> bool {
        self.state == Some(T::Sleep)
    }

    /// The active involuntary effect ([`CC_PRIORITY`]).
    pub fn cc_state(&self) -> Option<T> {
        self.involuntary()
    }

    /// `Character::GetDamageMultiplier` (`GetFixedDamage(61)`), which lights the HUD's `sundered` overlay.
    pub fn damage_multiplier(&self) -> f32 {
        self.fixed(T::DamageMultiplier)
    }

    /// `source` is the attacker (kill credit, leech); `key_source` the entity whose items own the DoT slot keys: the
    /// attacker, or a `PetPlayerScaling` pet's player owner (the pet attacks with the owner's items, whose attribute
    /// ids its totems and turrets share). Every attack that reached this defender, a missed one too, sets the racial
    /// pool (`TakeAttack`).
    pub fn receive(&mut self, hit: &Hit, source: Entity, key_source: Entity, skill: Option<Sym>) {
        self.racial_pool = hit.racial_left;
        // `DurationDamageManager::BeginNewAttack`: any attack but retaliation / debuff / reflection wakes.
        if !matches!(
            hit.kind,
            AttackKind::Retaliation | AttackKind::Debuff(_) | AttackKind::Reflection
        ) {
            self.cc.retain(|c| c.0 != T::Sleep);
        }
        for d in &hit.dots {
            if d.dps[0] <= 0.0 || d.duration <= 0.0 {
                continue;
            }
            if is_dot_damage(d.ty) || matches!(d.ty, T::LifeLeech | T::ManaLeech) {
                // Keyed by the DoT's owning source (`gd_sim::actor::dot_source_key`): an object id of the attacker's
                // (its own, its skills'), so the attacker is part of the key but for a pet bonus's (the player's id,
                // bit 0 set).
                let key = if d.source & 1 == 1 {
                    d.source
                } else {
                    d.source ^ (key_source.to_bits().wrapping_mul(0x9E37_79B9_7F4A_7C15) & !1)
                };
                self.dots.add_hit(
                    d.ty,
                    d.dps[0],
                    d.duration,
                    key,
                    source.to_bits(),
                    d.hit_multiplier,
                    skill,
                );
            } else {
                // Fixed entries (debuffs and type 61): each application is its own entry, the largest wins.
                self.fixed.push((d.ty, d.dps[0], d.duration));
            }
        }
        for &(ty, secs) in &hit.reflex {
            self.refresh_cc(ty, secs);
        }
    }

    /// The active types with seconds left and each one's magnitude (`PlayerStatusIcons::AddDotIcon`: DoT per
    /// second, debuff value, 0 for crowd control), into `out` (cleared first, so a caller's buffer is reused).
    pub fn status_detail(&self, out: &mut Vec<(T, f32, i32)>) {
        self.status(out);
        for x in out.iter_mut() {
            let t = x.0;
            let dot = self.dots.per_second(t);
            let m = if dot > 0.0 {
                dot
            } else {
                self.fixed
                    .iter()
                    .filter(|f| f.0 == t)
                    .map(|f| f.1.abs())
                    .fold(0.0, f32::max)
            };
            x.2 = m.round() as i32;
        }
    }

    /// Active types with seconds left (HUD icons) into `v` (cleared first), magnitude 0.
    fn status(&self, v: &mut Vec<(T, f32, i32)>) {
        v.clear();
        let mut put = |t: T, secs: f32| match v.iter_mut().find(|x| x.0 == t) {
            Some(x) => x.1 = x.1.max(secs),
            None => v.push((t, secs, 0)),
        };
        // `DurationDamageManager::GetDamageData`: DoTs in insertion order, then the fixed list (unsorted).
        for t in self
            .dots
            .types()
            .filter(|t| !matches!(t, T::LifeLeech | T::ManaLeech))
        {
            let r = self.dots.remaining(t);
            if r > 0.0 {
                put(t, r);
            }
        }
        for f in &self.fixed {
            put(f.0, f.2);
        }
        for c in &self.cc {
            put(c.0, c.1);
        }
    }

    fn involuntary(&self) -> Option<T> {
        CC_PRIORITY
            .iter()
            .copied()
            .find(|t| self.cc.iter().any(|c| c.0 == *t && c.1 > 0.0))
    }

    fn fixed(&self, ty: T) -> f32 {
        self.fixed
            .iter()
            .filter(|f| f.0 == ty)
            .map(|f| f.1)
            .fold(0.0, f32::max)
    }

    /// The damage types shown on the holder (DoTs, then run speed, then the crowd control), at most 10.
    fn active_types(&self) -> ([T; 10], usize) {
        let mut v = [T::Fire; 10];
        let mut n = 0;
        for t in [
            T::Fire,
            T::Cold,
            T::Lightning,
            T::Acid,
            T::Vitality,
            T::Bleeding,
            T::Aether,
            T::Chaos,
        ] {
            if self.dots.is_active(t) {
                v[n] = t;
                n += 1;
            }
        }
        if self.fixed(T::RunSpeed) > 0.0 || self.fixed(T::TotalSpeed) > 0.0 {
            v[n] = T::RunSpeed;
            n += 1;
        }
        if let Some(c) = self.involuntary() {
            v[n] = c;
            n += 1;
        }
        (v, n)
    }
}

/// `GameEngine` fields naming the damage fx paks, by [`fx_slot`].
const FX_FIELDS: [&str; 10] = [
    "fireDamageFxPak",
    "coldDamageFxPak",
    "lightningDamageFxPak",
    "poisonDamageFxPak",
    "lifeDamageFxPak",
    "bleedingDamageFxPak",
    "aetherDamageFxPak",
    "runSpeedDamageFxPak",
    "stunDamageFxPak",
    "trapDamageFxPak",
];

fn fx_slot(ty: T) -> Option<usize> {
    Some(match ty {
        T::Fire => 0,
        T::Cold => 1,
        T::Lightning => 2,
        T::Acid => 3,
        T::Vitality | T::Chaos => 4,
        T::Bleeding => 5,
        T::Aether => 6,
        T::RunSpeed => 7,
        T::Stun | T::Knockdown | T::Sleep => 8,
        T::Trap | T::Immobilize => 9,
        _ => return None,
    })
}

/// The game engine's damage fx paks ([`FX_FIELDS`]), resolved once.
fn damage_paks(data: &GameData) -> [Option<&'static gd_game_core::casting::CharPak>; 10] {
    let engine = data
        .db
        .get_sym(gd_sim::stat!(gd_game_core::rules::GAME_ENGINE));
    FX_FIELDS.map(|f| {
        let pak = data.db.get(engine?.str(f)?)?;
        // A record without `particleEffectNames` is not a pak: no effect.
        pak.get("particleEffectNames")?;
        gd_game_core::casting::CharPak::of(data, pak)
    })
}

fn add_afflictions(
    mut commands: Commands,
    q: Query<Entity, (With<Combatant>, Without<Afflictions>)>,
) {
    for e in &q {
        commands.entity(e).try_put(Afflictions::default());
    }
}

/// The player's afflictions start with one of each kind.
#[cfg(feature = "dev")]
fn debuffs_hook(mut q: Query<&mut Afflictions, (With<Player>, Added<Afflictions>)>) {
    for mut a in &mut q {
        a.add_dot(T::Fire, 5.0, 40.0, Entity::PLACEHOLDER);
        a.add_dot(T::Bleeding, 5.0, 25.0, Entity::PLACEHOLDER);
        a.fixed.push((T::RunSpeed, 30.0, 35.0));
        a.fixed.push((T::DefensiveReduction, 50.0, 30.0));
        a.fixed.push((T::OffensiveAbility, 50.0, 20.0));
        a.cc.push((T::Stun, 3.0));
    }
}

#[inline(never)]
pub(crate) fn tick(
    profiles: Res<Profiles>,
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    mut q: Query<
        (
            Entity,
            &Transform,
            &mut Afflictions,
            &mut Combatant,
            &mut Character,
            Option<&Monster>,
            Has<Player>,
            Has<Stunned>,
            Has<Rooted>,
            Option<&mut gd_game_core::casting::Caster>,
            Option<&mut gd_game_core::casting::Shields>,
            Has<Icy>,
            &mut gd_game_core::combat::Attackers,
            Has<crate::combat::MonsterAi>,
        ),
        Without<Dead>,
    >,
    mut states: ResMut<ProxyStates>,
    mut killed: crate::combat::KillWriter,
    mut carry: Local<f32>,
    mut credits: Local<Vec<(Entity, T, f32)>>,
    mut took: Local<Vec<(Entity, f32)>>,
    mut upd: Local<gd_sim::combat::DotUpdate>,
    mut fx_paks: Local<Option<[Option<&'static gd_game_core::casting::CharPak>; 10]>>,
    (players, mut numbers, invincible, links, mut pets, dummies, mut fresh): (
        Query<Entity, With<Player>>,
        MessageWriter<DotNumbers>,
        Query<(), With<crate::combat::Invincible>>,
        Query<&gd_game_core::reflect_link::ReflectLinks>,
        Query<&mut crate::pets::Pet>,
        Query<(), With<gd_game_core::world::Dummy>>,
        gd_game_core::session::NewSession,
    ),
) {
    // The paks come from the session's database (its mod).
    if fresh.begun() {
        *fx_paks = None;
    }
    let player = players.single().map(Entity::to_bits);
    let dt = time.delta_secs();
    let ms = gd_game_core::session::frame_ms(&mut carry, &time);
    // (source, type, amount) of leeched life / energy.
    credits.clear();
    for (
        e,
        tf,
        mut a,
        mut cb,
        mut ch,
        monster,
        is_player,
        stunned,
        rooted,
        mut caster,
        mut shield,
        icy,
        mut attackers,
        is_monster,
    ) in &mut q
    {
        // Already killed this frame (a script kill sets the life before `Dead` lands).
        if cb.life <= 0.0 {
            continue;
        }
        // Nothing active: only the text clock runs, without a `&mut` deref (change detection).
        if a.is_idle() && !stunned && !rooted && !ch.frozen && ch.slow == [1.0; 3] {
            let a = a.bypass_change_detection();
            let t = &mut a.text;
            t.0 += ms;
            if t.0 >= 1000 {
                if t.1 >= 1.0 {
                    numbers.write(DotNumbers {
                        target: e,
                        damage: t.1,
                        multiplier: t.2,
                    });
                }
                *t = (0, 0.0, 0.0);
            }
            continue;
        }
        let a = &mut *a;
        let mut lost = 0.0;
        // `CombatManager.lastAttacker`: the attacker of the last entry that called `ApplyDamage`; and the entry whose
        // damage took the last life.
        let mut last: Option<Entity> = None;
        let mut killer: Option<(Entity, Option<Sym>)> = None;
        // `ApplyDamage` → `RegisterDamage` per source ([`gd_game_core::combat::Attackers`]).
        took.clear();
        let invincible_now = invincible.contains(e);
        a.dots.update_from(ms, player, &mut upd);
        a.text.1 += upd.from_source;
        a.text.2 = a.text.2.max(upd.multiplier);
        a.text.0 += ms;
        if a.text.0 >= 1000 {
            if a.text.1 >= 1.0 {
                numbers.write(DotNumbers {
                    target: e,
                    damage: a.text.1,
                    multiplier: a.text.2,
                });
            }
            a.text = (0, 0.0, 0.0);
        }
        // `ExecuteDamage`: one `CombatManager::ApplyDamage` per entry in list order.
        let tlinks = links.get(e).ok();
        for t in &upd.ticks {
            let by = Entity::try_from_bits(t.attacker);
            if t.ty == T::ManaLeech {
                // Type 21 skips `ApplyDamage`: the energy it drains (at most what the target has) goes to the attacker.
                // `DurationDamageManager::ExecuteDamage` queues the debit on the target's bio, but credits
                // the source using the target's current energy before that debit is applied.
                let energy = if let Some(c) = caster.as_mut() {
                    if !invincible_now {
                        c.spend(t.amount);
                    }
                    c.energy
                } else if let Ok(mut pet) = pets.get_mut(e) {
                    if !invincible_now {
                        pet.spend(t.amount);
                    }
                    pet.energy
                } else {
                    continue;
                };
                if let Some(by) = by {
                    credits.push((by, T::ManaLeech, t.amount.min(energy.max(0.0))));
                }
                continue;
            }
            if by.is_some() {
                last = by;
            }
            let life_before = (cb.life - lost).max(0.0);
            let v = absorb_damage(
                &mut a.racial_pool,
                shield.as_deref_mut(),
                tlinks,
                t.ty,
                t.amount,
            );
            debug!(e, ": ", t.ty.name(), " over time ", Fixed(v, 1));
            if v <= 0.0 {
                continue;
            }
            lost += v;
            if let Some(by) = by {
                took.push((by, v));
                if killer.is_none() && life_before > 0.0 && cb.life - lost <= 0.0 {
                    killer = Some((by, t.skill));
                }
                // Type 20: the attacker gets what the entry dealt, at most the life the target had; an invincible
                // target (`Character::SubtractLife`) gives no life.
                if t.ty == T::LifeLeech && !invincible_now {
                    credits.push((by, T::LifeLeech, t.amount.min(life_before)));
                }
            }
        }
        // Damage without an attacker, through the same filters.
        for (ty, v) in a.direct.drain(..) {
            let v = absorb_damage(&mut a.racial_pool, shield.as_deref_mut(), tlinks, ty, v);
            debug!(e, ": ", ty.name(), " over time ", Fixed(v, 1));
            lost += v;
        }
        if let Some(sh) = shield.as_mut()
            && sh.0.iter().any(|s| s.absorb.spent())
        {
            sh.drop_spent();
        }
        a.fixed.iter_mut().for_each(|f| f.2 -= dt);
        a.fixed.retain(|f| f.2 > 0.0);
        a.cc.iter_mut().for_each(|c| c.1 -= dt);
        a.cc.retain(|c| c.1 > 0.0);

        // Slows, folded in before the speed caps.
        let total = a.fixed(T::TotalSpeed);
        let caps = &profiles[cb.profile].speed_caps;
        let k = |i: usize, x: f32| {
            let unslowed = caps[i].capped(0.0);
            if total + x <= 0.0 || unslowed <= 0.0 {
                1.0
            } else {
                (caps[i].capped(total + x) / unslowed).min(1.0)
            }
        };
        let slow = [
            k(0, a.fixed(T::RunSpeed)),
            k(1, a.fixed(T::AttackSpeed)),
            k(2, a.fixed(T::CastSpeed)),
        ];
        if ch.slow != slow {
            ch.slow = slow;
        }
        let cc = a.involuntary();
        // Entering a stun or sleep plays the stun sound.
        let changed = a.state != cc;
        if changed {
            // The old effect's `End*`, then the new one's `Begin*`.
            if icy_kind(a.state).is_some() && icy {
                let petrify = icy_kind(a.state) == Some(true);
                icy_sound(&mut commands, &data, petrify, "thawSound", tf.translation);
                commands.entity(e).try_strip::<Icy>();
            }
            if let Some(petrify) = icy_kind(cc) {
                icy_sound(&mut commands, &data, petrify, "freezeSound", tf.translation);
                commands.entity(e).try_put(Icy::new(petrify));
            }
            // `EndKnockdown`: it gets up once its throw is over.
            if a.state == Some(T::Knockdown) {
                commands
                    .entity(e)
                    .try_put(crate::ragdoll::KnockedDown { up: true });
            }
            if cc == Some(T::Knockdown) {
                commands
                    .entity(e)
                    .try_put(crate::ragdoll::KnockedDown::default());
            }
            // `ExecuteTakeHit`: the flinch, unless one plays.
            if cc == Some(T::TakeHit) && ch.state != CharState::TakeHit {
                ch.state = CharState::TakeHit;
                ch.playing = gd_sim::anim::AnimType::None;
            }
            a.state = cc;
            if matches!(cc, Some(T::Stun | T::Sleep)) {
                commands.write_message(crate::combat_sounds::StunSound { holder: e });
            }
        }
        let (no_act, no_move) = match cc {
            Some(T::Trap) => (false, true),
            // Fear / confusion: the controller takes over, monsters only (`ControllerPlayer` ignores both;
            // PORT: `pets::ai` drives Pet-class pets).
            Some(T::Fear | T::Confusion) => (is_monster, false),
            Some(T::TakeHit) => (false, false),
            Some(_) => (true, true),
            None => (false, false),
        };
        let frozen = matches!(cc, Some(T::Freeze | T::Petrify));
        if ch.frozen != frozen {
            ch.frozen = frozen;
        }
        if no_act != stunned {
            if no_act {
                commands.entity(e).try_put(Stunned);
                commands
                    .entity(e)
                    .try_strip::<gd_game_core::casting::Casting>();
            } else {
                commands.entity(e).try_strip::<Stunned>();
                if ch.state == CharState::Stunned {
                    ch.state = CharState::Idle;
                }
            }
        }
        // An action-blocking control as it begins or takes over (a stun stands a knocked-down body up):
        // the stun loop, except frozen and knocked down.
        if no_act && changed && !frozen && cc != Some(T::Knockdown) {
            ch.state = CharState::Stunned;
        }
        if no_move != rooted {
            if no_move {
                commands.entity(e).try_put(Rooted);
            } else {
                commands.entity(e).try_strip::<Rooted>();
            }
        }
        let (want, n) = a.active_types();
        let want = &want[..n];
        a.fx.retain(|(t, fx)| {
            let keep = want.contains(t);
            if !keep {
                commands.entity(*fx).try_despawn();
            }
            keep
        });
        let paks = *fx_paks.get_or_insert_with(|| damage_paks(&data));
        for &t in want {
            if a.fx.iter().any(|f| f.0 == t) {
                continue;
            }
            let Some(pak) = fx_slot(t).and_then(|i| paks[i]) else {
                continue;
            };
            let Some(&(gd_game_core::casting::PakFx::Particle(name), _)) = pak.effects.first()
            else {
                continue;
            };
            let fx = commands
                .spawn((
                    gd_game_core::visuals::EffectSpec::record(name),
                    Transform::from_xyz(0.0, 1.0, 0.0),
                    ChildOf(e),
                ))
                .id();
            a.fx.push((t, fx));
            let sounds = pak.sounds;
            commands.queue(move |w: &mut World| {
                gd_game_core::casting::start_char_pak_sounds(w, &[sounds], e, &[fx])
            });
        }

        if lost > 0.0 && !invincible_now {
            for (s, d) in took.drain(..) {
                let master = pets.get(s).map_or(s, |p| p.owner);
                attackers.register(s, master, d, !is_player);
            }
            if last.is_some() {
                attackers.last = last;
            }
            cb.life -= lost;
            if dummies.contains(e) {
                cb.life = cb.life.max(1.0);
            }
            if cb.life <= 0.0 {
                cb.life = 0.0;
                for &(_, fx) in &a.fx {
                    commands.entity(fx).try_despawn();
                }
                a.fx.clear();
                kill(
                    &mut commands,
                    e,
                    tf.translation,
                    Some(&mut ch),
                    monster,
                    is_player,
                    &mut states,
                    &mut killed,
                    killer.or(last.map(|by| (by, None))),
                );
            }
        }
    }
    for (source, ty, amount) in credits.drain(..) {
        let Ok((_, _, _, mut cb, _, _, _, _, _, caster, _, _, _, _)) = q.get_mut(source) else {
            continue;
        };
        if ty == T::LifeLeech {
            cb.life = (cb.life + amount).min(profiles[cb.profile].sheet.life);
        } else if let Some(mut c) = caster {
            c.energy = (c.energy + amount).min(profiles[cb.profile].sheet.usable_energy());
        } else if let Ok(mut pet) = pets.get_mut(source) {
            pet.energy = (pet.energy + amount).min(profiles[cb.profile].sheet.usable_energy());
        }
    }
}

/// `CombatManager::ApplyDamage` before the life is subtracted: what is left of the racial absolute pool the last
/// `TakeAttack` set (`racialBonusAbsoluteDefense`), then the damage-absorbing buffs, then a reflect link's filter
/// (`ModifyDamage`; a DoT is not passed on). A call whose damage the pool takes whole stops there.
fn absorb_damage(
    pool: &mut f32,
    shield: Option<&mut gd_game_core::casting::Shields>,
    links: Option<&gd_game_core::reflect_link::ReflectLinks>,
    ty: T,
    mut v: f32,
) -> f32 {
    if *pool > 0.0 && v > 0.0 {
        let soaked = pool.min(v);
        *pool -= soaked;
        v -= soaked;
        if v <= 0.0 {
            return 0.0;
        }
    }
    if let Some(sh) = shield
        && !sh.0.is_empty()
    {
        v = sh.filter(ty, v);
    }
    links.map_or(v, |l| {
        l.0.iter().fold(v, |v, l| {
            if l.absorb > 0.0 {
                v - v * l.absorb * 0.01
            } else {
                v
            }
        })
    })
}

/// `Skill_BuffSelfSick::Update` for the player's timed buffs.
#[inline(never)]
fn sick_stuns(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    mut q: Query<
        (
            Entity,
            &gd_game_core::player::Loadout,
            &mut Afflictions,
            Option<&mut Sickness>,
        ),
        (With<Player>, Without<Dead>),
    >,
    mut running: Local<Vec<(gd_formats::sym::Sym, f32, &'static gd_formats::arz::Record)>>,
) {
    let dt = time.delta_secs();
    let db = data.db;
    for (e, loadout, mut aff, sick) in &mut q {
        running.clear();
        running.extend(
            loadout
                .buffs
                .list
                .iter()
                .filter(|b| b.2 > 0.0)
                .filter_map(|b| {
                    db.get_sym(b.0)
                        .filter(|r| r.class == BUFF_SELF_SICK)
                        .map(|r| (b.0, b.2, r))
                }),
        );
        let Some(mut sick) = sick else {
            if !running.is_empty() {
                commands.entity(e).try_put(Sickness::default());
            }
            continue;
        };
        sick.0.retain(|t| running.iter().any(|r| r.0 == t.0));
        for &(skill, left, rec) in running.iter() {
            let i = match sick.0.iter().position(|t| t.0 == skill) {
                Some(i) => i,
                None => {
                    sick.0.push((skill, 0.0, left));
                    sick.0.len() - 1
                }
            };
            let t = &mut sick.0[i];
            if left > t.2 {
                t.1 = 0.0;
            }
            t.2 = left;
            t.1 -= dt;
            if t.1 <= 0.0 {
                let (stun, period, chance) = sick_profile(rec);
                if gd_game_core::rng::f32() < chance {
                    aff.hold(T::Stun, stun);
                }
                t.1 = period;
            }
        }
    }
}
