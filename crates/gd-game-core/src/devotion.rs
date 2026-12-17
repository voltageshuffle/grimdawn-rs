//! The player's devotion state: points, restored shrines, celestial powers and their skill bindings. The shrine and
//! binding systems are gd-game's `devotion`.
use crate::prelude::*;
use gd_formats::map::Uid;
use gd_formats::sym::SymMap;
use gd_sim::devotion::Devotions;

/// A celestial power bound to a skill.
#[derive(Clone, PartialEq)]
pub struct Binding {
    /// The skill that triggers it (`DEFAULT_ATTACK` for the plain attack).
    pub skill: Sym,
    pub power: Sym,
    pub controller: String,
    /// The item skill instance bound; none for a learned skill or the plain attack. Two item skills of one record
    /// keep their own powers.
    pub item: Option<crate::player::ItemSkillSource>,
}

pub struct DevotionState {
    pub difficulty: usize,
    pub points: u32,
    pub total: u32,
    pub restored: Vec<Uid>,
    pub discovered: Vec<Uid>,
    /// Monster totems cleared this session: not saved (`MonsterShrine` adds no player shrine uid).
    pub totems_done: Vec<Uid>,
    /// Devotion points refunded so far (`devotion_reclamation_points_used`; prices the next refund).
    pub reclaimed: u32,
    /// Star skill → (devotion level, experience).
    pub powers: SymMap<(u32, u32)>,
    pub bindings: Vec<Binding>,
    pub data: Devotions,
    /// Bumped on every change.
    pub version: u64,
}
anvil_ecs::resources!(DevotionState);

impl DevotionState {
    /// Grants points (capped at the rules' `max_devotion_points`); returns how many were added.
    pub fn grant(&mut self, n: u32, rules: &crate::rules::CombatRules) -> u32 {
        let max = rules.0.levels.max_devotion_points.max(0) as u32;
        let add = gd_sim::devotion::grant(self.total, max, n);
        self.points += add;
        self.total += add;
        self.version += 1;
        add
    }

    /// A celestial power's devotion level (`Skill.devotionLevel`; 0 for any other skill), which its buffs carry.
    pub fn devotion_level(&self, skill: Sym) -> u32 {
        self.powers.get(&skill).map_or(0, |p| p.0)
    }

    pub fn power_level(&self, skill: Sym) -> u32 {
        self.powers.get(&skill).map_or(1, |p| p.0.max(1))
    }

    /// Binds `power` to `skill` (`item`: that item skill instance; a power drives one skill, a skill one power).
    pub fn bind(
        &mut self,
        db: &gd_formats::vfs::Database,
        power: Sym,
        skill: Sym,
        item: Option<crate::player::ItemSkillSource>,
    ) -> bool {
        // `templateAutoCast` of the power's profile record (a wrapper's `buffSkillName`).
        let Some(controller) = gd_sim::skills::profile_record_ref(db, power.as_str())
            .and_then(|r| r.str("templateAutoCast").map(str::to_owned))
            .filter(|c| !c.is_empty())
        else {
            return false;
        };
        self.bindings
            .retain(|b| b.power != power && !(b.skill == skill && b.item == item));
        self.bindings.push(Binding {
            skill,
            power,
            controller,
            item,
        });
        self.version += 1;
        true
    }

    pub fn unbind(&mut self, star: Sym) {
        self.bindings.retain(|b| b.power != star);
        self.version += 1;
    }
}
