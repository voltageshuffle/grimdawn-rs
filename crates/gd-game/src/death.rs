//! The death penalty: dying costs experience (`experienceformulas.dbr` `deathPenaltyEquation` at the player's
//! level, rounded `(int)(v + 0.5)` then clamped to the integers `deathPenaltyMin/Max`, `GameEngine::GetPlayerDeathExperiencePenalty`), registered for redemption (`GameEngine::RegisterExperienceLoss`). A
//! gravestone (`records/ui/inworld/gravemarker.dbr`) marks the spot; using it gives back loss ×
//! `RedemptionMultiplier` (`GameEngine::PlayerExperienceRedemption`, received as source 1: the experience bonus
//! applies, the celestial powers gain nothing, [`gd_sim::progress::Progress::redeem_experience`]) and removes it; levels
//! gained go through `progress::level_up`. Dying again replaces the stone and the registered loss.
//!
//! `Player::CharacterIsDying`: experience never drops below the start of the current level
//! ([`gd_sim::progress::Progress::level_start`]), and the registered loss is what was actually taken: nothing at
//! the maximum level, where `ExperienceLevelControl::AddExperience` keeps the total at that floor. The stone
//! comes whatever the loss (`ControllerPlayer::CharacterIsDying` → `GameEngine::CreateGravestone`; a zero one
//! redeems nothing). The registered loss lives only in `GameEngine` (never saved), so after a
//! reload the engine's stone gives nothing back. The stone is not saved either: it is a `GameEngine` list entry
//! (`GameEngine::CreateGravestoneNetHook`) that no save writer serialises, so it lasts the loaded game.
//!
//! Softcore characters come back at the difficulty's current respawn point (`Player::GetClosestRespawnPoint`):
//! `PlayerStart` holds that point and `combat::dead_bodies` moves the body there.
//!
//! Deaths count into the save's play stats ([`crate::play_stats::PlayCounts`]). Hardcore
//! (`ControllerPlayer::CharacterIsDying`): the penalty and the stone happen as usual, the death count goes up, the
//! game saves at once and shows the Game Over dialog (`tagGameOver`); no respawn. There is no "dead" save flag:
//! the character list shows a hardcore character with a non-zero death count as dead.
//!
//! The main player's respawn (`ControllerPlayer::RespawnMe`) unlocks tutorial page [`RESPAWN_TUTORIAL`].
use crate::prelude::*;
use gd_game_core::combat::Dead;
use gd_game_core::data::GameData;
use gd_game_core::player::Player;
use gd_game_core::progress::PlayerProgress;
use gd_game_core::rules::CombatRules;
use gd_game_core::session::{LoadedCharacter, is_hardcore};

pub struct DeathPlugin;

impl Plugin for DeathPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                on_death
                    .run_if(resource_exists::<PlayerProgress>)
                    .run_if(resource_exists::<CombatRules>)
                    // A hardcore death saves on `Added<Dead>`; the file must carry this death's count/penalty.
                    .before(crate::save::SaveStage::Save),
                use_grave
                    .run_if(resource_exists::<PlayerProgress>)
                    .run_if(resource_exists::<CombatRules>)
                    .before(crate::player::rebuild_profile),
                respawn_tutorial,
            )
                .chain()
                .after(gd_game_core::player::PlayerSet),
        );
        #[cfg(feature = "dev")]
        app.add_systems(
            Update,
            (test_die, test_god)
                .chain()
                .before(on_death)
                .after(gd_game_core::player::PlayerSet),
        );
    }
}

/// The tutorial page a respawn unlocks.
pub const RESPAWN_TUTORIAL: u32 = 0x17;

pub const GRAVE: &str = "records/ui/inworld/gravemarker.dbr";
const FORMULAS: &str = "records/game/experienceformulas.dbr";

#[derive(Component)]
pub struct Gravestone {
    /// Experience given back when used.
    pub redeem: u64,
}

/// The experience a death at `level` costs (before the level-start floor).
pub fn death_penalty(db: &gd_formats::vfs::Database, level: i32) -> u64 {
    let Some(r) = db.get(FORMULAS) else { return 0 };
    let l = level as f32;
    let v = r
        .str("deathPenaltyEquation")
        .and_then(|e| {
            gd_sim::stats::record_expr_slots(r, "deathPenaltyEquation", e, &|n| {
                (n.eq_ignore_ascii_case("playerLevel")
                    || n.eq_ignore_ascii_case("currentPlayerLevel"))
                .then_some(0)
            })
        })
        .map(|e| e.eval_slots(&[l]))
        .unwrap_or(0.0);
    // `GameEngine::GetPlayerDeathExperiencePenalty`: `(int)(max(v, 0) + 0.5)`, then `min(max(n, min), max)`.
    let (lo, hi) = (
        r.i32("deathPenaltyMin").unwrap_or(0) as i64,
        r.i32("deathPenaltyMax").unwrap_or(i32::MAX) as i64,
    );
    ((v.max(0.0) + 0.5) as i64).max(lo).min(hi).max(0) as u64
}
/// The player died: the death penalty, and a gravestone where it fell holding the redeemable part (replacing an
/// earlier one).
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn on_death(
    mut commands: Commands,
    died: Query<&Transform, (With<Player>, Added<Dead>)>,
    mut progress: ResMut<PlayerProgress>,
    rules: Res<CombatRules>,
    graves: Query<Entity, With<Gravestone>>,
    data: Res<GameData>,
    mut stats: ResMut<crate::play_stats::PlayCounts>,
    loaded: Option<Res<LoadedCharacter>>,
    choice: Res<gd_game_core::session::Choice>,
) {
    let Some(tf) = died.single() else {
        return;
    };
    stats.deaths += 1;
    if is_hardcore(loaded.as_deref(), &choice) {
        info!("death: the hardcore character is dead");
    }
    let p = &mut progress.progress;
    let start = gd_sim::progress::Progress::level_start(&rules.0.levels, p.level);
    let loss = death_penalty(data.db, p.level).min(p.experience.saturating_sub(start));
    p.experience -= loss;
    let mult = data
        .db
        .get(FORMULAS)
        .and_then(|r| r.f32("RedemptionMultiplier"))
        .unwrap_or(0.5);
    let redeem = (loss as f32 * mult) as u64;
    info!("death: lost {loss} experience ({redeem} recoverable at the gravestone)");
    for g in &graves {
        commands.entity(g).try_despawn();
    }
    // No gravestone in the Crucible (`ControllerPlayer::CharacterIsDying` creates it only when
    // `GameInfo::GetMode() != 1`).
    if choice.survival.is_some() {
        return;
    }
    let tf = Transform::from_translation(tf.translation);
    commands.spawn((
        tf,
        GlobalTransform::from(tf),
        Gravestone { redeem },
        crate::player_orders::Interactable::fixed(0.5),
    ));
}

