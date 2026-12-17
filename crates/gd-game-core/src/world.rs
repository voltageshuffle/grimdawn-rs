//! World objects that matter to gameplay: training dummies, breakables,
//! chests' identities, described decorations.
//!
//! A described decoration (direction signs, aether crystals, a cave mouth) is
//! a `Decoration` with a `description`: `Actor::Load` sets
//! `IsDescriptionVisible` when `description` is not empty, and
//! `InGameUIActorCapture::CollectCandidates` makes only those hoverable
//! (outlined, named by the tag's text). Such a decoration is not part of the
//! level (`Decoration::GetIsPartOfLevel`): no physics body.
//! PORT: `Decoration`'s subclasses take the flag too; no stock record of one
//! has a description.
use crate::prelude::*;
use anvil_platform::collections::{HashMap, HashSet};

/// A training dummy: never moves, attacks or dies (the Target Dummy and the test arena's dummies). No AI runs on
/// it and its life never drops below 1. PORT: the real dummy relies on its 15 %-life shield alone, so a one-frame
/// burst from above 15 % could kill it; the floor rules that out.
pub struct Dummy;
anvil_ecs::components!(Dummy);

pub const DUMMY_TAG: &str = "tagMiscTargetDummy";

#[derive(Clone, PartialEq, Eq)]
pub struct Described {
    pub tag: &'static str,
}
anvil_ecs::components!(Described);

impl Described {
    pub fn from_record(rec: &gd_formats::arz::Record) -> Option<Self> {
        if rec.class != "Decoration" {
            return None;
        }
        Some(Self {
            tag: rec.str("description")?,
        })
    }
}

#[derive(Default)]
pub struct Broken(pub HashSet<(usize, u32)>);
anvil_ecs::resources!(Broken);

pub struct Breakable {
    pub record: Sym,
    pub key: (usize, u32),
    /// `Destructible::IsTargetable`: whether the cursor picks it as an enemy. Others only break by area damage.
    pub targetable: bool,
}
anvil_ecs::components!(Breakable);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChestKey {
    Level(usize, u32),
    Accessory(usize, u32, usize),
    Story(u32),
}

#[derive(Default)]
pub struct DoorMarker;
anvil_ecs::components!(DoorMarker);

/// An accessory a proxy's pool made: record, position, yaw.
pub type Accessory = (String, Vec3, f32);

/// Session memory: opened chests and what each proxy's accessory pool made.
#[derive(Default)]
pub struct ChestStates {
    pub opened: HashSet<ChestKey>,
    pub accessories: HashMap<(usize, u32), Vec<Accessory>>,
}
anvil_ecs::resources!(ChestStates);

pub struct MapPoint {
    pub record: gd_formats::sym::Sym,
}
anvil_ecs::components!(MapPoint);

/// `SoundPeriodic::Load` / `Update`: a `Decoration`'s periodic sound. Counts down from one period (or a random
/// draw); at 0 plays and re-arms, skipping the play while the previous one still sounds (PORT: its last voice
/// entity being alive stands for `pak.IsPlaying()`).
#[derive(Clone)]
pub struct PeriodicSound {
    pub pak: &'static str,
    period: f32,
    random: Option<(f32, f32)>,
    pub left: f32,
    pub last: Option<Entity>,
}
anvil_ecs::components!(PeriodicSound);

impl PeriodicSound {
    pub fn from_record(rec: &gd_formats::arz::Record) -> Option<Self> {
        let pak = rec.str("periodicSound")?;
        let secs = |k: &str| (rec.f32(k).unwrap_or(0.0) * 1000.0) as i32 as f32 / 1000.0;
        let random = rec
            .bool("randomPeriod")
            .then(|| (secs("randomPeriodMin"), secs("randomPeriodMax")));
        let mut s = Self {
            pak,
            period: secs("soundPeriod"),
            random,
            left: 0.0,
            last: None,
        };
        s.arm();
        Some(s)
    }

    pub fn arm(&mut self) {
        self.left = match self.random {
            Some((lo, hi)) => {
                let (lo, hi) = (lo.min(hi), lo.max(hi));
                // `IGenerate(lo, hi)`: whole milliseconds, both ends inclusive.
                let (a, b) = ((lo * 1000.0) as u32, (hi * 1000.0) as u32);
                (a + crate::rng::u32(..=(b - a))) as f32 / 1000.0
            }
            None => self.period,
        };
    }
}
