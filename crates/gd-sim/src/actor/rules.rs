//! Game-wide rule records ([`Rules`]): formulas, level table, engine
//! constants, the game-balance / challenge / mutator paks, and the speed caps
//! they define. A skill's warm-up run (`Character::GetRunSpeed` with the warm-up flag) adds the skill's
//! `characterRunSpeedModifier` to the run modifier % (so it scales the base run speed) and is clamped by
//! `Character::CapAbsoluteRunSpeed` to `absoluteRunSpeedCapMin` % .. `absoluteRunSpeedCapMax` % of the base
//! accumulator's run value ([`warm_run_speed`]); the plain run speed's `Player::CapRunSpeed` bounds scale by the
//! same base value ([`SpeedCap`]).
use super::*;
use anyhow::{Context, Result};

#[derive(Clone)]
pub struct Rules {
    pub formulas: CombatFormulas,
    pub regen: crate::stats::PlayerRegen,
    pub rates: AttributeRates,
    pub levels: LevelTable,
    pub caps: EngineConstants,
    /// `gameengine.dbr` `monsterAttributePak` / `petAttributePak` /
    /// `playerAttributePak`: game-balance attributes added to every monster,
    /// pet and player at the [`Rules::balance`] column
    /// (`Monster::ContributeGameBalance*`, `Player::ContributeGameBalance*`).
    pub monster_pak: Option<Sym>,
    pub pet_pak: Option<Sym>,
    pub player_pak: Option<Sym>,
    /// Game balance level (`GameEngine::SetGameBalanceLevel`): the paks' column, `difficulty * 4 + players - 1`;
    /// single player `difficulty * 4`. PORT: takes maxPlayers >= 4 (`ServerPlayerManager::UpdateGameBalance`).
    pub balance: usize,
    /// `gameengine.dbr`'s speed cap fields.
    pub speed: SpeedTable,
    /// Veteran: `challengeAdjustment` (`balancingadjustment_challengemode_
    /// enemies01.dbr`) added to monsters on Normal
    /// (`Monster::ContributeGameBalance*`).
    pub challenge: Option<Sym>,
    /// The list index `challenge` is read at (0 for Veteran; the Crucible's ramp - 1).
    pub challenge_index: usize,
    /// The altar's Ascendant monster paks (`AscendantAltarFormula::Install`, session-long): read by every monster
    /// not flagged `Character.inEndlessDungeon` (`Monster::ContributeGameBalance*Attributes`).
    pub ascendant_paks: Vec<(Sym, usize, crate::ascendant::Scope)>,
    /// The Shattered Realm dungeon's `difficultyAdjustment*` pak at its tier column (empty without a dungeon or at
    /// tier 0): read instead of [`Rules::ascendant_paks`] by a monster flagged `inEndlessDungeon`.
    pub dungeon_paks: Vec<(Sym, usize, crate::ascendant::Scope)>,
    /// The Crucible's active mutators' attribute packs by who they affect
    /// ([`Rules::with_mutators`]): `AttributePak`s added to every monster / the player at the
    /// contributor's character level (list index `level - 1`).
    pub mutators_monster: Vec<Sym>,
    pub mutators_player: Vec<Sym>,
    /// The challenge area's `difficultyAdjustment` pak ([`Rules::with_challenge_area`]): added to monsters at
    /// the [`Rules::balance`] column after the challenge pak.
    pub area_adjustment: Option<Sym>,
}

/// `gameengine.dbr`'s speed caps, read once: `min` by [class][difficulty][run, attack, cast], `max` by
/// [class][run, attack, cast] (classes as [`SpeedClass`]), `dual_wield` = `dwWeaponSpeedFactor`, `abs_min` =
/// `absoluteRunSpeedCapMin` by difficulty. All 0 (1 for `dual_wield`) without the record.
#[derive(Clone, Copy, Debug)]
pub struct SpeedTable {
    min: [[[f32; 3]; 3]; 3],
    max: [[f32; 3]; 3],
    dual_wield: f32,
    abs_min: [f32; 3],
}

