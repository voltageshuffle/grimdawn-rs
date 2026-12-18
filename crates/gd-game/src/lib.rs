//! Headless gameplay: the game's state and rules as ECS components, resources and systems. The actors' systems
//! (movement, combat, skills, AI, pets) are `gd_game_actors`; this one adds the
//! world objects, loot, items, story and saves, and orders its systems against the actors' ones from here.
//! Tests build an `App` with the minimal plugin tuple + [`GameLogicPlugin`] (see `testing`).
//!
//! Binary size: a system with a large body carries `#[inline(never)]`: the ECS inlines a system into both
//! `run_unsafe` and `run_without_applying_deferred`, which would duplicate the body.
// ECS system params are tuples of many queries and resources.
#![allow(clippy::type_complexity, clippy::too_many_arguments)]
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]

#[cfg(test)]
anvil_platform::test_entry!();

pub mod prelude {
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_platform::log::{debug, error, info, warn};
    pub use anvil_platform::math::Float as _;
    pub use anvil_platform::prelude::*;
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::transform::prelude::*;
    pub use anvil_utils::prelude::*;
    pub use gd_formats::sym::Sym;
    pub use gd_formats::sym::{SymMap, SymSet};
    pub use gd_game_core::combat::Profiles;
}

pub mod achievements;
pub mod ascendant;
pub mod breakables;
pub mod buff_bar;
pub mod cauldron;
pub mod character;
pub mod chests;
pub mod compass;
pub mod constitution;
pub mod consumables;
pub mod conversation;
pub mod crafting;
pub mod damage_sectors;
pub mod data;
pub mod day_clock;
pub mod death;
pub mod devotion;
pub mod doors;
pub mod endless;
pub mod entry;
pub mod factions;
pub mod fog;
pub mod illusion;
pub mod inventory;
pub mod item_drop;
pub mod item_style;
pub mod levels;
pub mod loot;
pub mod loot_filter;
pub mod lore;
pub mod monsters;
pub mod nemesis;
pub mod notify;
pub mod npc_controller;
pub mod npc_marks;
pub mod pause;
pub mod play_stats;
pub mod player_orders;
pub mod points;
pub mod progress;
pub mod quest_reward;
pub mod reclamation;
pub mod reflect_link;
pub mod refresh;
pub mod reroll;
pub mod riftgates;
pub mod rules;
pub mod save;
pub mod session;
pub mod sheet_dps;
pub mod stack;
pub mod stash;
pub mod story;
pub mod story_world;
pub mod survival;
pub mod synergy;
#[cfg(feature = "testing")]
pub mod testing;
pub mod trade;
pub mod tutorials;
pub mod unique;
pub mod visuals;

use crate::prelude::*;

/// All headless gameplay systems. Expects a [`gd_game_core::data::GameData`] resource
/// (the game adds [`data::DataPlugin`]; tests insert one).
pub struct GameLogicPlugin;

