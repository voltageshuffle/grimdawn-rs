//! Experience, levelling and gold drops (Game.dll).
//!
//! - `Monster::GetExperienceReward` → `GameEngine::CalculateExperienceReward`:
//!   equation from `records/game/experienceformulas.dbr` by
//!   difficulty (`experienceEquation`, `eliteExperienceEquation`,
//!   `ultimateExperienceEquation`; with a non-zero difficulty ramp (Veteran, the Crucible) on Normal
//!   `challengeExperienceEquation`),
//!   variables `monsterLevel`, `monsterExperience`, `averagePartyLevel`;
//!   reward `(int)(max(v, 0) + 0.5)`. Only monsters with `giveXP` (default true when the record lacks it, as
//!   `Monster::Load` reads it; every stock monster sets it).
//! - `Character::ReceiveExperience`: `+ (int)(bonus% * 0.01 * xp + 0.5)`
//!   (CharAttr 55; `ScriptableAction_GiveLevel::Execute` sends it the experience missing to the next level, so
//!   the bonus applies there too), then `ExperienceLevelControl::AddExperience`: the total is cumulative; while
//!   `level < maxLevel` and `total >= (int)(eq(playerLevel = level) + 0.5)`,
//!   level up, `+characterModifierPoints` attribute points and
//!   `skillModifierPoints[min(newLevel - 2, len - 1)]` skill points. Once `level >= maxLevel` the game sets the
//!   total to `eq(playerLevel = maxLevel - 1)` after every gain (the HUD bar reads full; a death at the maximum
//!   level costs nothing, as `Player::CharacterIsDying` floors the experience at the same value). The amount
//!   received, after the bonus, is not the total's growth: `Character::ReceiveExperience` also hands it to
//!   `SkillManager::AddExperience` (the celestial powers) for every source but the gravestone's (source 1):
//!   [`Progress::power_xp`]. An amount of 0 does nothing at all.
//! - Container gold: a generator is run only when `goldGeneratorChance` is above 0
//!   (`LootContainer::GenerateLootJob`); `GoldGenerator::RunGenerator` rolls that chance, then picks an amount
//!   `IGenerate` between the two
//!   `goldAmountEquation`s (each `(int)(v + 0.5)` clamped to
//!   `[goldValueMin, goldValueMax]`), split by `GoldGenerator::SplitGold` into
//!   `rand[goldSplitMin, goldSplitMax]` piles of at least `goldSplitSizeMin`.
//! - [`class_tag`]: the class name tag (`Player::GetClassTag`).
use crate::prelude::*;
use crate::stats::LevelTable;
use gd_formats::arz::{Derived, Record, Side};
use gd_formats::vfs::Database;
use gd_rules::Rng;
use gd_rules::expr::Expr;

fn irange(rng: &mut Rng, lo: i32, hi: i32) -> i32 {
    if hi <= lo {
        return lo;
    }
    // Span in i64: `goldValueMax` defaults to i32::MAX, so an i32 span can overflow.
    let span = hi as i64 - lo as i64 + 1;
    (lo as i64 + rng.next() as i64 % span) as i32
}

/// `experienceformulas.dbr`'s equations, parsed once per database layer with `monsterLevel`,
/// `monsterExperience` and `averagePartyLevel` as slots 0..3: Ultimate, Elite, the challenge ramp and the base
/// `experienceEquation` every other (or unparsable) key falls back to.
struct XpEquations {
    ultimate: Option<Expr>,
    elite: Option<Expr>,
    challenge: Option<Expr>,
    base: Option<Expr>,
}

static XP: Side<XpEquations> = Side::new();

fn xp_equations(rec: &Record) -> Derived<'_, XpEquations> {
    XP.get_or_fresh(rec, || {
        let parse = |key: &str| {
            Expr::parse_with(rec.str(key)?, &|n| {
                let is = |k: &str| n.eq_ignore_ascii_case(k);
                match () {
                    _ if is("monsterLevel") => Some(0),
                    _ if is("monsterExperience") => Some(1),
                    _ if is("averagePartyLevel") => Some(2),
                    _ => None,
                }
            })
            .ok()
        };
        XpEquations {
            ultimate: parse("ultimateExperienceEquation"),
            elite: parse("eliteExperienceEquation"),
            challenge: parse("challengeExperienceEquation"),
            base: parse("experienceEquation"),
        }
    })
}