// `gameengine.dbr` `<class><Run|Attack|SpellCast>SpeedCapMin/Max`.
const GAME_ENGINE: &str = "records/game/gameengine.dbr";

const SPEED_KEYS: [[(&str, &str); 3]; 3] = [
    [
        ("playerRunSpeedCapMin", "playerRunSpeedCapMax"),
        ("playerAttackSpeedCapMin", "playerAttackSpeedCapMax"),
        ("playerSpellCastSpeedCapMin", "playerSpellCastSpeedCapMax"),
    ],
    [
        ("monsterRunSpeedCapMin", "monsterRunSpeedCapMax"),
        ("monsterAttackSpeedCapMin", "monsterAttackSpeedCapMax"),
        ("monsterSpellCastSpeedCapMin", "monsterSpellCastSpeedCapMax"),
    ],
    [
        ("bossRunSpeedCapMin", "bossRunSpeedCapMax"),
        ("bossAttackSpeedCapMin", "bossAttackSpeedCapMax"),
        ("bossSpellCastSpeedCapMin", "bossSpellCastSpeedCapMax"),
    ],
];

impl SpeedTable {
    fn from_record(e: &Record) -> Self {
        // `<class><Run|Attack|SpellCast>SpeedCapMin/Max`; the min per difficulty, past the list's end its last.
        let by_difficulty = |key: &str| {
            [0, 1, 2].map(|d| {
                e.f32s_iter(key)
                    .nth(d)
                    .or_else(|| e.f32s_iter(key).last())
                    .unwrap_or(0.0)
            })
        };
        let mut t = Self {
            min: [[[0.0; 3]; 3]; 3],
            max: [[0.0; 3]; 3],
            dual_wield: e.f32("dwWeaponSpeedFactor").unwrap_or(1.0),
            abs_min: by_difficulty("absoluteRunSpeedCapMin"),
        };
        for (c, keys) in SPEED_KEYS.iter().enumerate() {
            for (k, (min_key, max_key)) in keys.iter().enumerate() {
                let mins = by_difficulty(min_key);
                for d in 0..3 {
                    t.min[c][d][k] = mins[d];
                }
                t.max[c][k] = e.f32(max_key).unwrap_or(0.0);
            }
        }
        t
    }
}

impl Default for SpeedTable {
    fn default() -> Self {
        Self {
            min: [[[0.0; 3]; 3]; 3],
            max: [[0.0; 3]; 3],
            dual_wield: 1.0,
            abs_min: [0.0; 3],
        }
    }
}

/// Speed cap class (`Player::Cap*`, `Monster::Cap*`: monster or boss caps).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeedClass {
    Player,
    Monster,
    Boss,
}

/// One speed before its cap: the uncapped value and the absolute
/// `Cap*Speed` bounds (0 = no cap, e.g. without `gameengine.dbr`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeedCap {
    pub raw: f32,
    pub min: f32,
    pub max: f32,
    /// The run speed's inputs to a skill warm-up ([`warm_run_speed`]): the accumulator's value, modifier % and
    /// multiplier factor of `raw`, the base accumulator's run value the caps scale by, and
    /// `absoluteRunSpeedCapMin` % at the difficulty (0 without `gameengine.dbr`). Zero for the other speeds.
    pub warm: [f32; 5],
}

impl Default for SpeedCap {
    fn default() -> Self {
        Self {
            raw: 1.0,
            min: 0.0,
            max: 0.0,
            warm: [0.0; 5],
        }
    }
}

