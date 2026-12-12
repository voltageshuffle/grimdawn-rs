//! Constitution: the pool behind accelerated out-of-combat life regeneration (`CharacterBio::Update`,
//! `CharacterBio::TakeBonus`, `GetConstitutionLimit`).
//! - Limit = `characterConstitution` through the accumulator (`CharacterSheet::constitution`; stock 300).
//!   Refilled to the limit on spawn / load (not saved) and by the bio's re-init: `Character::StartRespawn` and a
//!   level-up (`Character::ReceiveExperience`) set `CharacterBio::ReloadValues`' flag, and the next
//!   `CharacterBio::Update` sets life, energy and constitution to their maximum and empties the restore pools.
//! - A change of `characterConstitutionModifier` keeps the ratio `cur / limit` (1.0 when the old limit is ~0)
//!   (`CharacterBio::UpdateResources` flags it, as for life and energy: [`crate::player::rebuild_profile`]); a flat
//!   change of the limit leaves `cur` as it is.
//! - Food adds `min(limit, limit * bonusConstitutionPercent * 0.01 + cur)` then `min(limit, cur + bonusConstitutionPoints)`.
//! - Drain, per tick while life > 0, not in combat, no damage taken this tick, `cur > 0` and life < max life:
//!   `heal = acceleratedLifeRegenPercent * 0.01 * maxLife * dt` (stock 25), `heal = min(heal, cur)`,
//!   `cur -= 100 / maxLife * heal`, `life = min(life + heal, maxLife)` on top of the normal regen.
//! - Out of combat (`CharacterBio.outOfCombat`) is the player's `CombatManager` in-combat flag being clear
//!   (`Player::UpdateSelf` copies it into the bio). The flag's timer is `gameengine.dbr` `combatIdleTime` (stock
//!   1.2 s), counted down by `CombatManager::Update`, and restarted by `CombatManager::TakeAttack` (every attack
//!   aimed at the player, hit or miss), `Player::OnAttack` (`Character::AttackTarget`: an attack the player makes on
//!   anything but a `Destructible`), `Player::OnDurationDamage` (damage over time taken) and, for 1 s, by
//!   `TickManager::Tick`'s damage sector (`Player::CancelAcceleratedLifeRegen`, [`Constitution::enter_combat`]).
//! - Life lost since the last update (`CharacterBio::SubtractLife`: hits, damage over time, sector damage and the
//!   `SkillManager::SubtractLife` skill costs; not negative regeneration or a lowered maximum) skips the drain.
//! - PORT: attacks are the `AttackMade`, `LinkedAttack` (a `Character::AttackTarget`) and `CounterHit` (a
//!   `TakeAttack`) messages. Damage over time and the other life losses have no message, so a drop of life since
//!   the last tick (below the current maximum, so a lowered maximum is not one) stands in for `OnDurationDamage`
//!   and `SubtractLife` (it still counts negative regeneration).
//! - Untainted bio (`CharacterBio.tainted`, [`Caster::untainted`]): `CharacterBio::Update` holds life and
//!   constitution (and energy: [`Caster::spend`]) at their maxima, with the pools emptied, until the flag is set.
//!   `Character::TakeAttack`, `Character::StartSkill`, `Character::CreateRemoveSkillBuff`, `Character::TakeBonus`,
//!   `Character::SubtractLife`, `Character::SubtractMana`, `DurationDamageManager::ExecuteDamage` and
//!   `CharacterBio::IncrementBaseAttribute` set it (the first four only once the bio's initial update is done).
//!   Nothing clears it and it is not saved (`CharacterBio::GetCurrentBioStats` is the multiplayer replica), so a
//!   loaded or new character starts untainted: full life, energy and constitution until it first acts or is hurt,
//!   whatever gear it changes before. `Character::StartRespawn` leaves it as it is. PORT: an
//!   attack made or taken (a destructible's included), a potion, an attribute point, a drop of life, energy spent
//!   or a restore pool present stand in for those calls; a buff cast without an energy payment, food and a
//!   `Bonus` from a script do not taint here. The flag is on the player's [`Caster`], so a new session starts it
//!   afresh.
//! - Tutorials (`CharacterBio::Update`, main player): in that out-of-combat, undamaged tick, hurt (life below the
//!   maximum) unlocks page [`REGEN_TUTORIAL`], and a constitution of 1 or less page [`DEPLETED_TUTORIAL`], whether
//!   or not anything was drained.
use crate::combat::{AttackMade, CounterHit, LinkedAttack};
use crate::points::SpendAttribute;
use crate::prelude::*;
use gd_game_core::casting::{Caster, PotionOverTime, UsePotion};
use gd_game_core::combat::{CombatSet, Combatant, Dead};
use gd_game_core::data::GameData;
use gd_game_core::player::{Loadout, Player, player_record};
use gd_game_core::progress::LeveledUp;

