//! The [`Monster`] component (record, level, proxy slot), the [`FactionPack`] every creature's record gives it,
//! the worn gear ([`Worn`]), what each proxy spawned this session ([`ProxyStates`]) and the player's faction
//! resolvers ([`is_foe`], [`player_pack`]). Spawning and AI are gd-game's `monsters`.
use crate::factions::PlayerFactions;
use crate::prelude::*;
use anvil_platform::collections::HashMap;

/// Items a monster wears (`Character::LoadLoot`): they count in its combat profile and drop on
/// death unless Broken.
pub struct Worn {
    pub items: Vec<gd_formats::save::item::Item>,
    pub resolved: Vec<gd_sim::items::ResolvedItem>,
}
anvil_ecs::components!(Worn);

#[derive(Clone)]
pub struct MonsterState {
    pub record: Sym,
    /// The record's classification ([`MonsterInfo::class`]), resolved when the state is made.
    pub class: Class,
    pub level: i32,
    pub position: Vec3,
    pub yaw: f32,
    pub variant: u32,
    pub alive: bool,
    /// Held back by an ambush proxy until it releases it.
    pub pending: bool,
    /// A level placement's scale; None: the record's.
    pub scale: Option<f32>,
    /// `Character.inEndlessDungeon`: the monster's level (region) is in the Shattered Realm dungeon when its level
    /// populates (`Monster::InitialUpdate`; a pool's `ProxyPool::CreateEntry` sets it too). Kept with the state like
    /// `Monster::RestoreState` keeps it.
    pub in_dungeon: bool,
}

/// A monster flagged `Character.inEndlessDungeon`: its game balance reads the dungeon's adjustment pak instead of
/// the altar's Ascendant paks ([`gd_sim::actor::monster_full`]). Spawned from [`MonsterState::in_dungeon`]; a summon
/// and a death actor inherit it from the monster that made them (the engine tests the region at
/// `Monster::InitialUpdate`, where they appear). A story-spawned monster (`spawn_story_proxy`) is tested the same
/// way, by the map region holding its position (gd-game's `monsters::in_dungeon_at`).
pub struct InEndlessDungeon;
anvil_ecs::components!(InEndlessDungeon);

/// What each proxy (level, entity index) spawned this session.
#[derive(Default)]
pub struct ProxyStates(pub HashMap<(usize, u32), Vec<MonsterState>>);
anvil_ecs::resources!(ProxyStates);

const PLAYER_PACK: &str = "records/controllers/factions/faction_player.dbr";

/// Whether the player treats `record` as a foe (`FactionManager::IsFoe`): the creature's faction
/// is its `factions` pack's `myFaction` (no pack: never a foe); the player's own value for that
/// faction decides when non-zero (foe below 0), else the creature pack's `factionPlayer` does.
pub fn is_foe(
    db: &gd_formats::vfs::Database,
    factions: Option<&PlayerFactions>,
    record: &str,
) -> bool {
    let Some(pack) = db.get(record).and_then(|r| {
        r.str("factions")
            .filter(|p| !p.is_empty())
            .and_then(|p| db.get(p))
    }) else {
        return false;
    };
    let Some(t) = pack.str("myFaction").and_then(gd_rules::faction::type_of) else {
        return false;
    };
    let mine = player_value(db, factions, t);
    if mine != 0.0 {
        return mine < 0.0;
    }
    pack.f32("factionPlayer").unwrap_or(0.0) < 0.0
}

/// The player's value for faction `t`: the session's, else the player record's pack.
pub fn player_value(
    db: &gd_formats::vfs::Database,
    factions: Option<&PlayerFactions>,
    t: usize,
) -> f32 {
    let saved = factions.and_then(|f| f.list.get(t).map(|x| x.value));
    saved.unwrap_or_else(|| {
        let key = gd_rules::faction::KEYS.get(t).copied().unwrap_or_default();
        db.get(PLAYER_PACK).and_then(|p| p.f32(key)).unwrap_or(0.0)
    })
}

/// The player's faction pack as `Monster::JoinMe` copies it onto a monster joining him: the
/// player record pack's `myFaction` and the player's values.
pub fn player_pack(
    db: &gd_formats::vfs::Database,
    factions: Option<&PlayerFactions>,
) -> FactionPack {
    FactionPack::new(
        db.get(PLAYER_PACK)
            .and_then(|p| p.str("myFaction").and_then(gd_rules::faction::type_of))
            .unwrap_or(0),
        |t| player_value(db, factions, t),
    )
}

/// Creatures that are not the player's foes: plain NPCs that cannot be attacked, unless they
/// fight (gd-game's `monsters::is_fighter`).
pub fn is_friendly(
    db: &gd_formats::vfs::Database,
    factions: Option<&PlayerFactions>,
    record: &str,
) -> bool {
    !is_foe(db, factions, record)
}

#[derive(Clone)]
pub struct Monster {
    pub record: Sym,
    pub level: i32,
    /// (level, proxy entity, index in its spawn list).
    pub slot: (usize, u32, usize),
}
anvil_ecs::components!(Monster);