/// `Character::GetRunSpeed` with a skill's warm-up flag on: `Skill_AttackWeapon::CollectPassiveCharAttributes` adds
/// the skill's `characterRunSpeedModifier` (`bonus_pct`) to the run modifier before `CharAttributeAccumulator::GetValue`
/// (value × (1 + modifier %) × multiplier, exact f32 order), then `Character::CapAbsoluteRunSpeed` replaces the
/// player / monster cap: clamped to `absoluteRunSpeedCapMin` % .. `max_pct` % (`absoluteRunSpeedCapMax`) of the base
/// accumulator's run value, not capped at all when either is 0. `warm` is [`SpeedCap::warm`].
pub fn warm_run_speed(warm: &[f32; 5], bonus_pct: f32, max_pct: f32) -> f32 {
    let [v, m, k, base, min_pct] = *warm;
    let m = m + bonus_pct;
    let speed = if v < 0.0 {
        ((((v.abs() * m) * 0.01) + v) * k * 0.01).min(0.0)
    } else {
        ((((m * 0.01) + 1.0) * v) * k * 0.01).max(0.0)
    };
    if min_pct <= 0.0 || max_pct <= 0.0 {
        return speed;
    }
    speed
        .max((min_pct * 0.01) * base)
        .min((max_pct * 0.01) * base)
}

impl SpeedCap {
    /// The speed slowed by `slow_pct` % and then capped (`Character::GetRunSpeed` / `GetAttackSpeed` /
    /// `GetSpellCastSpeed` into `Character::Cap*Speed`): a slow only pushes the speed down to the cap's min, and a
    /// speed above the max loses nothing until the slowed value drops below it. The slow % is
    /// `DurationDamageManager::GetFixedDamage` of type 0x13 / 0x11 / 0x12.
    pub fn capped(&self, slow_pct: f32) -> f32 {
        let v = self.raw * (1.0 - slow_pct * 0.01);
        if self.min <= 0.0 || self.max <= 0.0 {
            return if self.raw <= 0.0 { 1.0 } else { v.max(0.0) };
        }
        let v = v.max(self.min).min(self.max);
        if v <= 0.0 { 1.0 } else { v }
    }
}

/// Run, attack and cast speed from the accumulators (`Character::GetRunSpeed` / `GetAttackSpeed` /
/// `GetSpellCastSpeed`): run = RunSpeed, attack = AttackSpeed × (1 + BaseAttackSpeed), cast = CastSpeed, each
/// clamped to [min% × base, (max% + `character*MaxModifier`) × base] by the `gameengine.dbr` caps (min per
/// difficulty). Dual-wielding melee weapons scales BaseAttackSpeed by `dwWeaponSpeedFactor`. `base` is the bio base
/// accumulator (`CharacterBio::ReloadBaseAttrAcc`). Returned uncapped with the bounds ([`SpeedCap::capped`]).
pub fn speed_caps(
    rules: &Rules,
    acc: &CharAttrAccumulator,
    base: &CharAttrAccumulator,
    class: SpeedClass,
    dual_melee: bool,
) -> [SpeedCap; 3] {
    let difficulty = (rules.balance / 4).min(2);
    let class = match class {
        SpeedClass::Player => 0,
        SpeedClass::Monster => 1,
        SpeedClass::Boss => 2,
    };
    let t = &rules.speed;
    let dw = if dual_melee { t.dual_wield } else { 1.0 };
    let raw = [
        acc.get(CharAttr::RunSpeed),
        acc.get(CharAttr::AttackSpeed) * (1.0 + acc.get(CharAttr::BaseAttackSpeed) * dw),
        acc.get(CharAttr::CastSpeed),
    ];
    let bases = [
        base.get(CharAttr::RunSpeed),
        base.get(CharAttr::AttackSpeed),
        base.get(CharAttr::CastSpeed),
    ];
    // `Player::CapAttackSpeed` / `CapSpellCastSpeed` / `CapRunSpeed` read the raw modifier slots.
    let extra = [
        acc.modifier[CharAttr::RunSpeedCap as usize],
        acc.modifier[CharAttr::AttackSpeedCap as usize],
        acc.modifier[CharAttr::CastSpeedCap as usize],
    ];
    let mut out = [SpeedCap::default(); 3];
    for i in 0..3 {
        let (lo, hi) = (t.min[class][difficulty][i], t.max[class][i]);
        let b = if bases[i] > 0.0 { bases[i] } else { raw[i] };
        let warm = if i == 0 {
            let r = CharAttr::RunSpeed as usize;
            let min_pct = t.abs_min[difficulty];
            [
                acc.value[r],
                acc.modifier[r],
                ((acc.multiplier[r] + 1.0) * 100.0).max(0.0),
                b,
                min_pct,
            ]
        } else {
            [0.0; 5]
        };
        out[i] = if lo <= 0.0 || hi <= 0.0 || b <= 0.0 {
            SpeedCap {
                raw: raw[i],
                min: 0.0,
                max: 0.0,
                warm,
            }
        } else {
            SpeedCap {
                raw: raw[i],
                min: lo * 0.01 * b,
                max: (hi + if class == 0 { extra[i] } else { 0.0 }) * 0.01 * b,
                warm,
            }
        };
    }
    out
}

