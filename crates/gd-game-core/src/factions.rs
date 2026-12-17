//! The player's faction reputation ([`PlayerFactions`], save block 13). The rules that change it are gd-game's
//! `factions`.
use crate::prelude::*;
use gd_formats::save::gdc::Faction;

#[derive(Clone)]
pub struct PlayerFactions {
    pub list: Vec<Faction>,
    /// Bumped on every change.
    pub version: u64,
}
anvil_ecs::resources!(PlayerFactions);

impl PlayerFactions {
    /// `GameEngine::IsFactionPositiveBoosted` / `IsFactionNegativeBoosted`.
    pub fn boosted(&self, i: usize, negative: bool) -> bool {
        self.list.get(i).is_some_and(|f| {
            if negative {
                f.negative_boost != 0.0
            } else {
                f.positive_boost != 0.0
            }
        })
    }

    pub fn value(&self, i: usize) -> f32 {
        self.list.get(i).map_or(0.0, |f| f.value)
    }
}