/// A monster's faction pack (`FactionPack::Load`): its own faction (`myFaction`) and, per faction (keyed like
/// [`gd_rules::faction::KEYS`]), only what `IsFriend` reads of its value: non-zero and negative. Plain 16 bytes, so
/// a copy per side lookup costs less than an `Arc` clone and `IsFoe` touches no pointer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FactionPack {
    /// Bit `t` (t < 47): the value for faction `t` is non-zero. Bits 48..: `myFaction + 1` (never 0).
    nz: core::num::NonZeroU64,
    /// Bit `t`: the value for faction `t` is below 0.
    neg: u64,
}

impl FactionPack {
    pub fn of(db: &gd_formats::vfs::Database, record: &str) -> Option<Self> {
        Self::of_pack(db, db.get(record)?.str("factions")?)
    }

    /// The pack of the faction pack record `pack` (empty: none).
    pub fn of_pack(db: &gd_formats::vfs::Database, pack: &str) -> Option<Self> {
        let pack = Some(pack)
            .filter(|p| !p.is_empty())
            .and_then(|p| db.get(p))?;
        let mine = pack.str("myFaction").and_then(gd_rules::faction::type_of)?;
        Some(Self::new(mine, |t| {
            pack.f32(gd_rules::faction::KEYS[t]).unwrap_or(0.0)
        }))
    }

    /// A pack of faction `mine` with `value(t)` for each of the 47 factions.
    pub fn new(mine: usize, mut value: impl FnMut(usize) -> f32) -> Self {
        let (mut nz, mut neg) = ((mine as u64 + 1) << 48, 0u64);
        for t in 0..gd_rules::faction::KEYS.len() {
            let v = value(t);
            nz |= u64::from(v != 0.0) << t;
            neg |= u64::from(v < 0.0) << t;
        }
        Self {
            // SAFETY: `mine + 1 >= 1` sits in bits 48..
            nz: unsafe { core::num::NonZeroU64::new_unchecked(nz) },
            neg,
        }
    }

    /// The pack's own faction index (`myFaction`).
    #[inline]
    pub fn mine(&self) -> usize {
        (self.nz.get() >> 48) as usize - 1
    }

    /// `FactionManager::IsFriend`: friends when the other's faction is its own; for a faction index
    /// above 46 (invisible) always; else its value for the other's faction decides when non-zero
    /// (friend from 0 up), else the other's value for its faction (friend unless below 0).
    #[inline]
    pub fn is_friend(&self, other: &FactionPack) -> bool {
        let (me, t) = (self.mine(), other.mine());
        if t == me {
            return true;
        }
        if t <= 0x2E {
            if (self.nz.get() >> t) & 1 != 0 {
                return (self.neg >> t) & 1 == 0;
            }
            if (other.neg >> me) & 1 != 0 {
                return false;
            }
        }
        true
    }

    /// `FactionManager::IsFoe`: the asker's value for the other's faction decides when non-zero
    /// (foe below 0), else the other's value for the asker's faction.
    #[inline]
    pub fn is_foe(&self, other: &FactionPack) -> bool {
        !self.is_friend(other)
    }

    /// `IsFoe` between two creatures' packs: one without a pack is nobody's foe (PORT: the engine's
    /// pack of a record without `factions` is not traced).
    #[inline]
    pub fn foes(me: &Option<Self>, other: &Option<Self>) -> bool {
        match (me, other) {
            (Some(a), Some(b)) => a.is_foe(b),
            _ => false,
        }
    }
}

/// A record's `monsterClassification` (`GameEngine::ResolveMonsterClassificationEnum`; an unknown string is
/// Common).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Class {
    #[default]
    Common,
    Champion,
    Hero,
    Boss,
    Quest,
    SuperBoss,
}

impl Class {
    pub fn of(name: &str) -> Self {
        match name {
            "Champion" => Self::Champion,
            "Hero" => Self::Hero,
            "Boss" => Self::Boss,
            "Quest" => Self::Quest,
            "SuperBoss" => Self::SuperBoss,
            _ => Self::Common,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Common => "Common",
            Self::Champion => "Champion",
            Self::Hero => "Hero",
            Self::Boss => "Boss",
            Self::Quest => "Quest",
            Self::SuperBoss => "SuperBoss",
        }
    }

    /// Boss, Quest or SuperBoss.
    #[inline]
    pub fn is_boss(self) -> bool {
        matches!(self, Self::Boss | Self::Quest | Self::SuperBoss)
    }

    /// The faction pack's class column ([`KillPack`]): Common, Champion, Hero, and Boss for every boss kind.
    #[inline]
    pub fn pack_class(self) -> usize {
        match self {
            Self::Common => 0,
            Self::Champion => 1,
            Self::Hero => 2,
            _ => 3,
        }
    }
}