/// The unarmed hand hit's base physical damage (min, max): `CombatManager::Load` sets it to 1 - 1 (no record field
/// holds it). `SkillManager::CollectAvailableOffensiveDamageAttributes` adds it through
/// `CombatManager::GetHandHitDamage` to every weapon-% attack that names no right-hand weapon (an unarmed or
/// shield-only hand, and every `LeftHandHit` swing), and to the sheet's right-hand damage without a right weapon
/// (`Player::CalculateDamageValues`); never to the sheet's left-hand accumulator.
pub(crate) const HAND_HIT_DAMAGE: (f32, f32) = (1.0, 1.0);

/// Whose game-balance pak a creature gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Monster,
    Pet,
}

impl Rules {
    pub fn load(db: &Database) -> Result<Self> {
        let formulas = CombatFormulas::from_record(
            db.get("records/game/combatformulas.dbr")
                .context("combatformulas")?,
        )?;
        let levels = LevelTable::from_record(
            db.get("records/creatures/pc/playerlevels.dbr")
                .context("playerlevels")?,
        )?;
        let engine = db.get(GAME_ENGINE).context("gameengine")?;
        let caps = EngineConstants::from_record(engine);
        let pak = |k: &str| {
            engine
                .str(k)
                .and_then(|p| db.get(p))
                .map(|r| Sym::new(r.name))
        };
        Ok(Self {
            rates: levels.rates(),
            formulas,
            regen: db
                .get("records/game/playerresourcebehavior.dbr")
                .map(crate::stats::PlayerRegen::from_record)
                .unwrap_or_default(),
            levels,
            caps,
            monster_pak: pak("monsterAttributePak"),
            pet_pak: pak("petAttributePak"),
            player_pak: pak("playerAttributePak"),
            balance: 0,
            speed: SpeedTable::from_record(engine),
            challenge: None,
            challenge_index: 0,
            ascendant_paks: Vec::new(),
            dungeon_paks: Vec::new(),
            mutators_monster: Vec::new(),
            mutators_player: Vec::new(),
            area_adjustment: None,
        })
    }

    /// The rules for a single-player game on `difficulty` (0 normal,
    /// 1 elite, 2 ultimate).
    pub fn with_difficulty(&self, difficulty: usize) -> Self {
        Self {
            balance: difficulty.min(2) * 4,
            ..self.clone()
        }
    }

    /// Challenge modes: monsters get the challenge pak
    /// (`GameEngine::GetChallengeAdjustment`): Veteran on Normal
    /// `gameengine.dbr` `challengeAdjustment`, Ultimate Veteran
    /// `gameascendant.dbr` `ultimateChallangeAdjustment` (sic).
    /// Both are read at list index 0: a Crucible ramp's index does not carry over.
    pub fn with_veteran(&self, db: &Database, on: bool) -> Self {
        let challenge = match self.balance / 4 {
            _ if !on => None,
            0 => db
                .get(GAME_ENGINE)
                .and_then(|e| e.str("challengeAdjustment"))
                .and_then(|p| db.get(p))
                .map(|r| Sym::new(r.name)),
            2 => ultimate_challenge(db).map(|r| Sym::new(r.name)),
            _ => None,
        };
        Self {
            challenge,
            challenge_index: 0,
            ..self.clone()
        }
    }
}

