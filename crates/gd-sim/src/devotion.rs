//! Devotion: constellations of stars taken with devotion points.
//!
//! Data: `devotion_mastertable.dbr` (`devotionpane.tpl`) lists
//! `devotionConstellation1..` (`devotionconstellation.tpl`). A constellation
//! has stars `devotionButtonN` (`skillbutton.tpl`: `skillName` is the star's
//! skill, `bitmapPositionX/Y` its place on the map), `devotionLinksN` (the
//! 1-based star that star N hangs from), affinity requirements
//! `affinityRequiredN` / `affinityRequiredNameN` and the affinity it gives
//! once complete (`affinityGivenN` / `affinityGivenNameN`).
//!
//! Rules (exe `DevotionWindow::UpdateLocks` / `DevotionWindow_ResetAll`): a star with links needs
//! one of its linked stars taken; a constellation is available when the
//! player's affinity of every required type is at least the requirement;
//! affinity is the sum of what completed constellations give
//! (`Character::AddAffinity` on completion).
//!
//! Points (`ScriptableAction_GiveDevotion::Execute` and
//! `GameEngine::HandleShrineReward`): a grant raises both the
//! unspent and the total points, capped so the total stays at most
//! `maxDevotionPoints` (`playerlevels.dbr`, 55).
//!
//! Celestial powers (`SkillManager::AddExperience`, called by `Character::ReceiveExperience` after the
//! experience bonus for every source but 1, the gravestone's redemption): a taken devotion skill whose
//! `devotionParent` (the skill it is bound to, set by the binding in `SkillManager::ReadProperties`) has a level
//! and whose profile has more than one `skillExperienceLevels` entry gains the experience, and levels up while its
//! experience reaches `skillExperienceLevels[level]`, up to the table's length. At the last level
//! `Skill::ClampExperience` sets the experience to the table's last entry.
//!
//! Removing a star (`DevotionWindow::UpdateLocks` in reclaim mode,
//! `DevotionWindow::CheckAffinityLoss`): a star is locked while any taken star of its
//! constellation lists it in its links, even when that star has another
//! taken link; and, when its constellation is complete, while the player's
//! affinity less that constellation's bonus no longer covers the
//! requirements of any constellation with a taken star (its own included).
//! The max power level is the length of `skillExperienceLevels` when it has
//! more than one entry (`SkillProfile::LoadProfile`).
use crate::prelude::*;
use gd_formats::sym::Sym;
use gd_formats::vfs::Database;

pub const MASTER: &str = "records/ui/skills/devotion/devotion_mastertable.dbr";
pub(crate) const AFFINITIES: [&str; 5] = ["Ascendant", "Chaos", "Eldritch", "Order", "Primordial"];

pub(crate) fn affinity_index(name: &str) -> Option<usize> {
    AFFINITIES
        .iter()
        .position(|a| a.eq_ignore_ascii_case(name.trim()))
}

#[derive(Clone, Debug)]
pub struct Star {
    /// The star's skill record.
    pub skill: Sym,
    /// The button record (bitmaps).
    pub button: String,
    pub pos: [f32; 2],
    /// Indices (0-based) of the stars this one hangs from.
    pub links: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct Constellation {
    pub record: String,
    pub name_tag: String,
    pub required: [u32; 5],
    pub given: [u32; 5],
    pub stars: Vec<Star>,
}

#[derive(Clone, Debug, Default)]
pub struct Devotions {
    pub list: Vec<Constellation>,
}

fn affinities(r: &gd_formats::arz::Record, value: &str, name: &str) -> [u32; 5] {
    let mut out = [0; 5];
    for n in 1..=5 {
        let v = r.i32(&format!("{value}{n}")).unwrap_or(0);
        if v > 0
            && let Some(i) = r.str(&format!("{name}{n}")).and_then(affinity_index)
        {
            out[i] += v as u32;
        }
    }
    out
}

impl Devotions {
    pub fn load(db: &Database) -> Self {
        let Some(m) = db.get(MASTER) else {
            return Self::default();
        };
        let mut list = Vec::new();
        for n in 1..=200 {
            let Some(path) = m
                .str(&format!("devotionConstellation{n}"))
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(c) = db.get(path) else { continue };
            // The resolved buttons with their slot numbers: `devotionLinksN` names a slot, which
            // differs from the star's index once a slot is empty or unresolved.
            let buttons: Vec<_> = (1..=40)
                .filter_map(|k| {
                    let b = c
                        .str(&format!("devotionButton{k}"))
                        .filter(|s| !s.is_empty())?;
                    Some((k, b, db.get(b)?))
                })
                .collect();
            let stars = buttons
                .iter()
                .map(|(k, b, br)| Star {
                    skill: Sym::new(br.str("skillName").unwrap_or("")),
                    button: (*b).to_owned(),
                    pos: [
                        br.f32("bitmapPositionX").unwrap_or(0.0),
                        br.f32("bitmapPositionY").unwrap_or(0.0),
                    ],
                    links: c
                        .f32s(&format!("devotionLinks{k}"))
                        .iter()
                        .filter(|v| **v >= 1.0)
                        .filter_map(|v| buttons.iter().position(|x| x.0 == *v as usize))
                        .collect(),
                })
                .collect();
            list.push(Constellation {
                record: path.to_owned(),
                name_tag: c.str("constellationDisplayTag").unwrap_or("").to_owned(),
                required: affinities(c, "affinityRequired", "affinityRequiredName"),
                given: affinities(c, "affinityGiven", "affinityGivenName"),
                stars,
            });
        }
        Self { list }
    }

