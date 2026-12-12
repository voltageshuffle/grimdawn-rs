//! Monster spawning from level proxies.
//!
//! A `Proxy` entity (records/proxies/area*/…) runs once, as soon as the nav
//! data of its region is loaded (`Proxy::UpdateSelf`):
//!
//! 1. `chanceToRun` (0 = always) gates the whole proxy (`RunProxy`), then the faction gate ([`FactionGate`],
//!    which the caller tests with the main player's value: the host reads [`ProxyInfo::faction`]).
//! 2. A pool is picked from the game difficulty's `pool<N>` / `weight<N>` / `time<N>` columns ([`pool_selection`]:
//!    plain, `Epic`, `Legendary`, `LegendaryVeteran` variants, N = 1..6) by weight, among those whose
//!    `time<N>` is "Always" or matches day/night (`SelectPool`).
//! 3. The pool (`ProxyPool::SpawnMonsters`, loader `ProxyPool::Load`) spawns its creatures:
//!    - spawn/champion min/max get the difficulty's `gameproxies.dbr` values
//!      added (unless `ignoreGameBalance`), then pass through the
//!      `proxyPoolEquation` record's equations with `poolValue` = that value;
//!    - with chance `championChance` (≤ 0 = always): every `alwaysSpawnChampion`
//!      entry first, then `rand[championMin, championMax]` weighted picks, then
//!      picks until `championMin` monsters exist;
//!    - normal entries the same way, the count `rand[min(spawnMin, spawnMax),
//!      spawnMax]` *including* champions already spawned, topped up to spawnMin.
//!
//!    Weighted picks (`ProxyPool::PickEntry`) draw `IGenerate(0, Σw)` over the entries
//!    whose `[minPlayerLevel, maxPlayerLevel]` (defaults 0, 200) holds the
//!    player level and whose `limit` (default: the pool's raw spawnMax,
//!    championMax for champions) is not used up.
//! 4. Each monster's level is `rand[min, max]` of its `levelVarianceEquation`
//!    record's `min/maxVarianceEquationNormal` (a missing one: the area
//!    level), with `averagePlayerLevel` = the area level; never below 1
//!    (`ProxyPool::CreateEntry`).
//!
//! The area level (`Proxy::ClampedPlayerAverage`, set by
//! `Proxy::SetDesignerLimits`) is the player level plus the
//! area's offset, clamped to its `[min, max]` (0 = unbounded); the limits come
//! from sector layer 9 (`GameEngine::GetLevelLimits`), or for proxies with a
//! `difficultyLimitsFile` (only the main menu's) from that record. Pool
//! entries are still filtered by the raw player level.
//!
//! The hero/boss restriction (`ProxyPool::LoadEntries`, `ProxyPool::Load`'s entry loader): an entry whose
//! record's `monsterClassification` resolves to Hero, Boss or SuperBoss (`ResolveMonsterClassificationEnum`
//! 2 / 3 / 5) is a boss entry. One already in the game (`GameEngine::IsProxyHeroBossInGame`, the session's
//! hero-boss registry) has its limit zeroed — it never spawns again this session; a new one is marked, and
//! `ProxyPool::CreateEntry` registers its record when it spawns unless the proxy ignores the restriction
//! (`Proxy::SetIgnoreBossRestriction`, byte +1612; `LuaProxy::CreateAtIgnoreBoss`; a `ProxyEndless` sets it in
//! its constructor). The registry is passed in ([`run_pool`]'s `bosses`) and the registrations come back out
//! ([`ProxyRun::register_bosses`]); nothing unregisters (`UnregisterProxyHeroBoss` has no callers): a boss
//! stays registered for the session. PORT: the registry keys are interned record paths ([`Sym`], lower case, as
//! the engine's map compares the strings as written; stock pool names are lowercase).
//!
//! A pool record's entry lists are baked once ([`BAKED`]) and copied per run, as is a proxy's
//! pool columns.
use crate::prelude::*;
use gd_formats::arz::{Record, Side};
use gd_formats::sym::{Sym, SymSet};
use gd_formats::vfs::Database;
use gd_rules::Rng;
use gd_rules::mode::Mode;

