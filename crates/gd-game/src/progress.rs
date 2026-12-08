//! The player's level, experience, unspent points and gold: created from the save, raised by kills
//! ([`kill_experience`]) and story rewards ([`story_progress`]).
//!
//! [`PointsGained`] mirrors the engine's game events 49 (skill points) and 50 (attribute points), which start the
//! HUD's level-up pulses. Senders (`EventManager::Send` callers):
//! - 49: each level gained whose `skillModifierPoints` entry is > 0 (`ExperienceLevelControl::AddExperience`);
//!   `ItemDifficultyUnlock::Use` when the skipped quests' skill points are > 0; `Character::TakeBonus`
//!   (`bonusSkillPoints`, none stock).
//! - 50: `ScriptableAction_GiveAttribPoint::Execute` (any amount); `ItemDifficultyUnlock::Use` when its attribute
//!   points are > 0; `TakeBonus` (`bonusAttributePoints`, none stock).
//! - No event: `ScriptableAction_GiveSkillPoint::Execute` and the Lua `GiveSkillPoints` only add the points.
//!
//! Reaching level 10 (`ExperienceLevelControl::AddExperience`, only for the main player) unlocks tutorial page 20
//! with its tip (`GameEngine::UnlockTutorialPage`): [`LEVEL_TEN_TUTORIAL`].
use crate::combat::MonsterKilled;
use crate::prelude::*;
use gd_game_core::combat::Combatant;
use gd_game_core::data::GameData;
use gd_game_core::player::{Player, PlayerSet, ProfileDirty};
use gd_game_core::progress::{LeveledUp, PlayerProgress, PointsGained};
use gd_game_core::rules::CombatRules;
use gd_game_core::session::LoadedCharacter;
use gd_game_core::story::StoryEffect;

pub struct ProgressPlugin;

impl Plugin for ProgressPlugin {
    fn build(&self, app: &mut App) {
        app.add_msg::<LeveledUp>()
            .add_msg::<PointsGained>()
            .add_systems(
                Update,
                (
                    // A `Player` outside a session must not build a new character's progress.
                    init_progress.run_if(resource_exists::<gd_game_core::session::SessionReady>),
                    kill_experience
                        .run_if(resource_exists::<CombatRules>)
                        .run_if(resource_exists::<PlayerProgress>),
                    story_progress
                        .run_if(resource_exists::<CombatRules>)
                        .run_if(resource_exists::<PlayerProgress>),
                )
                    .chain()
                    .after(PlayerSet)
                    .before(crate::player::rebuild_profile),
            );
    }
}

pub(crate) type LevelUpOut<'w> = (
    MessageWriter<'w, LeveledUp>,
    MessageWriter<'w, PointsGained>,
    MessageWriter<'w, crate::tutorials::UnlockTutorial>,
);

/// The tutorial page unlocked on reaching level 10.
pub const LEVEL_TEN_TUTORIAL: u32 = 0x14;

