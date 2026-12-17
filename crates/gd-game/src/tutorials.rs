//! Unlocked tutorial pages (`player.gdc` block 15: page numbers in unlock order).
//!
//! `GameEngine::UnlockTutorialPage`: a page not yet unlocked is appended; with its `show` flag the
//! engine sends event 54 ([`TutorialTip`]). Callers include scripts, riftgate binding, character entry and death,
//! constitution regeneration and depletion, shrine discovery, faction rank, level ten, loot, Shattered Realm
//! boss completion, devotion and the loot filter.
//! The engine's unlocked set is a 75-bit set (`GameEngine::ResetTutorialState` sizes it, `UnlockAllTutorials` loops
//! over it): `UnlockTutorialPage` and `ShowTutorialPage` ignore a page at or past [`PAGE_COUNT`].
use crate::prelude::*;

/// The engine's tutorial page count.
pub const PAGE_COUNT: u32 = 75;

#[derive(Default, Clone, PartialEq)]
pub struct TutorialPages {
    pub pages: Vec<u32>,
}
anvil_ecs::resources!(TutorialPages);

/// Unlocks a tutorial page (`GameEngine::UnlockTutorialPage`).
#[derive(Clone, Copy, PartialEq)]
pub struct UnlockTutorial(pub u32);
anvil_ecs::messages!(UnlockTutorial);

/// The engine's event 54: a page was just unlocked.
#[derive(Clone, Copy, PartialEq)]
pub struct TutorialTip(pub u32);
anvil_ecs::messages!(TutorialTip);

/// The pages from the loaded character once the player exists.
pub fn init_tutorials(
    mut commands: Commands,
    pages: Option<Res<TutorialPages>>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    players: Query<(), With<gd_game_core::player::Player>>,
) {
    if pages.is_some() || players.is_empty() {
        return;
    }
    commands.insert_resource(TutorialPages {
        pages: loaded
            .map(|c| c.0.tutorials.pages.clone())
            .unwrap_or_default(),
    });
}

/// Applies [`UnlockTutorial`] and the scripts' `UnlockTutorial`.
pub fn unlock_tutorials(
    mut pages: ResMut<TutorialPages>,
    mut unlocks: MessageReader<UnlockTutorial>,
    mut story: MessageReader<gd_game_core::story::StoryEffect>,
    mut tips: MessageWriter<TutorialTip>,
) {
    let scripted = story.read().filter_map(|e| match e.0 {
        gd_story::story::Effect::UnlockTutorial(p) => Some(p),
        _ => None,
    });
    for p in unlocks.read().map(|u| u.0).chain(scripted) {
        if p < PAGE_COUNT && !pages.pages.contains(&p) {
            pages.pages.push(p);
            tips.write(TutorialTip(p));
        }
    }
}

pub struct TutorialsPlugin;

impl Plugin for TutorialsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<UnlockTutorial>()
            .add_message::<TutorialTip>()
            .add_systems(
                Update,
                (
                    init_tutorials
                        .after(gd_game_core::player::PlayerSet)
                        .run_if(resource_missing::<TutorialPages>),
                    unlock_tutorials
                        .run_if(resource_exists::<TutorialPages>)
                        .after(crate::riftgates::RiftgateStage::Bind),
                )
                    .chain(),
            );
    }
}