#[derive(Debug, Clone, PartialEq)]
pub struct Spawn {
    pub record: Sym,
    pub level: i32,
    /// Picked from the pool's champion list. The game does nothing more with
    /// it: the entry is created like any other (`ProxyPool::CreateEntry`);
    /// being a champion comes from the record's `monsterClassification`.
    pub champion: bool,
    /// A boss entry (`monsterClassification` Hero / Boss / SuperBoss): its record registers in the
    /// session's hero-boss registry when it spawns (unless the proxy ignores the restriction).
    pub boss: bool,
}

/// `Proxy::RunProxy`'s faction gate, resolved when the proxy record is read (`Proxy::Load`: `factionRequired`,
/// `factionGreaterThan`, `factionStanding`; the standing is `GameEngine::GetFactionLevelValue`, the rank's
/// `gamefactions.dbr` `factionValue<N>`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FactionGate {
    /// The required faction's save index.
    pub faction: usize,
    /// The standing's value; `None` (an unknown rank) lets every value pass.
    pub standing: Option<i32>,
    pub greater_than: bool,
}

impl FactionGate {
    /// Whether a proxy runs for a main player whose value in [`Self::faction`] is `value`: the value
    /// (truncated to an integer) is at least the standing with `factionGreaterThan`, else at most it.
    pub fn allows(&self, value: f32) -> bool {
        let v = value as i32;
        match self.standing {
            None => true,
            Some(s) if self.greater_than => v >= s,
            Some(s) => v <= s,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProxyInfo {
    /// Half-size of the square the monsters are scattered in.
    pub placement_extents: f32,
    pub faction: Option<FactionGate>,
}

const FACTION_VALUES: [&str; 8] = [
    "factionValue1",
    "factionValue2",
    "factionValue3",
    "factionValue4",
    "factionValue5",
    "factionValue6",
    "factionValue7",
    "factionValue8",
];

pub fn proxy_info(db: &Database, proxy: &str) -> Option<ProxyInfo> {
    const RANKS: [&str; 8] = [
        "nemesis",
        "hated",
        "despised",
        "tolerated",
        "friendly",
        "respected",
        "honored",
        "revered",
    ];
    let r = db.get(proxy)?;
    let faction = r
        .str("factionRequired")
        .and_then(gd_rules::faction::type_of)
        .map(|faction| FactionGate {
            faction,
            standing: r.str("factionStanding").and_then(|s| {
                let n = RANKS
                    .iter()
                    .position(|k| k.eq_ignore_ascii_case(s.trim()))?
                    + 1;
                let v = db
                    .get(gd_rules::faction::GAME_FACTIONS)?
                    .f32(FACTION_VALUES[n - 1])?;
                Some(v as i32)
            }),
            greater_than: r.bool("factionGreaterThan"),
        });
    Some(ProxyInfo {
        placement_extents: r.f32("placementExtents").unwrap_or(5.0),
        faction,
    })
}

fn irange(rng: &mut Rng, lo: i32, hi: i32) -> i32 {
    if hi <= lo {
        return lo;
    }
    // Widened: equation outputs saturate to `i32::MAX` / `MIN` (bad data: a span past `u32`).
    let span = i64::from(hi) - i64::from(lo) + 1;
    (i64::from(lo) + i64::from(rng.next()) % span) as i32
}

/// A weight sum; saturating (bad data: weights summing past `i32::MAX`).
fn weight_sum(weights: impl Iterator<Item = i32>) -> i32 {
    weights.fold(0, i32::saturating_add)
}

/// Spawn-count ceiling (bad data: a `proxyPoolEquation` output of `i32::MAX`).
const MAX_SPAWNS: i32 = 1000;

fn eval(rec: &Record, field: &str, src: &str, vars: &impl Fn(&str) -> Option<f32>) -> Option<f32> {
    crate::stats::record_expr(rec, field, src).map(|e| e.eval(vars))
}

/// `{a}{b}{i}` in the reused `buf`.
fn key<'k>(buf: &'k mut String, a: &str, b: &str, i: usize) -> &'k str {
    use core::fmt::Write;
    buf.clear();
    write!(buf, "{a}{b}{i}").unwrap();
    buf
}

/// One pool entry, baked from the record ([`PoolEntries`]); `limit` counts down during a run.
#[derive(Clone, Copy)]
struct Entry {
    sym: Sym,
    weight: i32,
    variance: Option<Sym>,
    limit: i32,
    always: bool,
    min_level: i32,
    max_level: i32,
}

/// A pool record's normal and champion entries ([`POOLS`]).
struct PoolEntries {
    normal: Box<[Entry]>,
    champs: Box<[Entry]>,
}

static POOLS: Side<PoolEntries> = Side::new();

fn entries(r: &Record, prefix: &str, default_limit: i32) -> Box<[Entry]> {
    let mut buf = String::new();
    let mut out = Vec::new();
    // `ProxyPool::LoadEntries` reads 15 entries per list.
    for i in 1..=15 {
        let Some(name) = r.str(key(&mut buf, "name", prefix, i)) else {
            continue;
        };
        let limit = r
            .i32(key(&mut buf, "limit", prefix, i))
            .filter(|&l| l != 0)
            .unwrap_or(default_limit);
        out.push(Entry {
            sym: Sym::new(name),
            weight: r.i32(key(&mut buf, "weight", prefix, i)).unwrap_or(0),
            variance: r
                .str(key(&mut buf, "levelVarianceEquation", prefix, i))
                .map(Sym::new),
            limit,
            always: r.bool(key(&mut buf, "alwaysSpawn", prefix, i)),
            min_level: r
                .i32(key(&mut buf, "minPlayerLevel", prefix, i))
                .unwrap_or(0),
            max_level: r
                .i32(key(&mut buf, "maxPlayerLevel", prefix, i))
                .unwrap_or(200),
        });
    }
    out.into()
}

/// Whether the entry's monster record is a boss entry (`ProxyPool::Load`'s entry loader: Hero / Boss /
/// SuperBoss; the enum resolver's memcmp is case-sensitive).
fn is_boss(db: &Database, e: &Entry) -> bool {
    db.get_sym(e.sym)
        .and_then(|m| m.str("monsterClassification"))
        .is_some_and(|c| matches!(c, "Hero" | "Boss" | "SuperBoss"))
}

fn eligible(e: &Entry, level: i32) -> bool {
    // The engine tests `limit != 0` (`ProxyPool::SpawnMonsters`); a negative limit (bad data)
    // would never count down to 0 and loop the always-spawn pass forever.
    e.limit > 0 && level >= e.min_level && level <= e.max_level
}

fn pick(entries: &mut [Entry], level: i32, rng: &mut Rng) -> Option<usize> {
    let total = weight_sum(
        entries
            .iter()
            .filter(|e| eligible(e, level))
            .map(|e| e.weight),
    );
    if !entries.iter().any(|e| eligible(e, level)) {
        return None;
    }
    let roll = irange(rng, 0, total);
    let mut acc = 0;
    for (i, e) in entries.iter_mut().enumerate() {
        if eligible(e, level) {
            acc = i32::saturating_add(acc, e.weight);
            if roll <= acc {
                e.limit -= 1;
                return Some(i);
            }
        }
    }
    None
}

/// Difficulty column (0 normal, 1 elite, 2 ultimate) of a `a;b;c` table value.
fn by_difficulty(r: Option<&Record>, key: &str, difficulty: usize) -> f32 {
    // `LoadTableBinary::GetArrayFloat` clamps an index past the end to the last element.
    r.and_then(|r| crate::stats::level_value(r, key, difficulty))
        .unwrap_or(0.0)
}

/// `Proxy::SetDesignerLimits`: the area level for `player_level` under the
/// area's `(min, max, offset)` limits.
pub fn area_level(player_level: i32, limits: Option<(u32, u32, i32)>) -> i32 {
    let Some((min, max, offset)) = limits else {
        return player_level;
    };
    let v = (player_level + offset).max(0) as u32;
    let v = if min != 0 && v < min {
        min
    } else if max != 0 {
        v.min(max)
    } else {
        v
    };
    v as i32
}

fn monster_level(db: &Database, e: &Entry, area_level: i32, rng: &mut Rng) -> i32 {
    let vars =
        |k: &str| (k.eq_ignore_ascii_case("averagePlayerLevel")).then_some(area_level as f32);
    let r = e.variance.and_then(|v| db.get_sym(v));
    let eq = |key: &str| {
        r.and_then(|r| r.str(key).and_then(|s| eval(r, key, s, &vars)))
            .map_or(area_level, |x| x as i32)
    };
    let (mut lo, hi) = (
        eq("minVarianceEquationNormal"),
        eq("maxVarianceEquationNormal"),
    );
    if lo > hi {
        lo = hi;
    }
    irange(rng, lo, hi).max(1)
}

/// Entry `index` of a challenge adjustment's spawn offsets (spawnMin,
/// spawnMax, championMin, championMax), entry 0 when `index` is past the
/// `spawnMinAdj` list; shorter other lists read 0 (`ChallengeAdjustment::Load`,
/// `ProxyPool::SpawnMonsters`).
fn challenge_spawn_adj(c: &Record, index: usize) -> [i32; 4] {
    let n = c.f32s_iter("spawnMinAdj").count();
    if n == 0 {
        return [0; 4];
    }
    let i = if index < n { index } else { 0 };
    [
        "spawnMinAdj",
        "spawnMaxAdj",
        "spawnChampionMinAdj",
        "spawnChampionMaxAdj",
    ]
    .map(|k| c.f32s_iter(k).nth(i).map_or(0, |v| v as i32))
}

pub fn run_pool(
    db: &Database,
    pool: &str,
    player_level: i32,
    area: i32,
    mode: Mode,
    bosses: &SymSet,
    rng: &mut Rng,
) -> Vec<Spawn> {
    let difficulty = mode.difficulty;
    let Some(r) = db.get(pool) else {
        return Vec::new();
    };
    let raw_max = r.i32("spawnMax").unwrap_or(0);
    let raw_champ_max = r.i32("championMax").unwrap_or(0);
    let mut spawn_min = r.i32("spawnMin").unwrap_or(0);
    let mut spawn_max = raw_max;
    let mut champ_min = r.i32("championMin").unwrap_or(0);
    let mut champ_max = raw_champ_max;
    if !r.bool("ignoreGameBalance") {
        let g = db.get("records/game/gameproxies.dbr");
        let adj = |v: &mut i32, key: &str, modkey: &str| {
            *v = (*v as f32 + by_difficulty(g, key, difficulty)) as i32;
            let m = by_difficulty(g, modkey, difficulty);
            if m > 0.0 {
                *v = (m * 0.01 * *v as f32) as i32;
            }
        };
        adj(&mut spawn_min, "spawnMin", "spawnMinModifier");
        adj(&mut spawn_max, "spawnMax", "spawnMaxModifier");
        adj(&mut champ_min, "championMin", "championMinModifier");
        adj(&mut champ_max, "championMax", "championMaxModifier");
        // Challenge adjustment spawn offsets, added after the % modifiers (`ProxyPool::SpawnMonsters`).
        // `GameEngine::GetChallengeAdjustment` by mode / plain difficulty (no Veteran test): campaign
        // difficulty 0 / 1 → `gameengine.dbr` `challengeAdjustment`, 2 → `gameascendant.dbr`
        // `ultimateChallangeAdjustment`. Entry `GameEngine::GetDifficultyRamp` (`GameInfo::GetChallenge`
        // at game start), entry 0 when out of range (`ChallengeAdjustment::Load`: one per `spawnMinAdj`).
        let challenge = if mode.ramp.is_some() {
            // The Crucible's: the survival adjustment of the game difficulty (`survivalinfo.dbr`).
            let key = ["survivalAdjustmentNormal", "survivalAdjustmentElite"]
                .get(difficulty)
                .copied()
                .unwrap_or("survivalAdjustmentUltimate");
            db.get("records/game/gameengine.dbr")
                .and_then(|e| e.str("survivalRecord").and_then(|p| db.get(p)))
                .and_then(|i| i.str(key).and_then(|p| db.get(p)))
        } else if difficulty == 2 {
            crate::actor::ultimate_challenge(db)
        } else {
            db.get("records/game/gameengine.dbr")
                .and_then(|e| e.str("challengeAdjustment").and_then(|p| db.get(p)))
        };
        if let Some(c) = challenge {
            let [a, b, cmin, cmax] =
                challenge_spawn_adj(c, mode.ramp.unwrap_or(mode.challenge) as usize);
            spawn_min += a;
            spawn_max += b;
            champ_min += cmin;
            champ_max += cmax;
        }
    }
    if let Some(eq) = r.str("proxyPoolEquation").and_then(|p| db.get(p)) {
        let run = |v: &mut i32, key: &str| {
            if let Some(src) = eq.str(key) {
                let pv = *v as f32;
                let vars = move |k: &str| (k.eq_ignore_ascii_case("poolValue")).then_some(pv);
                if let Some(x) = eval(eq, key, src, &vars) {
                    *v = x as i32;
                }
            }
        };
        run(&mut spawn_min, "spawnMinEquation");
        run(&mut spawn_max, "spawnMaxEquation");
        run(&mut champ_min, "championMinEquation");
        run(&mut champ_max, "championMaxEquation");
    }
    for v in [
        &mut spawn_min,
        &mut spawn_max,
        &mut champ_min,
        &mut champ_max,
    ] {
        *v = (*v).min(MAX_SPAWNS);
    }

    let baked = POOLS.get_or_fresh(r, || PoolEntries {
        normal: entries(r, "", raw_max),
        champs: entries(r, "Champion", raw_champ_max),
    });
    let mut normal = baked.normal.to_vec();
    let mut champs = baked.champs.to_vec();
    // A boss already in the game never spawns again.
    for e in normal.iter_mut().chain(&mut champs) {
        if bosses.contains(&e.sym) && is_boss(db, e) {
            e.limit = 0;
        }
    }
    let mut out: Vec<Spawn> = Vec::new();
    let emit = |list: &[Entry], i: usize, champion: bool, out: &mut Vec<Spawn>, rng: &mut Rng| {
        let e = &list[i];
        out.push(Spawn {
            record: e.sym,
            level: monster_level(db, e, area, rng),
            champion,
            boss: is_boss(db, e),
        });
    };

    let chance = r.f32("championChance").unwrap_or(0.0);
    if chance <= 0.0 || rng.unit() * 100.0 <= chance {
        while let Some(i) = champs
            .iter()
            .position(|e| e.always && eligible(e, player_level))
        {
            champs[i].limit -= 1;
            emit(&champs, i, true, &mut out, rng);
        }
        let n = irange(rng, champ_min, champ_max);
        for _ in 0..n {
            let Some(i) = pick(&mut champs, player_level, rng) else {
                break;
            };
            emit(&champs, i, true, &mut out, rng);
        }
        while (out.len() as i32) < champ_min {
            let Some(i) = pick(&mut champs, player_level, rng) else {
                break;
            };
            emit(&champs, i, true, &mut out, rng);
        }
    }

    while let Some(i) = normal
        .iter()
        .position(|e| e.always && eligible(e, player_level))
    {
        normal[i].limit -= 1;
        emit(&normal, i, false, &mut out, rng);
    }
    let lo = spawn_min.max(0).min(spawn_max);
    let n = irange(rng, lo, spawn_max) - out.len() as i32;
    for _ in 0..n.max(0) {
        let Some(i) = pick(&mut normal, player_level, rng) else {
            break;
        };
        emit(&normal, i, false, &mut out, rng);
    }
    while (out.len() as i32) < lo {
        let Some(i) = pick(&mut normal, player_level, rng) else {
            break;
        };
        emit(&normal, i, false, &mut out, rng);
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct ProxyRun {
    pub monsters: Vec<Spawn>,
    pub accessories: Vec<String>,
    /// Boss records this run spawned and the proxy does not ignore the restriction for
    /// (`ProxyPool::CreateEntry` → `RegisterProxyHeroBoss`): the host adds them to the session registry.
    pub register_bosses: Vec<Sym>,
}

/// Runs a proxy record: the chance to run, the pool choice, the pool, the
/// accessory pool (a trove at `trove_chance` %, [`crate::ascendant::trove_chance`]).
#[allow(clippy::too_many_arguments, reason = "flat sim-run parameters")]
pub fn run_proxy(
    db: &Database,
    proxy: &str,
    player_level: i32,
    area: i32,
    mode: Mode,
    trove_chance: f32,
    is_day: bool,
    bosses: &SymSet,
    ignore_boss: bool,
    rng: &mut Rng,
) -> ProxyRun {
    run_proxy_shared(
        db,
        proxy,
        player_level,
        area,
        mode,
        trove_chance,
        is_day,
        &mut None,
        bosses,
        ignore_boss,
        rng,
    )
}

/// A `Proxy`'s pool candidates, in record order, as `(pool, weight, time)` with `time` 0 Always, 1 Day,
/// 2 anything else (`Proxy::InitializePools`, `Proxy::LoadPoolSelection`): the six `pool<N>` / `weight<N>` /
/// `time<N>` columns of the game difficulty. Ultimate Veteran reads `poolLegendaryVeteran<N>`, then (every
/// Ultimate game, appended) `poolLegendary<N>`; with nothing found Elite and Ultimate read `poolEpic<N>`; with
/// nothing found yet the plain `pool<N>`. An empty pool name skips its slot; `time` is matched exactly.
fn pool_selection(r: &Record, mode: Mode) -> Vec<(&'static str, i32, u8)> {
    /// Column families: `LegendaryVeteran`, `Legendary`, `Epic`, plain.
    type Columns = [Box<[(&'static str, i32, u8)]>; 4];
    static COLUMNS: Side<Columns> = Side::new();
    fn load(r: &Record) -> Columns {
        let mut buf = String::new();
        ["LegendaryVeteran", "Legendary", "Epic", ""].map(|prefix| {
            let mut out = Vec::new();
            for i in 1..=6 {
                let Some(pool) = r.str(key(&mut buf, "pool", prefix, i)) else {
                    continue;
                };
                let time = match r.str(key(&mut buf, "time", prefix, i)).unwrap_or("Always") {
                    "Always" => 0,
                    "Day" => 1,
                    _ => 2,
                };
                out.push((
                    pool,
                    r.i32(key(&mut buf, "weight", prefix, i)).unwrap_or(0),
                    time,
                ));
            }
            out.into()
        })
    }
    let cols = COLUMNS.get_or_fresh(r, || load(r));
    let mut out = Vec::new();
    if mode.difficulty == 2 {
        if mode.ultimate_veteran() {
            out.extend_from_slice(&cols[0]);
        }
        out.extend_from_slice(&cols[1]);
    }
    if out.is_empty() && mode.difficulty >= 1 {
        out.extend_from_slice(&cols[2]);
    }
    if out.is_empty() {
        out.extend_from_slice(&cols[3]);
    }
    out
}

/// [`run_proxy`] for a proxy of a "Unified Entities" group (`Proxy::InitializePools`' use of
/// `GameEngine::GetEntityUnificationIndex` / `SetEntityUnificationIndex`): `pick` is
/// the group's stored index into this proxy's [`pool_selection`] (`Proxy::SelectPool` indexes the whole list,
/// the pools of the other time of day included, and `Proxy::GetPoolName` takes it as is: no time check); with
/// `None` the pool is chosen by weight among the ones its time of day allows and its index stored in `pick`.
/// An index past the list gives the proxy no pool.
#[allow(clippy::too_many_arguments, reason = "flat sim-run parameters")]
pub fn run_proxy_shared(
    db: &Database,
    proxy: &str,
    player_level: i32,
    area: i32,
    mode: Mode,
    trove_chance: f32,
    is_day: bool,
    pick: &mut Option<usize>,
    bosses: &SymSet,
    ignore_boss: bool,
    rng: &mut Rng,
) -> ProxyRun {
    let mut out = ProxyRun::default();
    let Some(r) = db.get(proxy) else { return out };
    let chance = r.f32("chanceToRun").unwrap_or(0.0);
    if chance > 0.0 && rng.unit() * 100.0 > chance {
        return out;
    }
    let want = if is_day { 1 } else { 2 };
    let pools = pool_selection(r, mode);
    let allowed = |t: u8| t == 0 || t == want;
    let chosen = match *pick {
        Some(i) => Some(i).filter(|i| *i < pools.len()),
        None => {
            let total = weight_sum(pools.iter().filter(|p| allowed(p.2)).map(|p| p.1));
            let roll = irange(rng, 0, total);
            let mut acc = 0;
            let found = pools.iter().position(|&(_, w, t)| {
                allowed(t) && {
                    acc = i32::saturating_add(acc, w);
                    roll <= acc
                }
            });
            *pick = found;
            found
        }
    };
    if let Some(i) = chosen {
        out.monsters = run_pool(db, pools[i].0, player_level, area, mode, bosses, rng);
    }
    out.accessories
        .extend(run_accessory(db, r, mode.difficulty, trove_chance, rng));
    if !ignore_boss {
        out.register_bosses = out
            .monsters
            .iter()
            .filter(|m| m.boss)
            .map(|m| m.record)
            .collect();
    }
    out
}

/// An endless-dungeon proxy's pool choice (`ProxyEndless::InitializePools`): the pool
/// columns follow the game difficulty (Normal `poolN` / `weightN`, Elite `poolEpicN` / `weightEpicN`,
/// Ultimate `poolLegendaryN` / `weightLegendaryN`, N up to 50; an empty column falls back to the one below);
/// one pool is chosen by weight (`Proxy::SelectPool`) and run like a `Proxy`'s ([`run_pool`]). There is no
/// time-of-day or `chanceToRun` gate.
///
/// Unification (same function): `pick` is the index stored under the proxy's "Unified Entities" group
/// (`GameEngine::GetEntityUnificationIndex`), used as is: past THIS proxy's candidate list the proxy gets no pool
/// and spawns nothing (`Proxy::GetPoolName`). Without one the weighted pick is stored in `pick`
/// (`SetEntityUnificationIndex`). PORT: the engine asks only for a proxy of an "Endless Dungeon Proxies" group
/// (type != 0); here any unified `ProxyEndless` does (no stock `ProxyEndless` is unified).
#[allow(clippy::too_many_arguments, reason = "flat sim-run parameters")]
pub fn run_endless_proxy(
    db: &Database,
    proxy: &str,
    player_level: i32,
    area: i32,
    mode: Mode,
    pick: &mut Option<usize>,
    bosses: &SymSet,
    rng: &mut Rng,
) -> Vec<Spawn> {
    let Some(r) = db.get(proxy) else {
        return Vec::new();
    };
    let columns: &[(&str, &str)] = match mode.difficulty {
        0 => &[("pool", "weight")],
        1 => &[("poolEpic", "weightEpic"), ("pool", "weight")],
        _ => &[
            ("poolLegendary", "weightLegendary"),
            ("poolEpic", "weightEpic"),
            ("pool", "weight"),
        ],
    };
    let mut buf = String::new();
    let pools: Vec<(&str, i32)> = columns
        .iter()
        .map(|(p, w)| {
            (1..=50)
                .filter_map(|i| {
                    let pool = r.str(key(&mut buf, p, "", i))?;
                    Some((pool, r.i32(key(&mut buf, w, "", i)).unwrap_or(0)))
                })
                .collect::<Vec<_>>()
        })
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    let chosen = match *pick {
        Some(i) => pools.get(i),
        None => {
            let total = weight_sum(pools.iter().map(|p| p.1));
            let roll = irange(rng, 0, total);
            let mut acc = 0;
            let found = pools.iter().position(|(_, w)| {
                acc = i32::saturating_add(acc, *w);
                roll <= acc
            });
            *pick = found;
            found.map(|i| &pools[i])
        }
    };
    match chosen {
        Some((pool, _)) => run_pool(db, pool, player_level, area, mode, bosses, rng),
        None => Vec::new(),
    }
}

/// A shrine proxy's accessory (`ProxyEndless::InitializePools` / `ProxyAccessoryPool::RunPool`):
/// one of the `accessoryN` pools (N = 1..5) by `accessoryWeightN` (the Epic / Legendary
/// columns on those difficulties, an empty column falls back to the one below), then the pool's
/// `fixedItemName1..10` like [`run_accessory`]. A proxy without accessory pools (a monster proxy) gives nothing.
/// Ignores the dungeon's used pools ([`pick_endless_accessory`] honours them).
pub fn run_endless_accessory(
    db: &Database,
    proxy: &str,
    difficulty: usize,
    rng: &mut Rng,
) -> Option<String> {
    pick_endless_accessory(db, proxy, difficulty, &[], rng).and_then(|(_, item)| item)
}

/// [`run_endless_accessory`] as `ProxyEndless::InitializeAccessoryPool` runs it: the pools in `used`
/// (`DungeonGenerator.blacklistedShrinePools`) are not candidates. Returns the chosen pool's name and its item
/// (None when the pool's `fixedItemChance` failed); `None` when every pool is used (`SelectAccessory` returns -1:
/// the proxy places no shrine).
pub fn pick_endless_accessory(
    db: &Database,
    proxy: &str,
    difficulty: usize,
    used: &[String],
    rng: &mut Rng,
) -> Option<(String, Option<String>)> {
    let r = db.get(proxy)?;
    let columns: &[(&str, &str)] = match difficulty {
        0 => &[("accessory", "accessoryWeight")],
        1 => &[
            ("accessoryEpic", "accessoryWeightEpic"),
            ("accessory", "accessoryWeight"),
        ],
        _ => &[
            ("accessoryLegendary", "accessoryWeightLegendary"),
            ("accessoryEpic", "accessoryWeightEpic"),
            ("accessory", "accessoryWeight"),
        ],
    };
    let mut buf = String::new();
    let pools: Vec<(&str, i32)> = columns
        .iter()
        .map(|(p, w)| {
            (1..=5)
                .filter_map(|i| {
                    let pool = r.str(key(&mut buf, p, "", i))?;
                    Some((pool, r.i32(key(&mut buf, w, "", i)).unwrap_or(0)))
                })
                .collect::<Vec<_>>()
        })
        .find(|v| !v.is_empty())?;
    let pools: Vec<(&str, i32)> = pools
        .into_iter()
        .filter(|(p, _)| !used.iter().any(|u| u.eq_ignore_ascii_case(p)))
        .collect();
    let roll = irange(rng, 0, weight_sum(pools.iter().map(|p| p.1)));
    let mut acc = 0;
    let &(pool_name, _) = pools.iter().find(|(_, w)| {
        acc = i32::saturating_add(acc, *w);
        roll <= acc
    })?;
    let Some(pool) = db.get(pool_name) else {
        return Some((pool_name.to_owned(), None));
    };
    if irange(rng, 0, 100) > pool.i32("fixedItemChance").unwrap_or(0) {
        return Some((pool_name.to_owned(), None));
    }
    Some((pool_name.to_owned(), fixed_item(pool, rng)))
}

/// An accessory pool's `fixedItemName/Weight1..10` pick (`IGenerate(0, Σw)`, first cumulative weight ≥ the
/// roll).
fn fixed_item(pool: &Record, rng: &mut Rng) -> Option<String> {
    let mut buf = String::new();
    let items: Vec<(&str, i32)> = (1..=10)
        .filter_map(|i| {
            Some((
                pool.str(key(&mut buf, "fixedItemName", "", i))?,
                pool.i32(key(&mut buf, "fixedItemWeight", "", i))
                    .unwrap_or(0),
            ))
        })
        .collect();
    let roll = irange(rng, 0, weight_sum(items.iter().map(|i| i.1)));
    let mut acc = 0;
    items
        .iter()
        .find(|(_, w)| {
            acc = i32::saturating_add(acc, *w);
            acc >= roll
        })
        .map(|(n, _)| n.to_string())
}

/// The accessory pool (`Proxy::InitializePools`, `ProxyAccessoryPool::RunPool`): `accessoryLegendary1` on
/// Ultimate, `accessoryEpic1` on Elite/Ultimate, else `accessory1` (the first non-empty one), gated by
/// `fixedItemChance` (`IGenerate(0, 100) <= chance`). An accessory that names a `Proxy` instead of a pool has
/// no fixed items: nothing.
fn run_accessory(
    db: &Database,
    proxy: &Record,
    difficulty: usize,
    trove_chance: f32,
    rng: &mut Rng,
) -> Option<String> {
    let mut keys = Vec::new();
    if difficulty == 2 {
        keys.push("accessoryLegendary1");
    }
    if difficulty >= 1 {
        keys.push("accessoryEpic1");
    }
    keys.push("accessory1");
    let pool = db.get(keys.into_iter().find_map(|k| proxy.str(k))?)?;
    // A treasure trove: the pool's `ascendantFixedItem` instead (`Proxy::RunProxy`).
    let trove = pool.str("ascendantFixedItem").map(str::to_owned);
    let trove = trove.filter(|_| crate::ascendant::roll(rng, trove_chance));
    if irange(rng, 0, 100) > pool.i32("fixedItemChance").unwrap_or(0) {
        return None;
    }
    if trove.is_some() {
        return trove;
    }
    fixed_item(pool, rng)
}