pub(crate) type LevelUpQuery<'w, 's> =
    Query<'w, 's, (Entity, &'static mut Combatant), With<Player>>;

pub fn init_progress(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    progress: Option<Res<PlayerProgress>>,
    loaded: Option<Res<LoadedCharacter>>,
    players: Query<(), With<Player>>,
) {
    if progress.is_some() || players.is_empty() {
        return;
    }
    let p = PlayerProgress::from_save(loaded.as_deref());
    #[cfg(feature = "dev")]
    let p = {
        let mut p = p;
        if let Some(xp) = hooks.gameplay.xp {
            p.progress.experience = xp;
        }
        p
    };
    commands.insert_resource(p);
}

/// `PlayerManagerServer::HandleBonus` suppresses the base XP reward for monsters flagged
/// `InEndlessDungeon`. Other kills use the player's damage share, then the altar and personal XP bonuses. The
/// bonus reaches `Character::TakeBonus` with source 0, which receives the experience only while
/// `Character::IsAlive`: a kill after the player's death (a pet's, a damage over time) gives none, though the
/// notification texts still show (`PlayerManagerServer::SendExperienceNotification`).
#[allow(clippy::too_many_arguments)]
pub fn kill_experience(
    mut events: MessageReader<MonsterKilled>,
    mut commands: Commands,
    data: Res<GameData>,
    rules: Res<CombatRules>,
    mut progress: ResMut<PlayerProgress>,
    session: crate::session::Session,
    mut players: LevelUpQuery,
    mut leveled: LevelUpOut,
    (spots, mut texts, mut cinematic): (
        Query<(Entity, &Transform), With<gd_game_core::player::Player>>,
        MessageWriter<crate::floating::FloatingText>,
        MessageWriter<gd_game_core::story::CinematicText>,
    ),
    (credit, attackers, dungeon_monsters, dead): (
        crate::combat::KillCredit,
        Query<&gd_game_core::combat::Attackers>,
        Query<(), With<crate::monsters::InEndlessDungeon>>,
        Query<
            (),
            (
                With<gd_game_core::player::Player>,
                With<gd_game_core::combat::Dead>,
            ),
        >,
    ),
) {
    for ev in events.read() {
        // Only the player's or his pets' kills, DoTs included ([`crate::combat::KillCredit`]).
        let share = spots
            .single()
            .and_then(|(p, _)| attackers.get(ev.entity).ok().map(|a| a.share(p)))
            .unwrap_or(0.0);
        let xp = if credit.of(ev) && !dungeon_monsters.contains(ev.entity) {
            gd_sim::progress::experience_reward(
                &data.db,
                &ev.record,
                ev.level,
                progress.progress.level,
                session.mode(),
            )
        } else {
            0
        };
        let xp = (xp as f32 * share) as i64 as u32;
        // + round(xp × `GetAscendantExperienceMod`), 0 in the Shattered Realm's dungeon and treasure rooms.
        let xp = gd_sim::ascendant::apply_bonus(xp as u64, session.ascendant().experience) as _;
        if xp > 0 {
            info!("{}: {xp} xp", ev.record.rsplit('/').next().unwrap_or(""));
        }
        if let Some((p, tf)) = spots.single()
            && let Some(t) = crate::floating::FloatingText::experience(
                &data.db,
                p,
                tf.translation,
                &ev.record,
                xp as u64,
            )
        {
            texts.write(t);
            // Cinematic text (type 5).
            let hero = data
                .db
                .get(&ev.record)
                .is_some_and(|r| r.str("monsterClassification") == Some("Hero"));
            cinematic.write(gd_game_core::story::CinematicText {
                head: if hero {
                    "tagHeroKilled"
                } else {
                    "tagBossKilled"
                }
                .into(),
                sub: "tagXPAwarded".into(),
                sub_args: vec![gd_game_core::floating::TextArg::Num(xp as f32)],
                kind: 5,
                front: false,
            });
        }
        if !dead.is_empty() {
            continue;
        }
        let gained = progress
            .progress
            .add_experience(&rules.0.levels, xp, xp_bonus(&players));
        if gained > 0 {
            level_up(
                gained,
                &progress,
                &rules,
                &mut players,
                &mut leveled,
                &mut commands,
            );
        }
    }
}

/// `Character::ReceiveExperience`: every experience gain takes
/// (int)(xp × `CharAttributeAccumulator::GetValue(55)` % + 0.5) more.
pub(crate) fn xp_bonus(players: &LevelUpQuery) -> f32 {
    players
        .iter()
        .next()
        .map_or(0.0, |p| p.1.profile.sheet.experience_bonus)
}

/// Story rewards that change progress (`ScriptableAction_Give*`, Lua `Player:Give*`): experience, levels, money
/// (negative amounts take money, never below 0) and points. Experience goes straight to the client
/// (`GameEngine::CharacterExperienceOutbound`, source 2, taken even while dead): [`xp_bonus`] only, no damage
/// share or ascendant modifier.
pub fn story_progress(
    mut events: MessageReader<StoryEffect>,
    mut commands: Commands,
    rules: Res<CombatRules>,
    mut progress: ResMut<PlayerProgress>,
    mut players: LevelUpQuery,
    mut leveled: LevelUpOut,
) {
    use gd_story::story::Effect;
    for ev in events.read() {
        match &ev.0 {
            Effect::GiveExperience(xp) => {
                let gained =
                    progress
                        .progress
                        .add_experience(&rules.0.levels, *xp, xp_bonus(&players));
                if gained > 0 {
                    level_up(
                        gained,
                        &progress,
                        &rules,
                        &mut players,
                        &mut leveled,
                        &mut commands,
                    );
                }
            }
            Effect::GiveLevels(n) => {
                let gained = progress
                    .progress
                    .give_levels(&rules.0.levels, *n, xp_bonus(&players));
                if gained > 0 {
                    level_up(
                        gained,
                        &progress,
                        &rules,
                        &mut players,
                        &mut leveled,
                        &mut commands,
                    );
                }
            }
            Effect::GiveMoney(n) => crate::loot::add_gold(&mut progress.gold, *n),
            // No event 49 (the difficulty unlock sends its own).
            Effect::GiveSkillPoints(n) => progress.progress.skill_points += *n as i32,
            Effect::GiveAttributePoints(n) => {
                progress.progress.attribute_points += *n as i32;
                leveled.1.write(PointsGained {
                    attribute: true,
                    ..default()
                });
            }
            _ => {}
        }
    }
}

/// After `gained` levels: marks the player [`ProfileDirty`] and sends event 49 when one of the levels gave skill
/// points (the `skillModifierPoints` entry min(level − 2, last) > 0). `Character::ReceiveExperience` sets the bio's
/// reload flag, so the next `CharacterBio::Update` refills life, energy and constitution: life in
/// [`crate::player::rebuild_profile`] (it sets the new maximum on [`LeveledUp`]), energy in
/// [`crate::loot::refill_energy`], constitution in [`crate::constitution`].
pub(crate) fn level_up(
    gained: i32,
    progress: &PlayerProgress,
    rules: &CombatRules,
    players: &mut LevelUpQuery,
    out: &mut LevelUpOut,
    commands: &mut Commands,
) {
    let level = progress.progress.level;
    if (level - gained + 1..=level).contains(&10) {
        out.2
            .write(crate::tutorials::UnlockTutorial(LEVEL_TEN_TUTORIAL));
    }
    info!(
        "level up: {level} ({} attribute, {} skill points unspent)",
        progress.progress.attribute_points, progress.progress.skill_points
    );
    let table = &rules.0.levels.skill_points;
    let skill = !table.is_empty()
        && (level - gained + 1..=level)
            .any(|l| table[((l - 2).max(0) as usize).min(table.len() - 1)] > 0);
    if let Some((player, _)) = players.single_mut() {
        // Through ProfileDirty, not inline, so a challenge area's mutators apply.
        commands.entity(player).put(ProfileDirty);
        out.0.write(LeveledUp {
            player,
            level,
            gained: gained as u32,
        });
        if skill {
            out.1.write(PointsGained {
                skill: true,
                ..default()
            });
        }
    }
}
