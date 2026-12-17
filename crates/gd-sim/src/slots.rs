//! `SlotManager` (Game.dll): the spots around a character that attackers and
//! followers are handed so they spread out instead of piling on one point.
//!
//! Every `Character` owns two: the attack manager (`numAttackSlots`, default
//! 4, mode 0) that `RequestAttackSlot` / `GetMoveToPoint` ask for melee
//! attackers, and the defence manager (`numDefenseSlots`, default 4, mode 1)
//! `RequestDefenseSlot` asks for followers (`Character::Character`,
//! `Character::Load`). A manager is a list of rings around its
//! owner; ring 0 is made by `SetNumSlots` and holds that many slots, ring
//! `i` holds `ring 0's count * (i + 1)` slots (`AddNewRing`). Ring `i` lies at
//! `(i + 1) * spacing` from the owner (`CalculateSlotPosition`), slot `k` at
//! angle `k * 2pi / n` (odd rings shifted by half a step), offset
//! `(cos * d, 0, sin * d)`; positions are recalculated when the spacing or the
//! owner's spot changed (`CalculateSlotPositions`).
//!
//! `SlotManager::RequestSlot`: per ring in order it refreshes the positions,
//! frees the slots held by the requester or by gone / dead characters
//! (`CleanupRing`) and looks for a free slot (`SearchRingForFreeSlot`); free
//! slots are tried nearest to the requester first and the first on the path
//! mesh that the requester `CanMoveTo` (unless `skip_reach`) is taken
//! (`GetPrioritizedSlot`). With every ring full a defence manager (mode 1)
//! with fewer than 3 rings adds a ring and searches it; else
//! `SearchRingForOverrideSlot` offers the occupied slots where the requester
//! is nearer than the occupant (distance squared less radius squared, floored
//! at 0), nearest first, and the winner takes the slot from its occupant, who
//! is told `LostSlot`. No slot found: no position (the game hands back a
//! default `WorldVec3`, which has no region).
//! `ReleaseSlot` frees the id's slots in every ring.
use crate::prelude::*;
use anvil_platform::collections::ArrayVec;

pub trait SlotEnv {
    /// The character `id` if it is alive: its position and radius
    /// (`CleanupRing`'s `IsAlive` and `GetRadius`); None: gone or dead.
    fn body(&self, id: u64) -> Option<([f32; 3], f32)>;
    /// `NavManager::IsPointOnPathMesh`.
    fn on_path_mesh(&self, p: [f32; 3]) -> bool;
    /// `Character::CanMoveTo` for the requester.
    fn can_move_to(&mut self, p: [f32; 3]) -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SlotMode {
    /// Attack slots: the rings are those of `SetNumSlots` only.
    Attack,
    /// Defence slots: up to 3 rings.
    Defense,
}

#[derive(Clone)]
struct Slot {
    /// The character holding it (0: free).
    id: u64,
    pos: [f32; 3],
}

#[derive(Clone)]
struct Ring {
    slots: Vec<Slot>,
    /// The owner's spot the positions were calculated for.
    center: [f32; 3],
    /// The spacing they were calculated for.
    spacing: f32,
}

#[derive(Clone)]
pub struct SlotManager {
    mode: SlotMode,
    /// At most 3: one for [`SlotMode::Attack`], `AddNewRing` stops at 3 for [`SlotMode::Defense`].
    rings: ArrayVec<Ring, 3>,
}

/// A request's result: the spot and the character that lost its slot to it.
#[derive(Clone, Copy, PartialEq)]
pub struct Granted {
    pub pos: [f32; 3],
    pub lost: Option<u64>,
}

fn dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

impl SlotManager {
    pub fn new(mode: SlotMode) -> Self {
        Self {
            mode,
            rings: ArrayVec::new(),
        }
    }

    /// `SetNumSlots`: a single ring of `n` free slots.
    pub fn set_num_slots(&mut self, n: usize) {
        self.rings.clear();
        self.rings.push(Ring {
            slots: vec![
                Slot {
                    id: 0,
                    pos: [0.0; 3]
                };
                n
            ],
            center: [0.0; 3],
            spacing: 0.0,
        });
    }

    /// `ReleaseSlot`.
    pub fn release(&mut self, id: u64) {
        for r in &mut self.rings {
            for s in &mut r.slots {
                if s.id == id {
                    s.id = 0;
                }
            }
        }
    }

    /// `CalculateSlotPosition`.
    fn slot_position(&self, owner: [f32; 3], ring: usize, k: usize, spacing: f32) -> [f32; 3] {
        let n = self.rings[ring].slots.len() as f32;
        let step = core::f32::consts::TAU / n;
        let mut a = k as f32 * step;
        if ring & 1 != 0 {
            a += step * 0.5;
        }
        let d = (ring + 1) as f32 * spacing;
        [owner[0] + a.cos() * d, owner[1], owner[2] + a.sin() * d]
    }