/// Experience a monster of `monster_level` (record `giveXP` = `give_xp`, `experiencePoints` = `points`) gives a
/// player of `player_level`.
pub fn experience_reward(
    db: &Database,
    give_xp: bool,
    points: f32,
    monster_level: i32,
    player_level: i32,
    mode: gd_rules::mode::Mode,
) -> u32 {
    if !give_xp {
        return 0;
    }
    let Some(f) = db.get_sym(crate::stat!("records/game/experienceformulas.dbr")) else {
        return 0;
    };
    let eqs = xp_equations(f);
    // `GameEngine::CalculateExperienceReward`: Ultimate and Elite take their own equation; otherwise a non-zero
    // `GameEngine::GetDifficultyRamp` (`GameInfo::GetChallenge` at game start: Veteran on Normal; the Crucible's
    // ramp once `Game.SetSurvivalDifficulty` set it) takes `challengeExperienceEquation`.
    let ramp = mode.ramp.unwrap_or(mode.challenge);
    let own = match mode.difficulty {
        2 => &eqs.ultimate,
        1 => &eqs.elite,
        _ if ramp != 0 => &eqs.challenge,
        _ => &eqs.base,
    };
    let Some(eq) = own.as_ref().or(eqs.base.as_ref()) else {
        return 0;
    };
    let v = eq.eval_slots(&[monster_level as f32, points, player_level as f32]);
    (v.max(0.0) + 0.5) as u32
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    pub level: i32,
    pub experience: u64,
    pub attribute_points: i32,
    pub skill_points: i32,
    /// Experience received (after the bonus %) that `SkillManager::AddExperience` has not given the celestial
    /// powers yet: every gain but a gravestone's ([`Progress::redeem_experience`]).
    pub power_xp: u64,
}

impl Progress {
    /// Total experience needed to leave `level`.
    #[inline]
    pub fn threshold(levels: &LevelTable, level: i32) -> u64 {
        levels.threshold(level)
    }

    /// The experience `Character::ReceiveExperience` takes for `xp` with the experience bonus %
    /// (`xp + (int)(bonus% * 0.01 * xp + 0.5)`).
    pub(crate) fn with_bonus(xp: u32, bonus_pct: f32) -> u64 {
        let mut xp = xp as i64;
        if bonus_pct != 0.0 {
            xp += (bonus_pct * 0.01 * xp as f32 + 0.5) as i64;
        }
        xp.max(0) as u64
    }

    /// `Character::ReceiveExperience` (any source but 1): `xp` (before the bonus %) is added and also queued for
    /// the celestial powers. Returns the levels gained.
    pub fn add_experience(&mut self, levels: &LevelTable, xp: u32, bonus_pct: f32) -> i32 {
        let xp = Self::with_bonus(xp, bonus_pct);
        self.power_xp += xp;
        self.grant(levels, xp)
    }

    /// `Character::ReceiveExperience` with source 1 (`GameEngine::PlayerExperienceRedemption`): as
    /// [`Self::add_experience`], but the celestial powers get nothing.
    pub fn redeem_experience(&mut self, levels: &LevelTable, xp: u32, bonus_pct: f32) -> i32 {
        self.grant(levels, Self::with_bonus(xp, bonus_pct))
    }

    /// `ExperienceLevelControl::AddExperience` of an amount after the bonus; returns the levels gained.
    fn grant(&mut self, levels: &LevelTable, xp: u64) -> i32 {
        if xp == 0 {
            return 0;
        }
        self.experience = self.experience.saturating_add(xp);
        let mut gained = 0;
        while self.level < levels.max_level
            && self.experience >= Self::threshold(levels, self.level)
        {
            self.level += 1;
            gained += 1;
            self.attribute_points += levels.attribute_points_per_level;
            if !levels.skill_points.is_empty() {
                let i = ((self.level - 2).max(0) as usize).min(levels.skill_points.len() - 1);
                self.skill_points = (self.skill_points + levels.skill_points[i]).max(0);
            }
        }
        if self.level >= levels.max_level {
            self.experience = Self::level_start(levels, self.level);
        }
        gained
    }

    /// The experience at the start of `level`, `eq(playerLevel = level - 1)` (0 for level 1): what
    /// `ExperienceLevelControl::AddExperience` pins the total to at the maximum level and the floor
    /// `Player::CharacterIsDying` keeps the experience above.
    pub fn level_start(levels: &LevelTable, level: i32) -> u64 {
        if level <= 1 {
            0
        } else {
            Self::threshold(levels, (level - 1).min(levels.max_level))
        }
    }

    /// `ScriptableAction_GiveLevel::Execute`: `n` times, `Character::ReceiveExperience` (source 0) takes the
    /// experience still missing to the next level's threshold (so the experience bonus % applies to it and may
    /// carry past the threshold); at the maximum level that is the step from the pinned total to the next
    /// threshold. Returns the levels gained.
    pub fn give_levels(&mut self, levels: &LevelTable, n: u32, bonus_pct: f32) -> i32 {
        let mut gained = 0;
        for _ in 0..n {
            let need = Self::threshold(levels, self.level).saturating_sub(self.experience);
            gained += self.add_experience(levels, need.min(u32::MAX as u64) as u32, bonus_pct);
        }
        gained
    }

