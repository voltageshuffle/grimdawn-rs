use crate::prelude::*;
use gd_sim::progress::Progress;

/// The player gained levels (profile rebuilt at `level` with full life; the game refills energy).
#[derive(Clone)]
pub struct LeveledUp {
    pub player: Entity,
    pub level: i32,
    pub gained: u32,
}
anvil_ecs::messages!(LeveledUp);

/// The player was granted unspent points (events 49 / 50); several grants of one frame / level-up are one message.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct PointsGained {
    pub skill: bool,
    pub attribute: bool,
}
anvil_ecs::messages!(PointsGained);

pub struct PlayerProgress {
    pub progress: Progress,
    pub gold: u64,
}
anvil_ecs::resources!(PlayerProgress);

impl PlayerProgress {
    pub fn from_save(loaded: Option<&crate::session::LoadedCharacter>) -> Self {
        let (level, xp, gold, attr_pts, skill_pts) = match loaded {
            Some(c) => (
                c.0.bio.level as i32,
                c.0.bio.experience as u64,
                c.0.info.money as u64,
                c.0.bio.attribute_points as i32,
                c.0.bio.skill_points as i32,
            ),
            None => (1, 0, 0, 0, 0),
        };
        PlayerProgress {
            progress: Progress {
                level: level.max(1),
                experience: xp,
                attribute_points: attr_pts,
                skill_points: skill_pts,
                power_xp: 0,
            },
            gold,
        }
    }
}