    /// `CalculateSlotPositions`.
    fn calc_positions(&mut self, owner: [f32; 3], ring: usize, spacing: f32) {
        if self.rings[ring].spacing != spacing || self.rings[ring].center != owner {
            self.rings[ring].spacing = spacing;
            self.rings[ring].center = owner;
            for k in 0..self.rings[ring].slots.len() {
                let p = self.slot_position(owner, ring, k, spacing);
                self.rings[ring].slots[k].pos = p;
            }
        }
    }

    /// `CleanupRing`.
    fn cleanup(&mut self, ring: usize, requester: u64, env: &impl SlotEnv) {
        for s in &mut self.rings[ring].slots {
            if s.id != 0 && (s.id == requester || env.body(s.id).is_none()) {
                s.id = 0;
            }
        }
    }

    /// `GetPrioritizedSlot`: the candidate slots (`cand`: the slot's distance key, `None` for a non-candidate) in
    /// (key, index) order, the first on the path mesh (and reachable unless `skip_reach`) is taken. Each round
    /// picks the next smallest key, so no candidate list is built (rings hold a handful of slots).
    fn prioritized<E: SlotEnv>(
        &mut self,
        ring: usize,
        requester: u64,
        skip_reach: bool,
        env: &mut E,
        cand: impl Fn(&Slot, &E) -> Option<f32>,
    ) -> Option<Granted> {
        let order = |a: &(f32, usize), b: &(f32, usize)| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
        let mut last: Option<(f32, usize)> = None;
        loop {
            let mut best: Option<(f32, usize)> = None;
            for (k, s) in self.rings[ring].slots.iter().enumerate() {
                let Some(d) = cand(s, env) else { continue };
                let key = (d, k);
                if last.is_some_and(|l| order(&key, &l).is_le()) {
                    continue;
                }
                if best.is_none_or(|b| order(&key, &b).is_lt()) {
                    best = Some(key);
                }
            }
            let (d, k) = best?;
            let pos = self.rings[ring].slots[k].pos;
            if env.on_path_mesh(pos) && (skip_reach || env.can_move_to(pos)) {
                let prev = core::mem::replace(&mut self.rings[ring].slots[k].id, requester);
                return Some(Granted {
                    pos,
                    lost: (prev != 0).then_some(prev),
                });
            }
            last = Some((d, k));
        }
    }

    /// `SearchRingForFreeSlot`.
    fn search_free(
        &mut self,
        ring: usize,
        req_pos: [f32; 3],
        requester: u64,
        skip_reach: bool,
        env: &mut impl SlotEnv,
    ) -> Option<Granted> {
        self.prioritized(ring, requester, skip_reach, env, |s, _| {
            (s.id == 0).then(|| dist_sq(s.pos, req_pos))
        })
    }

    /// `SearchRingForOverrideSlot`.
    fn search_override(
        &mut self,
        ring: usize,
        req_pos: [f32; 3],
        req_radius: f32,
        requester: u64,
        skip_reach: bool,
        env: &mut impl SlotEnv,
    ) -> Option<Granted> {
        self.prioritized(ring, requester, skip_reach, env, |s, env| {
            if s.id == 0 {
                return None;
            }
            let (opos, orad) = env.body(s.id)?;
            let mine = dist_sq(s.pos, req_pos);
            let theirs = dist_sq(s.pos, opos);
            ((mine - req_radius * req_radius).max(0.0) < (theirs - orad * orad).max(0.0))
                .then_some(mine)
        })
    }

    /// `RequestSlot` (`owner`: the manager's character spot; `spacing`:
    /// `GetTargetDistance` for attack slots, both radii + 0.5 for defence
    /// slots). The requester is alive and `spacing` is non-zero, else none.
    #[allow(clippy::too_many_arguments, reason = "flat request fields")]
    pub fn request(
        &mut self,
        owner: [f32; 3],
        requester: u64,
        req_pos: [f32; 3],
        req_radius: f32,
        spacing: f32,
        skip_reach: bool,
        env: &mut impl SlotEnv,
    ) -> Option<Granted> {
        if spacing == 0.0 || self.rings.is_empty() || env.body(requester).is_none() {
            return None;
        }
        for i in 0..self.rings.len() {
            self.calc_positions(owner, i, spacing);
            self.cleanup(i, requester, &*env);
            if let Some(g) = self.search_free(i, req_pos, requester, skip_reach, env) {
                return Some(g);
            }
        }
        if self.mode == SlotMode::Defense && self.rings.len() < 3 {
            // `AddNewRing`: ring 0's count * (rings + 1) slots.
            let n = self.rings[0].slots.len() * (self.rings.len() + 1);
            self.rings.push(Ring {
                slots: vec![
                    Slot {
                        id: 0,
                        pos: [0.0; 3]
                    };
                    n
                ],
                center: [0.0; 3],
                spacing: 0.0,
            });
            let i = self.rings.len() - 1;
            self.calc_positions(owner, i, spacing);
            if let Some(g) = self.search_free(i, req_pos, requester, skip_reach, env) {
                return Some(g);
            }
        }
        for i in 0..self.rings.len() {
            if let Some(g) =
                self.search_override(i, req_pos, req_radius, requester, skip_reach, env)
            {
                return Some(g);
            }
        }
        None
    }
}