/// The tutorial page that explains accelerated life regeneration.
pub const REGEN_TUTORIAL: u32 = 0x2C;
/// The tutorial page for a used-up constitution.
pub const DEPLETED_TUTORIAL: u32 = 0x2D;

/// The player's constitution (engine `CharacterBio.constitution`).
#[derive(Component, Debug, Clone, Copy)]
pub struct Constitution {
    pub current: f32,
    /// The limit `current` was last scaled to.
    limit_seen: f32,
    /// `characterConstitutionModifier` of the last tick (`CharacterBio::UpdateResources` caches it).
    modifier_seen: f32,
    /// Seconds until the player counts as out of combat.
    combat_left: f32,
    /// Life at the end of the last tick (damage taken = a drop since).
    last_life: f32,
    /// Dead: refill to the limit on revival (the bio's re-init).
    restore: bool,
}

impl Constitution {
    pub fn full(limit: f32, life: f32) -> Self {
        Self {
            current: limit.max(0.0),
            limit_seen: limit,
            modifier_seen: 0.0,
            combat_left: 0.0,
            last_life: life,
            restore: false,
        }
    }

    /// Food: `CharacterBio::TakeBonus`.
    pub fn take_bonus(&mut self, limit: f32, percent: f32, points: f32) {
        let c = (limit * percent * 0.01 + self.current).min(limit);
        self.current = (c + points).min(limit);
    }

    /// `Player::CancelAcceleratedLifeRegen`: in combat for `secs` (the timer is set, not extended).
    pub fn enter_combat(&mut self, secs: f32) {
        self.combat_left = secs;
    }

    /// `CharacterBio.outOfCombat`.
    pub fn out_of_combat(&self) -> bool {
        self.combat_left <= 0.0
    }
}

pub struct ConstitutionPlugin;

impl Plugin for ConstitutionPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (constitution_init, constitution_tick)
                .chain()
                .after(CombatSet)
                .run_if(resource_exists::<GameData>),
        );
    }
}

fn constitution_init(
    profiles: Res<Profiles>,
    mut commands: Commands,
    q: Query<(Entity, &Combatant), (With<Player>, Without<Constitution>)>,
) {
    for (e, cb) in &q {
        commands.entity(e).try_put(Constitution {
            modifier_seen: profiles[cb.profile].sheet.constitution_modifier,
            ..Constitution::full(profiles[cb.profile].sheet.constitution, cb.life)
        });
    }
}

/// `combatIdleTime` and the male / female records' `acceleratedLifeRegenPercent`.
type Rates = (f32, [f32; 2]);

fn rates(data: &GameData) -> Rates {
    let percent = |female| {
        data.db
            .get(player_record(female))
            .and_then(|r| r.f32("acceleratedLifeRegenPercent"))
            .unwrap_or(25.0)
    };
    let idle = data
        .db
        .get("records/game/gameengine.dbr")
        .and_then(|r| r.f32("combatIdleTime"))
        .unwrap_or(1.2);
    (idle, [percent(false), percent(true)])
}