/// The faction pack class names of [`Class::pack_class`]; the record keys spell them as `killPenalty<Name>` and
/// `<name>KillPenaltyReduction…`.
pub const PACK_CLASSES: [&str; 4] = ["Common", "Champion", "Hero", "Boss"];

/// The rank names `GameEngine::GetFactionLevelValue` picks `factionValue1..8` by, in order (any case).
pub const RANKS: [&str; 8] = [
    "nemesis",
    "hated",
    "despised",
    "tolerated",
    "friendly",
    "respected",
    "honored",
    "revered",
];

/// A reputation reduction past a rank: `factionValue<rank>` (the index into [`RANKS`] + 1 as `rank`, 0: none)
/// and the fraction cut.
#[derive(Clone, Copy, Default)]
pub struct RankCut {
    pub rank: u8,
    pub reduction: f32,
}

/// What a kill adjusts in the killer's reputation (`FactionPack::Adjust`), per [`Class::pack_class`].
#[derive(Clone, Copy, Default)]
pub struct KillTier {
    pub penalty: f32,
    pub penalty_cut: RankCut,
    pub gain_cut: RankCut,
    /// `killBonus<n><Class>` of each bonus slot.
    pub bonus: [f32; 3],
}

/// A monster's faction pack as a kill reads it ([`MonsterInfo::pack`]).
#[derive(Clone, Copy)]
pub struct KillPack {
    pub name: &'static str,
    /// The pack record's interned name.
    pub sym: Sym,
    /// `myFaction`.
    pub me: Option<usize>,
    pub tiers: [KillTier; 4],
    /// The first `bonus_len` slots' `killBonus<n>Faction`: the engine stops at the first that does not resolve.
    pub bonus_len: usize,
    pub bonus_faction: [usize; 3],
}

/// A monster record's values every kill consumer reads, baked once per record ([`MonsterInfo::of`]).
#[derive(Clone, Copy)]
pub struct MonsterInfo {
    pub class: Class,
    /// `Monster::GiveExperience`: the record's `giveXP` (missing: true).
    pub give_xp: bool,
    /// `experiencePoints`.
    pub xp_points: f32,
    /// The record's `factions` pack (none: it has no reputation effect).
    pub pack: Option<KillPack>,
}

fn rank_index(name: &str) -> u8 {
    RANKS
        .iter()
        .position(|r| r.eq_ignore_ascii_case(name.trim()))
        .map_or(0, |i| i as u8 + 1)
}

impl MonsterInfo {
    /// The baked info of `rec`.
    pub fn of<'a>(
        db: &gd_formats::vfs::Database,
        rec: &'a gd_formats::arz::Record,
    ) -> gd_formats::arz::Derived<'a, Self> {
        static BAKED: gd_formats::arz::Side<MonsterInfo> = gd_formats::arz::Side::new();
        BAKED.get_or_fresh(rec, || Self::bake(db, rec))
    }

    fn bake(db: &gd_formats::vfs::Database, rec: &gd_formats::arz::Record) -> Self {
        let pack = rec.str("factions").and_then(|p| db.get(p)).map(|pack| {
            let mut tiers = [KillTier::default(); 4];
            for (tier, class) in tiers.iter_mut().zip(PACK_CLASSES) {
                let lower = class.to_ascii_lowercase();
                let cut = |start: &str, reduction: &str| RankCut {
                    rank: pack
                        .str(&anvil_platform::format!(lower, start))
                        .map_or(0, rank_index),
                    reduction: pack
                        .f32(&anvil_platform::format!(lower, reduction))
                        .unwrap_or(0.0),
                };
                tier.penalty = pack
                    .f32(&anvil_platform::format!("killPenalty", class))
                    .unwrap_or(0.0);
                tier.penalty_cut = cut("KillPenaltyReductionStart", "KillPenaltyReduction");
                tier.gain_cut = cut("MonsterGainReductionStart", "MonsterGainReduction");
                for (n, b) in tier.bonus.iter_mut().enumerate() {
                    *b = pack
                        .f32(&anvil_platform::format!("killBonus", n + 1, class))
                        .unwrap_or(0.0);
                }
            }
            let mut bonus_faction = [0; 3];
            let mut bonus_len = 0;
            while bonus_len < 3 {
                let Some(i) = pack
                    .str(&anvil_platform::format!(
                        "killBonus",
                        bonus_len + 1,
                        "Faction"
                    ))
                    .and_then(gd_rules::faction::type_of)
                else {
                    break;
                };
                bonus_faction[bonus_len] = i;
                bonus_len += 1;
            }
            KillPack {
                name: pack.name,
                sym: Sym::new(pack.name),
                me: pack.str("myFaction").and_then(gd_rules::faction::type_of),
                tiers,
                bonus_len,
                bonus_faction,
            }
        });
        Self {
            class: Class::of(rec.str("monsterClassification").unwrap_or_default()),
            give_xp: rec.f32("giveXP").is_none_or(|v| v != 0.0),
            xp_points: rec.f32("experiencePoints").unwrap_or(0.0),
            pack,
        }
    }
}
