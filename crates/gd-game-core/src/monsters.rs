//! The [`Monster`] component (record, level, proxy slot) and the [`FactionPack`] every creature's record
//! gives it. Spawning, AI and session state are gd-game's `monsters`.
use crate::prelude::*;

#[derive(Component, Clone, Debug)]
pub struct Monster {
    pub record: String,
    pub level: i32,
    /// (level, proxy entity, index in its spawn list).
    pub slot: (usize, u32, usize),
}

/// A monster's faction pack (`FactionPack::Load`): its own faction (`myFaction`) and, per faction (keyed like
/// [`gd_rules::faction::KEYS`]), only what `IsFriend` reads of its value: non-zero and negative. Plain 16 bytes, so
/// a copy per side lookup costs less than an `Arc` clone and `IsFoe` touches no pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        let mine = pack
            .str("myFaction")
            .and_then(crate::factions::index_of_name)?;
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