/// `ControllerPlayer::RespawnMe`: the player's [`Dead`] ended with the respawn.
pub fn respawn_tutorial(
    mut respawned: RemovedComponents<Dead>,
    players: Query<(), With<Player>>,
    mut tutorial: MessageWriter<crate::tutorials::UnlockTutorial>,
) {
    for e in respawned.read() {
        if players.contains(e) {
            tutorial.write(crate::tutorials::UnlockTutorial(RESPAWN_TUTORIAL));
        }
    }
}

#[allow(clippy::too_many_arguments)] // the engine system params
pub fn use_grave(
    profiles: Res<Profiles>,
    mut commands: Commands,
    graves: Query<(&GlobalTransform, &Gravestone)>,
    // The player's radius comes from `sheet`: a second `Combatant` fetch would conflict with it.
    mut players: Query<
        (
            &Transform,
            &mut crate::movement::MovePath,
            &mut crate::player_orders::InteractTarget,
        ),
        (With<Player>, Without<Dead>),
    >,
    mut sheet: crate::progress::LevelUpQuery,
    mut leveled: crate::progress::LevelUpOut,
    mut progress: ResMut<PlayerProgress>,
    rules: Res<CombatRules>,
    data: Res<GameData>,
) {
    let Some((ptf, mut path, mut interact)) = players.single_mut() else {
        return;
    };
    let Some(player_radius) = sheet.single().map(|(_, cb)| cb.radius) else {
        return;
    };
    let Some(e) = interact.0 else { return };
    let Ok((gt, g)) = graves.get(e) else {
        return;
    };
    let range = gd_game_core::combat::fixed_use_range(
        data.db.get(GRAVE),
        player_radius,
        path.points.is_empty(),
    );
    if ptf.translation.distance(gt.translation()) > range {
        return;
    }
    interact.0 = None;
    path.points.clear();
    // `GameEngine::PlayerExperienceRedemption` → `Character::TakeBonus` → `Character::ReceiveExperience` (source 1):
    // the experience bonus applies, the celestial powers get nothing.
    let bonus = crate::progress::xp_bonus(&profiles, &sheet);
    let redeem = g.redeem.min(u32::MAX as u64) as u32;
    let gained = progress
        .progress
        .redeem_experience(&rules.0.levels, redeem, bonus);
    if gained > 0 {
        crate::progress::level_up(
            gained,
            &progress,
            &rules,
            &mut sheet,
            &mut leveled,
            &mut commands,
        );
    }
    info!(
        "death: recovered {} experience{}",
        g.redeem,
        if gained > 0 { " (level up)" } else { "" }
    );
    static GRAVE_FX: gd_formats::arz::Side<Option<Sym>> = gd_formats::arz::Side::new();
    if let Some(fx) = data
        .db
        .get(GRAVE)
        .and_then(|r| *GRAVE_FX.get_or_fresh(r, || r.str("GraveEffect").map(Sym::new)))
    {
        gd_game_core::visuals::spawn_fx(
            &mut commands,
            &data,
            fx,
            Transform::from_translation(gt.translation()),
        );
    }
    commands.entity(e).try_despawn();
}

#[cfg(feature = "dev")]
pub fn test_god(
    profiles: Res<Profiles>,
    hooks: Res<gd_game_core::hooks::Hooks>,
    mut players: Query<&mut gd_game_core::combat::Combatant, (With<Player>, Without<Dead>)>,
) {
    if let Some(pct) = hooks.gameplay.life_pct {
        for mut cb in &mut players {
            cb.life = profiles[cb.profile].sheet.life * pct * 0.01;
        }
        return;
    }
    if !hooks.gameplay.god {
        return;
    }
    for mut cb in &mut players {
        let max = profiles[cb.profile].sheet.life;
        if cb.life < max {
            cb.life = max;
        }
    }
}

#[cfg(feature = "dev")]
pub fn test_die(
    hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    time: Res<Time>,
    (mut t, mut fresh): (Local<Option<f32>>, gd_game_core::session::NewSession),
    players: Query<Entity, (With<Player>, Without<Dead>)>,
) {
    if fresh.begun() {
        *t = None;
    }
    let Some(secs) = hooks.gameplay.die else {
        return;
    };
    let Some(e) = players.single() else { return };
    let left = t.get_or_insert(secs);
    if *left < 0.0 {
        return;
    }
    *left -= time.delta_secs();
    if *left < 0.0 {
        crate::combat::kill_me(&mut commands, e);
    }
}