    pub fn locate(&self, skill: Sym) -> Option<(usize, usize)> {
        self.list.iter().enumerate().find_map(|(c, k)| {
            k.stars
                .iter()
                .position(|s| s.skill == skill)
                .map(|s| (c, s))
        })
    }

    pub fn complete(&self, c: usize, taken: &impl Fn(Sym) -> bool) -> bool {
        let k = &self.list[c];
        !k.stars.is_empty() && k.stars.iter().all(|s| taken(s.skill))
    }

    pub fn affinity(&self, taken: &impl Fn(Sym) -> bool) -> [u32; 5] {
        let mut a = [0; 5];
        for (c, k) in self.list.iter().enumerate() {
            if self.complete(c, taken) {
                for i in 0..5 {
                    a[i] += k.given[i];
                }
            }
        }
        a
    }

    pub fn available(&self, c: usize, affinity: &[u32; 5]) -> bool {
        self.list[c]
            .required
            .iter()
            .zip(affinity)
            .all(|(r, a)| a >= r)
    }

    pub fn cannot_take(
        &self,
        c: usize,
        s: usize,
        taken: &impl Fn(Sym) -> bool,
        points: u32,
    ) -> Option<&'static str> {
        let k = &self.list[c];
        let star = &k.stars[s];
        if taken(star.skill) {
            return Some("already taken");
        }
        if points == 0 {
            return Some("no devotion points");
        }
        if !self.available(c, &self.affinity(taken)) {
            return Some("not enough affinity");
        }
        if !star.links.is_empty()
            && !star
                .links
                .iter()
                .any(|&l| k.stars.get(l).is_some_and(|p| taken(p.skill)))
        {
            return Some("needs a linked star");
        }
        None
    }

    pub fn cannot_remove(
        &self,
        c: usize,
        s: usize,
        taken: &impl Fn(Sym) -> bool,
    ) -> Option<&'static str> {
        let k = &self.list[c];
        let gone = k.stars[s].skill;
        if !taken(gone) {
            return Some("not taken");
        }
        if k.stars
            .iter()
            .enumerate()
            .any(|(i, st)| i != s && taken(st.skill) && st.links.contains(&s))
        {
            return Some("another star depends on it");
        }
        if !self
            .affinity_dependents_with(c, taken, &self.affinity(taken))
            .is_empty()
        {
            return Some("another constellation needs its affinity");
        }
        None
    }

    /// The constellations that would lose their affinity requirement if constellation `c` lost its
    /// completion bonus (`DevotionWindow::CheckAffinityLoss`), `c` itself included.
    pub fn affinity_dependents_with(
        &self,
        c: usize,
        taken: &impl Fn(Sym) -> bool,
        affinity: &[u32; 5],
    ) -> Vec<usize> {
        if !self.complete(c, taken) {
            return Vec::new();
        }
        let mut aff = *affinity;
        for (a, g) in aff.iter_mut().zip(&self.list[c].given) {
            *a = a.saturating_sub(*g);
        }
        (0..self.list.len())
            .filter(|&i| {
                self.list[i].stars.iter().any(|st| taken(st.skill)) && !self.available(i, &aff)
            })
            .collect()
    }
}

/// Devotion points from a grant: (added to unspent and total).
pub fn grant(total: u32, max: u32, amount: u32) -> u32 {
    amount.min(max.saturating_sub(total))
}

/// Celestial power experience (`levels` has more than one entry): adds `xp` and levels up; returns the new
/// (level, experience).
pub fn add_power_experience(levels: &[i32], level: u32, experience: u32, xp: u32) -> (u32, u32) {
    debug_assert!(levels.len() > 1);
    let max = levels.len() as u32;
    let mut level = level.max(1);
    let mut experience = experience.saturating_add(xp);
    while level < max && experience >= levels[level as usize].max(0) as u32 {
        level += 1;
    }
    if level >= max {
        // `Skill::ClampExperience`.
        experience = levels[max as usize - 1].max(0) as u32;
    }
    (level, experience)
}
