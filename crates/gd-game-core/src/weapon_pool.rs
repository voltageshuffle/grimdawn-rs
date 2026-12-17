//! Weapon-pool data of a character: the learned skill-modifier links and usable pool skills ([`SkillLinks`]) and
//! the charge state of the charged pool skills ([`PoolCharges`]: Cadence's finale, Righteous Fervor's scaling).
use crate::prelude::*;
use gd_formats::arz::Record;
use gd_formats::sym::Sym;
use gd_formats::sym::SymMap;
use gd_rules::Rng;
use gd_sim::equip::WeaponType;

use crate::casting::level_f;
use crate::skill_buffs::{Mods, intern_mods};

#[derive(Default, Clone)]
pub struct SkillLinks {
    /// Skill → its learned `Skill_Modifier` family modifiers (record, level index), whose fields add to
    /// the skill (`Skill.modifiers`).
    pub mods: SymMap<Mods>,
    /// Skill → its learned `SkillSecondary_*` skills (`Skill.secondarySkills`): separate effects, not
    /// damage; the sheet's skill rollovers add their damage.
    pub secondaries: SymMap<Vec<(Sym, usize)>>,
    /// Skill → the gear-granted secondaries (`Skill.itemSecondarySkills`): they act like the learned ones
    /// but the rollovers leave them out.
    pub item_secondaries: SymMap<Vec<(Sym, usize)>>,
    /// Skill → its gear modifiers that are off (`Skill_Modifier::IsSkillEnabled`: exclusive to a learned
    /// transmuter): not in [`Self::mods`]; only the warm-up starts their paks.
    pub off_mods: SymMap<Mods>,
    /// Usable pool skills: (record, level index, chance weight).
    pub pool: Vec<(Sym, usize, u32)>,
    pub hands: (Option<WeaponType>, Option<WeaponType>),
    /// Skill → the modifier replacing its weapon requirements.
    pub weapon_override: SymMap<Sym>,
    /// Potion secondary → its `Skill::GetPotionScale` as a multiplier ([`gd_sim::skills::potion_scale`]), only
    /// those not 1; keyed by the secondary (never its `buffSkillName`, which wrappers share): a buff's attack looks
    /// up the wrapper that applied it.
    pub potion_scale: SymMap<f32>,
    /// Skill → what its learned projectile modifiers add ([`crate::casting::ProjMods::learned`]); player only.
    pub proj: SymMap<crate::casting::ProjMods>,
}
anvil_ecs::components!(SkillLinks);

impl SkillLinks {
    /// The scale a hit of `skill` multiplies its own damage and weapon % by (`Skill::GetPotionScale` / 100).
    #[inline]
    pub fn potion_scale_of(&self, skill: Sym) -> f32 {
        self.potion_scale.get(&skill).copied().unwrap_or(1.0)
    }

    /// A monster's (or any record skill list's) links, as `SkillManager::LoadSkills` builds them in `skillNameN`
    /// order: a `SkillSecondary_*` joins the last ordinary skill's [`Self::secondaries`]; a `Skill_Modifier` joins
    /// the [`Self::mods`] of its `subSkillName` when that names an earlier entry, else of the last ordinary skill; a
    /// `Skill_Mastery` clears the last skill. Each is keyed by that skill and its `buffSkillName`.
    pub fn of_list(db: &gd_formats::vfs::Database, skills: &[(Sym, u32)]) -> Self {
        let names: Vec<Sym> = skills.iter().map(|s| s.0).collect();
        let mut links = Self::default();
        let mut mods: SymMap<Vec<(Sym, usize)>> = SymMap::default();
        for (i, (&(sk, level), base)) in skills
            .iter()
            .zip(gd_sim::skills::tree_bases(db, &names))
            .enumerate()
        {
            let (Some(base), Some(r)) = (base, db.get_sym(sk)) else {
                continue;
            };
            // `FindSkillId` only finds skills created before this one.
            if !names[..i].contains(&base) {
                continue;
            }
            let secondary = gd_sim::skills::is_secondary_class(r.class);
            let mut keys = vec![base];
            if let Some(b) = db.get_sym(base).and_then(crate::casting::profile_sym) {
                keys.push(b);
            }
            let map = if secondary {
                &mut links.secondaries
            } else {
                &mut mods
            };
            for k in keys {
                map.entry(k)
                    .or_default()
                    .push((sk, level.max(1) as usize - 1));
            }
        }
        links.set_mods(mods, SymMap::default());
        links
    }

    /// Sets the modifier lists ([`Self::mods`], [`Self::off_mods`]) from the lists a rebuild collected.
    pub fn set_mods(
        &mut self,
        mods: SymMap<Vec<(Sym, usize)>>,
        off_mods: SymMap<Vec<(Sym, usize)>>,
    ) {
        let intern = |m: SymMap<Vec<(Sym, usize)>>| {
            let mut out = SymMap::default();
            for (k, v) in m {
                out.insert(k, intern_mods(&v));
            }
            out
        };
        self.mods = intern(mods);
        self.off_mods = intern(off_mods);
    }