impl Plugin for GameLogicPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<gd_game_core::session::SessionEpoch>()
            .init_default::<gd_game_core::session::SaveDir>()
            .init_default::<gd_game_actors::nav::Nav>()
            .init_default::<gd_game_core::session::Choice>()
            .init_default::<gd_game_core::session::GameMode>()
            .init_default::<loot::DroppedEpics>()
            .init_default::<gd_game_core::levels::Levels>()
            .init_default::<gd_game_core::creature::BodyCache>()
            .init_default::<gd_game_core::monsters::ProxyStates>()
            .init_default::<monsters::UnifiedPools>()
            .init_default::<gd_game_core::combat::Profiles>()
            .init_default::<gd_game_actors::collision::WorldCollision>()
            .init_default::<gd_game_core::options::GameOptions>()
            .add_systems(First, gd_game_actors::creature::collect_body_loads)
            .add_systems(Update, gd_game_actors::nav::sync_obstacles)
            .add_systems(
                Last,
                (
                    levels::place_loose,
                    levels::despawn_unloaded,
                    gd_game_actors::nav::settle_connectivity,
                ),
            )
            .add_plugins((
                rules::RulesPlugin,
                character::CharacterPlugin,
                gd_game_actors::combat::CombatPlugin,
                story::StoryEffectsPlugin,
                gd_game_actors::player::PlayerStatePlugin,
                player_orders::PlayerOrdersPlugin,
                progress::ProgressPlugin,
                inventory::InventoryPlugin,
                points::PointsPlugin,
                gd_game_actors::movement::MovementPlugin,
                factions::FactionsPlugin,
                visuals::VisualsPlugin,
            ))
            .add_plugins((
                gd_game_actors::casting::CastingPlugin,
                gd_game_actors::pets::PetsPlugin,
                gd_game_actors::monster_skills::MonsterSkillsPlugin,
                gd_game_actors::afflictions::AfflictionsPlugin,
                gd_game_actors::combat::cc_states::CcStatesPlugin,
                gd_game_actors::melee::MeleePlugin,
                gd_game_actors::patrol::PatrolPlugin,
                gd_game_actors::weapon_pool::WeaponPoolPlugin,
                gd_game_actors::secondary::SecondaryPlugin,
                gd_game_actors::shapeshift::ShapeshiftPlugin,
                gd_game_actors::autocast::AutocastPlugin,
                sheet_dps::SheetDpsPlugin,
                gd_game_actors::evade::EvadePlugin,
                monsters::MonstersPlugin,
                loot::LootPlugin,
            ))
            .add_plugins((
                death::DeathPlugin,
                chests::ChestsPlugin,
                breakables::BreakablesPlugin,
                (
                    gd_game_actors::physics_decoration::PhysicsDecorationPlugin,
                    gd_game_actors::ragdoll::RagdollPlugin,
                ),
                doors::DoorsPlugin,
                devotion::DevotionRequestsPlugin,
                devotion::DevotionPlugin,
                (
                    stash::StashPlugin,
                    stack::StackPlugin,
                    item_drop::ItemDropPlugin,
                ),
                (
                    riftgates::RiftgatesPlugin,
                    unique::UniquePlugin,
                    compass::CompassPlugin,
                    quest_reward::QuestRewardPlugin,
                ),
                (
                    consumables::ConsumablesPlugin,
                    constitution::ConstitutionPlugin,
                ),
                (
                    nemesis::NemesisPlugin,
                    gd_game_actors::challenge_areas::ChallengeAreasPlugin,
                    damage_sectors::DamageSectorsPlugin,
                ),
                (
                    trade::TradePlugin,
                    (story::StoryPlugin, story_world::StoryWorldPlugin),
                    conversation::ConversationPlugin,
                    (
                        ascendant::AscendantPlugin,
                        crafting::CraftingPlugin,
                        reroll::RerollPlugin,
                    ),
                    save::SavePlugin,
                ),
            ))
            .add_plugins((
                (
                    cauldron::CauldronPlugin,
                    reclamation::ReclamationPlugin,
                    entry::EntryPlugin,
                    day_clock::DayClockPlugin,
                ),
                gd_game_actors::hotbar::HotbarPlugin,
                lore::LorePlugin,
                gd_game_actors::floating::FloatingTextPlugin,
                pause::PausePlugin,
                gd_game_actors::weapon_sets::WeaponSetsPlugin,
                gd_game_actors::skill_fx::SkillFxPlugin,
                gd_game_actors::combo::ComboPlugin,
                tutorials::TutorialsPlugin,
                gd_game_actors::combat_sounds::CombatSoundsPlugin,
                gd_game_actors::skill_buffs::SkillBuffsPlugin,
                refresh::RefreshPlugin,
                gd_game_actors::waves::WavesPlugin,
                gd_game_actors::line_fan::LineFanPlugin,
                reflect_link::ReflectLinkPlugin,
            ))
            .add_plugins((
                achievements::AchievementsPlugin,
                gd_game_actors::colossus::ColossusPlugin,
                survival::SurvivalPlugin,
                endless::EndlessPlugin,
                gd_game_actors::geysers::GeysersPlugin,
                gd_game_actors::turrets::TurretsPlugin,
                gd_game_actors::patterns::PatternsPlugin,
                gd_game_actors::graeae::GraeaePlugin,
                synergy::SynergyPlugin,
                gd_game_actors::spirit::SpiritPlugin,
            ))
            .add_plugins((
                gd_game_actors::orbit::OrbitPlugin,
                npc_marks::NpcMarksPlugin,
                gd_game_actors::error_vox::ErrorVoxPlugin,
                play_stats::PlayStatsPlugin,
                fog::FogPlugin,
            ))
            .add_systems(Update, story::game_won);
    }
}