impl Rules {
    /// The Crucible's monster stats at a `ramp` (`Game.SetSurvivalDifficulty`): a monster with a non-zero ramp adds
    /// the survival adjustment pak (`survivalinfo.dbr` `survivalAdjustmentNormal` / `Elite` / `Ultimate` by game
    /// difficulty, `GameEngine::GetChallengeAdjustment` in mode 1) at list index `ramp - 1`
    /// (`CharAttributeVal::AddToAccumulator`: column 0 adds nothing, else `list[min(column - 1, len - 1)]`).
    /// Players and pets take no such pak. Live monsters reload it (`Monster::OnDifficultyRampLevel`).
    pub fn with_survival_ramp(&self, db: &Database, ramp: u32) -> Self {
        let challenge = (ramp > 0)
            .then(|| {
                let key = ["survivalAdjustmentNormal", "survivalAdjustmentElite"]
                    .get(self.balance / 4)
                    .copied()
                    .unwrap_or("survivalAdjustmentUltimate");
                let info = db
                    .get(GAME_ENGINE)
                    .and_then(|e| e.str("survivalRecord"))
                    .and_then(|p| db.get(p))?;
                db.get(info.str(key)?).map(|r| Sym::new(r.name))
            })
            .flatten();
        Self {
            challenge,
            challenge_index: ramp.saturating_sub(1) as usize,
            ..self.clone()
        }
    }
}

impl Rules {
    /// The Crucible's mutators (`Game.AddMutator(record)`): each `Mutator` record's pak of the game difficulty
    /// (`normalMutator` / `eliteMutator` / `ultimateMutator`) goes to the player (`affectsPlayers`) or to every
    /// monster, at column = the monster's level (`Monster::ContributeMutator*`; the player's and a pet's
    /// `Player::ContributeMutator*` pass the constant level 1).
    pub fn with_mutators(&self, db: &Database, mutators: &[String]) -> Self {
        let (mut monster, mut player) = (Vec::new(), Vec::new());
        for m in mutators {
            let Some(rec) = db.get(m) else { continue };
            let key = match self.balance / 4 {
                0 => "normalMutator",
                1 => "eliteMutator",
                _ => "ultimateMutator",
            };
            let Some(pak) = rec
                .str(key)
                .and_then(|p| db.get(p))
                .map(|r| Sym::new(r.name))
            else {
                continue;
            };
            if rec.f32("affectsPlayers").is_some_and(|v| v != 0.0) {
                player.push(pak);
            } else {
                monster.push(pak);
            }
        }
        Self {
            mutators_monster: monster,
            mutators_player: player,
            ..self.clone()
        }
    }
}

impl Rules {
    /// The rules of a character standing in a challenge area:
    /// `Monster::ContributeGameBalance*`: a monster adds the area's `difficultyAdjustment`
    /// `AttributePak` (`ChallengeArea.difficultyPak`, loaded by `ChallengeArea::Load`) at the game-balance column,
    /// after the challenge pak (pets and players take none, `Pet::` / `Player::ContributeGameBalance*`). `mutators`
    /// (`Some`: the area's rolled `mutatorPakList` / `playerMutatorPakList` paks) replace the mutators through
    /// [`Rules::with_mutators`]: `Monster::GetMonsterMutators` / `Player::GetPlayerMutators` filter the
    /// engine's list by the area's id (type 2), so in an area only its own count; `None` keeps them (the
    /// Crucible and the Shattered Realm's dungeon, whose types win over the area's).
    pub fn with_challenge_area(
        &self,
        db: &Database,
        adjustment: Option<&str>,
        mutators: Option<&[String]>,
    ) -> Self {
        let base = match mutators {
            Some(m) => self.with_mutators(db, m),
            None => self.clone(),
        };
        Self {
            area_adjustment: adjustment
                .filter(|p| !p.is_empty())
                .and_then(|p| db.get(p))
                .map(|r| Sym::new(r.name)),
            ..base
        }
    }
}

/// Ultimate Veteran's adjustment pak.
pub(crate) fn ultimate_challenge(db: &Database) -> Option<&Record> {
    db.get("records/game/gameascendant.dbr")
        .and_then(|e| e.str("ultimateChallangeAdjustment"))
        .and_then(|p| db.get(p))
}