    pub fn weapons_allow(&self, db: &gd_formats::vfs::Database, rec: &Record, skill: Sym) -> bool {
        let over = self
            .weapon_override
            .get(&skill)
            .and_then(|m| db.get_sym(*m));
        gd_sim::weapon_pool::qualifies(rec, over, self.hands.0, self.hands.1)
    }

    pub fn mods_of(&self, skill: Sym) -> Mods {
        self.mods.get(&skill).copied().unwrap_or(&[])
    }

    pub fn off_mods_of(&self, skill: Sym) -> Mods {
        self.off_mods.get(&skill).copied().unwrap_or(&[])
    }

    pub fn all_secondaries_of(&self, skill: Sym) -> impl Iterator<Item = &(Sym, usize)> {
        self.secondaries
            .get(&skill)
            .into_iter()
            .flatten()
            .chain(self.item_secondaries.get(&skill).into_iter().flatten())
    }

    pub fn secondary_parents(&self) -> impl Iterator<Item = Sym> + '_ {
        self.secondaries.keys().chain(
            self.item_secondaries
                .keys()
                .filter(|k| !self.secondaries.contains_key(k)),
        )
    }

    pub fn roll(&self, rng: &mut Rng) -> Option<(Sym, usize)> {
        let mut stack = [0u32; 16];
        let heap: Vec<u32>;
        let weights: &[u32] = if self.pool.len() <= stack.len() {
            for (w, p) in stack.iter_mut().zip(&self.pool) {
                *w = p.2;
            }
            &stack[..self.pool.len()]
        } else {
            heap = self.pool.iter().map(|p| p.2).collect();
            &heap
        };
        let i = gd_sim::weapon_pool::select(weights, rng)?;
        Some((self.pool[i].0, self.pool[i].1))
    }
}

pub fn is_pool_parent(rec: &Record) -> bool {
    rec.class.starts_with("Skill_WeaponPool")
}

/// Skill → charge.
// Dense: the pool's decay system sweeps every charge each frame.
#[derive(Default)]
pub struct PoolCharges(pub gd_formats::sym::SymDenseMap<Charge>);
anvil_ecs::components!(PoolCharges);

#[derive(Default, Clone, Copy)]
pub struct Charge {
    pub count: u32,
    /// Seconds before another charge can be gained.
    pub lockout: f32,
    /// Seconds before the charges expire (Cadence) / one is lost (Fervor).
    pub decay: f32,
    /// The skill's class is `Skill_WeaponPool_ChargedScaling` (set by [`PoolCharges::step`]; the charge aura).
    pub scaling: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum PoolStep {
    /// Cadence's finale: the skill's own hit, no pool roll.
    Finale,
    Attack {
        parent_damage: bool,
    },
}

impl PoolCharges {
    /// Whether Cadence's next attack is the finale (`Skill_WeaponPool_ChargedFinale::StartAction`).
    pub fn finale_ready(&self, rec: &Record, skill: Sym, li: usize) -> bool {
        let level = level_f(rec, "skillChargeLevel", li).max(1.0) as u32;
        rec.class == "Skill_WeaponPool_ChargedFinale"
            && self
                .0
                .get(&skill)
                .is_some_and(|c| c.count >= level && c.lockout <= 0.0)
    }

    /// The hit of one attack of the pool skill `rec` (`finale`: [`Self::finale_ready`] at the attack's start).
    #[allow(
        clippy::too_many_arguments,
        reason = "flat scalar args beat a params struct on this path"
    )]
    pub fn step(
        &mut self,
        rec: &Record,
        skill: Sym,
        li: usize,
        attack_speed: f32,
        has_target: bool,
        ranged: bool,
        finale_start: bool,
    ) -> PoolStep {
        let finale = rec.class == "Skill_WeaponPool_ChargedFinale";
        if !finale && rec.class != "Skill_WeaponPool_ChargedScaling" {
            return PoolStep::Attack {
                parent_damage: true,
            };
        }
        let level = level_f(rec, "skillChargeLevel", li).max(1.0) as u32;
        let c = self.0.entry(skill).or_default();
        c.scaling = !finale;
        if finale && finale_start {
            if rec.bool("spendChargesOnMiss") {
                *c = Charge::default();
            }
            return PoolStep::Finale;
        }
        if has_target && c.lockout <= 0.0 && (c.count < level || !finale) {
            c.count = (c.count + 1).min(level);
            let t = if finale && ranged {
                level_f(rec, "skillChargeTimeRanged", li)
            } else {
                level_f(rec, "skillChargeTime", li)
            };
            c.lockout = t / attack_speed.max(0.1);
            c.decay = level_f(rec, "skillChargeDuration", c.count as usize - 1);
        }
        PoolStep::Attack {
            parent_damage: !finale,
        }
    }

    pub fn scale(&self, rec: &Record, skill: Sym) -> f32 {
        if rec.class != "Skill_WeaponPool_ChargedScaling" {
            return 1.0;
        }
        let n = self.0.get(&skill).map_or(0, |c| c.count);
        if n == 0 {
            return 0.0;
        }
        rec.f32s_iter("skillChargeMultipliers")
            .nth(n as usize - 1)
            .or_else(|| rec.f32s_iter("skillChargeMultipliers").last())
            .map(|m| m * 0.01)
            .unwrap_or(1.0)
    }
}