#[allow(clippy::too_many_arguments)] // the engine system params
fn constitution_tick(
    profiles: Res<Profiles>,
    time: Res<Time>,
    data: Res<GameData>,
    mut attacks: MessageReader<AttackMade>,
    mut linked: MessageReader<LinkedAttack>,
    mut counters: MessageReader<CounterHit>,
    mut leveled: MessageReader<LeveledUp>,
    mut potions: MessageReader<UsePotion>,
    mut tutorial: MessageWriter<crate::tutorials::UnlockTutorial>,
    mut points: MessageReader<SpendAttribute>,
    mut commands: Commands,
    breakables: Query<(), With<gd_game_core::world::Breakable>>,
    mut q: Query<
        (
            Entity,
            &mut Combatant,
            &mut Constitution,
            &Loadout,
            Option<&mut Caster>,
            Has<Dead>,
        ),
        With<Player>,
    >,
    (mut cached, mut fresh): (Local<Option<Rates>>, gd_game_core::session::NewSession),
    (mut attacked, mut touched): (Local<Vec<Entity>>, Local<Vec<Entity>>),
    mut tutorial_active: Local<[bool; 2]>,
) {
    // A new session may run another mod's records.
    if fresh.begun() {
        *cached = None;
        *tutorial_active = [false; 2];
    }
    let (idle, percents) = *cached.get_or_insert_with(|| rates(&data));
    let dt = time.delta_secs();
    attacked.clear();
    touched.clear();
    // `Player::OnAttack` skips a `Destructible` target, which has no `CombatManager` to take the attack either.
    // `Character::StartSkill` taints the bio for any target.
    for (attacker, target) in attacks
        .read()
        .map(|a| (a.attacker, a.target))
        .chain(linked.read().map(|a| (a.attacker, a.target)))
    {
        touched.extend([attacker, target]);
        if !breakables.contains(target) {
            attacked.extend([attacker, target]);
        }
    }
    let countered = counters.read().map(|c| c.target);
    attacked.extend(countered);
    touched.extend(attacked.iter().copied());
    // A potion is a skill started (`Character::StartSkill`); an attribute point is
    // `CharacterBio::IncrementBaseAttribute`.
    let acted = potions.read().count() + points.read().count() > 0;
    for l in leveled.read() {
        if let Ok((_, _, mut c, _, _, _)) = q.get_mut(l.player) {
            c.restore = true;
        }
    }
    let mut tutorial_now = [false; 2];
    for (e, mut cb, mut c, loadout, mut caster, dead) in &mut q {
        if dead {
            c.restore = true;
            continue;
        }
        let sheet = &profiles[cb.profile].sheet;
        let (limit, max_life, modifier) =
            (sheet.constitution, sheet.life, sheet.constitution_modifier);
        // Life lost since the last update (`CharacterBio::SubtractLife`), not a lowered maximum.
        let damaged = cb.life < c.last_life.min(max_life);
        // `CharacterBio::Update` with the bio untainted: life and constitution held at their maxima (the energy:
        // [`crate::casting`]'s `regen_and_cooldowns`). Taken from it by an attack made or taken, a potion, an
        // attribute point, a loss of life or spent energy ([`Caster::spend`]).
        let untainted = match caster.as_mut() {
            Some(k) if k.untainted => {
                if damaged || acted || touched.contains(&e) {
                    k.untainted = false;
                }
                k.untainted
            }
            _ => false,
        };
        if c.restore || untainted {
            // `CharacterBio::Update`: the re-init refills to the limit and empties the pools.
            c.current = limit;
            if c.restore {
                c.restore = false;
                commands.entity(e).try_strip::<PotionOverTime>();
                if let Some(k) = caster.as_mut()
                    && k.drain != 0.0
                {
                    k.drain = 0.0;
                }
            }
            if untainted && cb.life != max_life {
                cb.life = max_life;
            }
        } else if modifier != c.modifier_seen {
            // `CharacterBio::Update`: the ratio to the last maximum is 1 when that was ~0.
            let ratio = if c.limit_seen <= 1e-4 {
                1.0
            } else {
                c.current / c.limit_seen
            };
            c.current = limit * ratio;
        }
        c.modifier_seen = modifier;
        c.limit_seen = limit;
        if damaged || attacked.contains(&e) {
            c.enter_combat(idle);
        } else {
            c.combat_left = (c.combat_left - dt).max(0.0);
        }
        let percent = percents[loadout.female as usize];
        if cb.life > 0.0 && c.out_of_combat() && !damaged {
            let hurt = max_life > cb.life;
            if hurt && c.current > 0.0 {
                let heal = (percent * 0.01 * max_life * dt).min(c.current);
                c.current -= (100.0 / max_life) * heal;
                cb.life = (cb.life + heal).min(max_life);
            }
            tutorial_now[0] |= hurt;
            tutorial_now[1] |= c.current <= 1.0;
        }
        c.last_life = cb.life;
    }
    for (i, page) in [REGEN_TUTORIAL, DEPLETED_TUTORIAL].into_iter().enumerate() {
        if tutorial_now[i] && !tutorial_active[i] {
            tutorial.write(crate::tutorials::UnlockTutorial(page));
        }
    }
    *tutorial_active = tutorial_now;
}