    /// `UIPlayerHud::Update`'s bar ratio: (xp − last level's) / (next level's − last level's) in f32 from the
    /// integer values; 0 when the span is not positive.
    pub fn fraction(&self, levels: &LevelTable) -> f32 {
        let lo = Self::level_start(levels, self.level) as f32;
        let span = Self::threshold(levels, self.level) as f32 - lo;
        if span <= 0.0 {
            0.0
        } else {
            ((self.experience as u32 as f32 - lo) / span).clamp(0.0, 1.0)
        }
    }
}

/// Gold piles from a generator record at container `level`; callers gate the generator's chance above 0.
pub fn gold_drop(
    db: &Database,
    generator: &str,
    chance: f32,
    level: i32,
    rng: &mut Rng,
) -> Vec<u32> {
    let Some(g) = db.get(generator) else {
        return Vec::new();
    };
    if chance > 0.0 && rng.unit() * 100.0 > chance {
        return Vec::new();
    }
    let lvl = level as f32;
    let vars = |n: &str| {
        let is = |k: &str| n.eq_ignore_ascii_case(k);
        Some(match () {
            _ if is("generatorLevel") => lvl,
            _ if is("numberOfPlayers") => 1.0,
            _ if is("averagePlayerLevel")
                || is("currentPlayerLevel")
                || is("minPlayerLevel")
                || is("maxPlayerLevel") =>
            {
                lvl
            }
            _ => 0.0,
        })
    };
    let (vmin, vmax) = (
        g.i32("goldValueMin").unwrap_or(0),
        g.i32("goldValueMax").unwrap_or(i32::MAX),
    );
    let amount = |k: &str| crate::stats::record_eq(g, k).map(|e| (e.eval(&vars) + 0.5) as i32);
    let a = amount("goldAmountEquation").unwrap_or(0);
    let b = amount("goldAmountEquation2").unwrap_or(a);
    let (a, b) = (a.max(vmin).min(vmax), b.max(vmin).min(vmax));
    let mut total = irange(rng, a.min(b), a.max(b));
    let (smin, smax) = (
        g.i32("goldSplitMin").unwrap_or(1),
        g.i32("goldSplitMax").unwrap_or(1),
    );
    let size_min = g.i32("goldSplitSizeMin").unwrap_or(1).max(1);
    let piles = irange(rng, smin, smax) - 1;
    let mut out = Vec::new();
    let mut n = 0;
    while total > 0 && n < piles {
        let part = if total > size_min.saturating_mul(2) {
            irange(rng, size_min, total - size_min)
        } else {
            total
        };
        total -= part;
        out.push(part as u32);
        n += 1;
    }
    if total > 0 {
        out.push(total as u32);
    }
    out
}

/// The character's class name tag (`Player::GetClassTag`): the masteries with a
/// point (`SkillManager::GetSkillMasteries`, each `Skill_Mastery`'s `MasteryEnumeration`, 0-based), looked
/// up in the table `GameEngine::FillClassArray` fills: one mastery `tagSkillClassName<NN>`, two
/// `tagSkillClassName<NN><MM>` (the table is symmetric, the lower number first; NN = enumeration + 1); none
/// an empty tag.
pub fn class_tag(db: &Database, book: &crate::skills::SkillBook) -> String {
    let (mut masteries, mut n) = ([0u32; 10], 0);
    for tree in crate::skills::CLASS_TREE_PATHS.iter() {
        if let Some(m) = crate::skills::tree_mastery(db, tree)
            && book.level(m) > 0
            && let Some(e) = crate::skills::tree_enumeration(db, &[m])
        {
            masteries[n] = e;
            n += 1;
        }
    }
    class_tag_of(&masteries[..n])
}

/// [`class_tag`] of the masteries' enumerations (`GameEngine::GetClassTag(a)` / `GetClassTag(a, b)`).
pub(crate) fn class_tag_of(masteries: &[u32]) -> String {
    match *masteries {
        [] => String::new(),
        [a] => format!("tagSkillClassName", Zeros(a + 1, 2)),
        [a, b, ..] if a == b => format!("tagSkillClassName", Zeros(a + 1, 2)),
        [a, b, ..] => format!(
            "tagSkillClassName",
            Zeros(a.min(b) + 1, 2),
            Zeros(a.max(b) + 1, 2)
        ),
    }
}
