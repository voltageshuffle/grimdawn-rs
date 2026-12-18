//! Player/world facts the story layer reads and the [`Effect`]s it asks the host to apply.
use crate::prelude::*;
use anvil_platform::collections::{DenseSet, HashSet, IdMap, IdSet, InsertMap};
use anvil_platform::collections::{SortedMap, SortedSet};
use anvil_platform::slice::SliceSort as _;
use anvil_platform::string::StrExt;
use gd_formats::sym::Sym;

/// Game difficulty (`Game.Difficulty` in Lua: Normal 0, Epic 1, Legendary 2).
pub const DIFFICULTIES: usize = 3;

#[derive(Clone, Default)]
pub struct Player {
    /// Object id of the player entity (what `Game.GetLocalPlayer()` wraps).
    pub id: u32,
    pub name: String,
    /// Creature record (triggers' `detectableNames` match it).
    pub record: Option<Sym>,
    pub level: u32,
    pub experience: u32,
    pub money: u32,
    /// The Crucible's tributes (Character dword 1458), at most [`MAX_TRIBUTE`].
    pub tribute: u32,
    pub total_devotion: u32,
    /// `PlayStats.difficultySkips` (block 12): bit 1 Normal, bit 2 Elite.
    pub difficulty_skip: u8,
    pub hardcore: bool,
    /// The player is dead (`Game.PlayersDead`; the host mirrors it).
    pub dead: bool,
    /// The map region the player stands in (index into the world map's regions; the host mirrors it):
    /// `Player:InEndlessDungeon` and the Shattered Realm's floor tests.
    pub region: Option<usize>,
    /// Mastery indices the player has (`HasMastery` condition / `Player:HasMastery`).
    pub masteries: Vec<u32>,
    /// Faction standings by [`gd_rules::faction::from_string`].
    pub factions: Factions,
    /// [`item_key`] → count in the inventory (bags and the held item, not the equipment).
    // Item counts: hashed keys (not dense ids), cleared and refilled from the inventory, tens to hundreds.
    pub items: InsertMap<u64, u32>,
    /// [`item_key`] → count in the personal and transfer stashes
    /// and the blacksmith's materials (what `Player::GetItemCountInStashes`
    /// adds to the inventory count).
    // As `items`.
    pub stored_items: InsertMap<u64, u32>,
    /// [`item_key`] → count of incomplete relics and charms (`ItemRelic::IsComplete` false) among
    /// `items` and the stash sacks of `stored_items`: what the complete-only filter leaves out.
    // As `items`.
    pub incomplete_items: InsertMap<u64, u32>,
    /// The bags (main bag first) as the host has them: what `Player.IsSpaceAvailable` searches.
    pub bags: anvil_platform::collections::ArrayVec<
        gd_formats::inventory::Sack<BagItem>,
        { gd_formats::inventory::MAX_SACKS },
    >,
    /// Trigger tokens of the current difficulty (`Player::HasToken`).
    pub tokens: Tokens,
    pub toggled_skills: gd_formats::sym::SymSet,
    pub buffs: gd_formats::sym::SymSet,
    pub position: [f32; 3],
}

/// An item in the player's bags as `Player.IsSpaceAvailable` sees it: its record and whether its stack has
/// room for one more (`InventorySack::GetNotFullItem`).
#[derive(Clone, PartialEq, Eq)]
pub struct BagItem {
    pub record: String,
    pub stack_room: bool,
}

/// The most tributes a character holds (`Character::AddTribute`).
pub const MAX_TRIBUTE: u32 = 150;

/// The key of an item record in the [`Player`]'s counts: its name hashed ignoring ASCII case (FNV-1a), so a lookup
/// or an update neither lower-cases nor allocates.
pub fn item_key(record: &str) -> u64 {
    record.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b.to_ascii_lowercase())).wrapping_mul(0x0100_0000_01b3)
    })
}

impl Player {
    pub fn new_character(id: u32, name: &str) -> Self {
        Self {
            id,
            name: name.into(),
            record: Some(Sym::new("records/creatures/pc/malepc01.dbr")),
            level: 1,
            ..Default::default()
        }
    }
    pub fn item_count(&self, record: &str) -> u32 {
        self.items.get(&item_key(record)).copied().unwrap_or(0)
    }
    /// `Player::GetItemCountInStashes` with flags (`complete_only`, 0, 1, 0): inventory (no equipment) +
    /// blacksmith materials (unfiltered) + personal stash sacks + transfer stash. `complete_only` skips
    /// incomplete relics and charms in the inventory and sacks.
    pub fn item_count_in_stashes(&self, record: &str, complete_only: bool) -> u32 {
        let key = item_key(record);
        let get = |m: &InsertMap<u64, u32>| m.get(&key).copied().unwrap_or(0);
        let n = get(&self.items) + get(&self.stored_items);
        if complete_only {
            n.saturating_sub(get(&self.incomplete_items))
        } else {
            n
        }
    }
    pub fn add_items(&mut self, record: &str, delta: i64) {
        let e = self.items.entry(item_key(record)).or_default();
        *e = (*e as i64 + delta).max(0) as u32;
    }
    /// A script's standing with the faction `name` (`USER5`, `SURVIVORS`, ..., any case); 0 for an unknown name.
    pub fn faction(&self, name: &str) -> f32 {
        gd_rules::faction::from_string(name).map_or(0.0, |i| self.factions.0[i])
    }
}

/// The standings with the factions, by their index in [`gd_rules::faction::KEYS`].
#[derive(Clone, PartialEq)]
pub struct Factions(pub [f32; gd_rules::faction::FACTION_COUNT]);

impl Default for Factions {
    fn default() -> Self {
        Self([0.0; gd_rules::faction::FACTION_COUNT])
    }
}

/// The trigger tokens held: matched by interned name, kept as written (sorted, as the save lists them).
#[derive(Clone, Default, PartialEq)]
pub struct Tokens {
    text: Vec<String>,
    set: gd_formats::sym::SymSet,
}

impl Tokens {
    pub fn contains(&self, token: &str) -> bool {
        Sym::get(token).is_some_and(|s| self.set.contains(&s))
    }
    pub fn contains_sym(&self, token: Sym) -> bool {
        self.set.contains(&token)
    }
    pub fn insert(&mut self, token: &str) {
        if self.set.insert(Sym::new(token)) {
            let at = self.text.partition_point(|t| t.as_str() < token);
            self.text.insert(at, token.to_owned());
        }
    }
    pub fn remove(&mut self, token: &str) {
        if let Some(s) = Sym::get(token)
            && self.set.remove(&s)
        {
            self.text.retain(|t| Sym::get(t) != Some(s));
        }
    }
    pub fn iter(&self) -> core::slice::Iter<'_, String> {
        self.text.iter()
    }
    pub fn len(&self) -> usize {
        self.text.len()
    }
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

impl FromIterator<String> for Tokens {
    fn from_iter<I: IntoIterator<Item = String>>(it: I) -> Self {
        let mut t = Self::default();
        for s in it {
            t.insert(&s);
        }
        t
    }
}

#[derive(Clone)]
pub struct GameInfo {
    pub difficulty: u32,
    pub challenge: u32,
    pub owned_dlc: Vec<u32>,
    /// Milliseconds since the session started (`Time.Now`, `Game.GetGameTime`).
    pub time_ms: u64,
    /// Lua `Server` global; single player is its own server.
    pub server: bool,
    /// The installed altar formulas' `luaToken` levels.
    pub ascendant_tokens: Vec<(String, u32)>,
    /// `GameInfo::GetMode() == 1`: a Crucible session.
    pub survival_mode: bool,
    pub survival: Survival,
    /// `Npc.talkCooldown` (set to 1000 ms by `Npc::Converse`, counted down by `Npc::UpdateSelf`): the NPCs that
    /// cannot be talked to until the `time_ms` given. Entries are dropped when a new one is added after they pass.
    pub talk_ready: Vec<(u32, u64)>,
}

/// Shattered Realm state behind the `Game.*Endless*` bindings.
#[derive(Clone, Default)]
pub struct Endless {
    /// `GameEngine::dungeonsGenerated`: the `tierDifficulty` of the equations.
    pub generated: u32,
    pub recent: anvil_platform::collections::ArrayVec<Sym, { crate::endless::RECENT_FLOORS }>,
    pub dungeon: Option<crate::endless::Dungeon>,
    /// What the generator reads of the world map (pre-built by the host at session load).
    pub map: Option<Box<crate::endless::EndlessMap>>,
    pub next_id: u32,
    /// `EndlessDungeon_Generator.bossDead` / `.bonusComplete`.
    pub boss_dead: bool,
    pub bonus_complete: bool,
    /// The hub door the script passed to `GenerateEndlessDungeon`: once open, it teleports to the active
    /// floor's entrance.
    pub entrance_door: Option<u32>,
    /// Charges of the soul buff (the essences picked up while it ran).
    pub soul_charges: u32,
    /// (level, entity index) keys of the proxies activated in the running dungeon, by floor index.
    pub activated: Vec<(usize, (usize, u32))>,
    /// Keys of proxies activated in an older dungeon whose level state the host still keeps.
    pub stale: Vec<(usize, u32)>,
    /// `EndlessDungeon_Generator.timerStarted`, cleared at each generation.
    pub timer_started: bool,
    /// `EndlessDungeon_Generator.timerEverRan`, kept across generations.
    pub timer_ever: bool,
    pub chain: KillChain,
    /// Essence items a monster of the dungeon dropped, consumed by the host at once.
    pub essence_queue: Vec<String>,
    /// Cinematic texts the host shows (`ShowCinematicText` type 9: the bonus time texts), already formatted.
    pub texts: Vec<String>,
    /// Proxy keys of a finished floor whose monsters the host must kill (`KillMonstersInRegion`).
    pub kill_keys: Vec<(usize, u32)>,
}

/// The kill chain (`GameEngine::OnCreatureDeath`): kills in a row and the ms left before the chain pays out.
#[derive(Clone, Default, PartialEq)]
pub struct KillChain {
    pub count: u32,
    pub timer_ms: i32,
}

impl KillChain {
    pub fn kill(&mut self, reset_ms: i32) {
        self.count += 1;
        self.timer_ms = reset_ms;
    }

    /// The pause timer runs; once it is out with `killCountMinimum` kills the chain ends and, when the boss is not
    /// dead, its bonus (ms) is returned for the caller to add to the running timer. `EndlessDungeon_Generator::Update`:
    /// a pause below the minimum keeps the count (only a payout or the generator's `Clear` zeroes it), so the next
    /// kills add to it.
    pub fn tick(
        &mut self,
        dt_ms: i32,
        boss_dead: bool,
        rs: &crate::endless::Ruleset,
    ) -> Option<i32> {
        if self.count == 0 || self.timer_ms <= 0 {
            return None;
        }
        self.timer_ms -= dt_ms;
        if self.timer_ms > 0 || self.count < rs.kill_count_minimum {
            return None;
        }
        let kills = core::mem::take(&mut self.count);
        self.timer_ms = 0;
        if boss_dead {
            return None;
        }
        rs.kill_chain_bonus_ms(kills)
    }
}

impl Endless {
    /// `IsRegionInDungeon(region, activeOnly)`.
    pub fn in_dungeon(&self, region: usize, active_only: bool) -> bool {
        self.dungeon.as_ref().is_some_and(|d| {
            d.floors
                .iter()
                .enumerate()
                .any(|(i, f)| f.regions.contains(&region) && (!active_only || i == d.active))
        })
    }

    /// `GetFloorNumber`: the index of the floor holding `region` (the boss floor included).
    pub fn floor_of(&self, region: usize) -> Option<usize> {
        self.dungeon
            .as_ref()?
            .floors
            .iter()
            .position(|f| f.regions.contains(&region))
    }

    /// The progress of the floor holding `region` as a fraction of its total (the HUD's bar,
    /// `UIEndlessHud::Update`: floor progress / max floor progress of the player's region).
    pub fn progress_of(&self, region: usize) -> f32 {
        let Some(f) = self
            .floor_of(region)
            .and_then(|i| self.dungeon.as_ref()?.floors.get(i))
        else {
            return 0.0;
        };
        if f.total <= 0.0 {
            0.0
        } else {
            (f.progress / f.total).clamp(0.0, 1.0)
        }
    }

    /// `IsBossRegion`.
    pub fn is_boss_region(&self, region: usize) -> bool {
        self.dungeon.as_ref().is_some_and(|d| {
            d.floors
                .iter()
                .any(|f| f.floor.boss && f.regions.contains(&region))
        })
    }
}

/// Crucible session state behind the `Game.*Survival*` bindings (Game.dll `PlayStats` and `GameEngine`).
/// Only the greatest-difficulty / greatest-wave / greatest-score fields are saved.
#[derive(Clone, PartialEq)]
pub struct Survival {
    pub wave_tier: u32,
    /// `SetDifficultyRamp` (`Monster::OnDifficultyRampLevel`).
    pub difficulty_ramp: u32,
    /// 1..=10: `SetSurvivalTimer` raises it when the timer still ran.
    pub multiplier: u32,
    pub timer_ms: i32,
    /// `PlayStats.score`: the run's score; kills stop adding once `score_locked` (`PlayStats.scoreLocked`,
    /// `SaveSurvivalScore`). Reset with the event.
    pub score: u32,
    pub score_locked: bool,
    /// The saved records (`player.gdc` header / block 12): greatest survival difficulty
    /// completed, greatest wave tier and score ever; the run's values merge in at save.
    pub greatest_difficulty: u8,
    pub greatest_wave: u32,
    pub greatest_score: u32,
    /// `PlayStats.defensesBuilt` / `PlayStats.powerUps` (block 12): `SURVIVALMODE_DEFENSEBUILT` /
    /// `SURVIVALMODE_POWERUPACTIVE` grants.
    pub defenses_built: u32,
    pub power_ups: u32,
    /// Counters of the HUD's events (`UISurvivalHud`): the pane
    /// plays a glow (and sound) when one rises: 63 tribute gained, 64 multiplier up / reset, 65 timer add.
    pub tribute_gains: u32,
    pub multiplier_ups: u32,
    pub multiplier_resets: u32,
    pub timer_adds: u32,
    /// Outside the Crucible: event 64 with its byte false (the reset found the timer out), the Shattered Realm
    /// HUD's `timerFailedSound`; and event 65 with a negative amount (a death's penalty: the timer glow only).
    pub timer_failures: u32,
    pub timer_cuts: u32,
    /// The 10 s warning (GameEvent 66) fired for this timer.
    pub warned: bool,
    pub restarts: u32,
    pub event_in_progress: bool,
    /// `EnableRespawn` / `DisableRespawn` (`GameEngine.respawnEnabled`): the player's respawn.
    pub respawn: bool,
    /// `EnableRespawn` was called: a one-shot respawn request the host consumes.
    pub respawn_requested: bool,
    /// `AllowNpcTalk` (`GameEngine.npcTalkAllowed`), read by `Story::npc_available`.
    pub npc_talk: bool,
    /// `KillAllMonstersOnNextRespawn` (`GameEngine.killAllMonstersOnNextRespawn`).
    pub kill_on_respawn: bool,
    /// Mutator record paths (`GameEngine.mutators`), deduplicated.
    pub mutators: Vec<String>,
    /// HUD objective lines: localisation tag and its int.
    pub objectives: Vec<(String, i32)>,
}

impl Default for Survival {
    fn default() -> Self {
        Self {
            wave_tier: 0,
            difficulty_ramp: 0,
            multiplier: 1,
            timer_ms: 0,
            score: 0,
            score_locked: false,
            greatest_difficulty: 0,
            greatest_wave: 0,
            greatest_score: 0,
            defenses_built: 0,
            power_ups: 0,
            tribute_gains: 0,
            multiplier_ups: 0,
            multiplier_resets: 0,
            timer_adds: 0,
            timer_failures: 0,
            timer_cuts: 0,
            warned: false,
            restarts: 0,
            event_in_progress: false,
            respawn: true,
            respawn_requested: false,
            npc_talk: true,
            kill_on_respawn: false,
            mutators: Vec::new(),
            objectives: Vec::new(),
        }
    }
}

impl Survival {
    /// `PlayStats::UpdateBonusTimer`: counts down; clamps at 0 and resets the multiplier
    /// (`crucible`: `GameInfo::GetMode() == 1`). Returns true when the 10 s warning fires (once per timer).
    pub fn tick(&mut self, dt_ms: i32, crucible: bool) -> bool {
        if self.timer_ms <= 0 {
            return false;
        }
        self.timer_ms -= dt_ms;
        let mut warn = false;
        if self.timer_ms < 10_000 && !self.warned {
            self.warned = true;
            warn = true;
        }
        if self.timer_ms <= 0 {
            self.timer_ms = 0;
            self.reset_multiplier(crucible);
        }
        warn
    }

    /// `PlayStats::SetBonusTimer`: the multiplier +1 (max 10) if the old timer was above 0
    /// (`IncrementSurvivalMultiplier`: only in the Crucible, `crucible`).
    pub fn set_timer(&mut self, ms: i32, crucible: bool) {
        if crucible && self.timer_ms > 0 {
            self.multiplier = (self.multiplier + 1).min(10);
            self.multiplier_ups += 1;
        }
        self.timer_ms = ms;
        self.warned = ms < 10_000;
    }

    /// `PlayStats::IncrementKills` (mode 1): while the score is unlocked, adds
    /// `eval(survivalScoreEquation)` of the kill's `monster_score`
    /// (`ResolveEquationVariable`: `survivalCurrentWaveTier`,
    /// `survivalMonsterScore`, `survivalBonusMultiplier`). The u32 truncation is a PORT.
    pub fn add_kill(&mut self, equation: &gd_rules::expr::Expr, monster_score: f32) {
        if self.score_locked {
            return;
        }
        let (tier, mult) = (self.wave_tier as f32, self.multiplier as f32);
        let v = equation.eval(&|name| match name {
            "survivalCurrentWaveTier" => Some(tier),
            "survivalMonsterScore" => Some(monster_score),
            "survivalBonusMultiplier" => Some(mult),
            _ => None,
        });
        self.score = self.score.saturating_add(v.max(0.0) as u32);
    }

    /// `GameEngine::CompleteSurvivalDifficulty(GameDifficulty)` overload: stores `unlocked` (the
    /// difficulty index an `ItemDifficultyUnlock` unlocks) when it is above the greatest. Returns true when stored.
    pub fn unlock_difficulty(&mut self, unlocked: u8) -> bool {
        if unlocked > self.greatest_difficulty {
            self.greatest_difficulty = unlocked.min(2);
            return true;
        }
        false
    }

    /// `GameEngine::CompleteSurvivalDifficulty`:
    /// completing the session's difficulty `d` at or above the greatest completed stores `d + 1`,
    /// capped at 2 (the Ultimate Crucible). Returns true when the stored value changed.
    pub fn complete_difficulty(&mut self, d: u32) -> bool {
        if d as u8 >= self.greatest_difficulty {
            let next = (d as u8 + 1).min(2);
            let changed = next != self.greatest_difficulty;
            self.greatest_difficulty = next;
            return changed;
        }
        false
    }

    /// `PlayStats::TokenGranted`, called by `Player::BestowToken` for every grant (in any
    /// mode, a token already held included): `SURVIVALMODE_DEFENSEBUILT` counts a defense built,
    /// `SURVIVALMODE_POWERUPACTIVE` a power-up (exact names).
    pub fn token_granted(&mut self, token: &str) {
        match token {
            "SURVIVALMODE_DEFENSEBUILT" => self.defenses_built += 1,
            "SURVIVALMODE_POWERUPACTIVE" => self.power_ups += 1,
            _ => {}
        }
    }

    pub fn merge_records(&mut self) {
        self.greatest_wave = self.greatest_wave.max(self.wave_tier);
        self.greatest_score = self.greatest_score.max(self.score);
    }

    pub fn lock_score(&mut self) {
        self.score_locked = true;
    }

    /// `ResetSurvivalTimer` / `PlayStats::ResetBonusTimer` / `SetEndlessTimerInbound`'s reset: the
    /// multiplier reset, then the timer 0.
    pub fn reset_timer(&mut self, crucible: bool) {
        self.reset_multiplier(crucible);
        self.timer_ms = 0;
    }

    /// `PlayStats::ResetSurvivalMultiplier`: in the Crucible a multiplier above 1 goes back
    /// to 1 with event 64 (false: the HUD's subtractor glow and `timerFailedSound`); in any other mode the
    /// multiplier stays and event 64 always goes out with its byte = timer > 0 (true: the Shattered Realm HUD
    /// clears its warning; false: `timerFailedSound`, counted in `timer_failures`).
    fn reset_multiplier(&mut self, crucible: bool) {
        if !crucible {
            if self.timer_ms <= 0 {
                self.timer_failures += 1;
            }
            return;
        }
        if self.multiplier != 1 {
            self.multiplier_resets += 1;
        }
        self.multiplier = 1;
    }

    /// `SurvivalTimerAdd`: only while the timer runs.
    pub fn timer_add(&mut self, ms: i32) {
        if self.timer_ms > 0 {
            // (bad data: the script-controlled amount must not overflow the timer.)
            self.timer_ms = self.timer_ms.saturating_add(ms);
            self.timer_adds += 1;
        }
    }

    /// `PlayStats::IncrementBonusTimer` with a negative amount (a death in the Shattered Realm,
    /// `SetEndlessTimer(-dyingPenalty ms)`): only while the timer runs, no text; its event 65 goes out
    /// with the negative amount (the HUD's glow pulses, `bonusTimeSound` needs > 0: `timer_cuts`).
    /// PORT: the timer stops at 0 (the engine leaves it negative; `UpdateBonusTimer` then skips it, so no
    /// multiplier reset follows either way).
    pub fn timer_subtract(&mut self, ms: i32) {
        if self.timer_ms > 0 {
            self.timer_ms = (self.timer_ms - ms).max(0);
            self.timer_cuts += 1;
        }
    }

    /// `ResetSurvivalEvent`: the run's records are merged first (the engine autosaves before it resets), then
    /// `ResetSurvivalMode` (score, multiplier, timer, wave tier), clear the mutators, ramp 0. Restarts stay.
    pub fn reset_event(&mut self) {
        self.merge_records();
        self.event_in_progress = false;
        self.score = 0;
        self.score_locked = false;
        self.wave_tier = 0;
        self.reset_timer(true);
        self.mutators.clear();
        self.difficulty_ramp = 0;
    }
}

impl Default for GameInfo {
    fn default() -> Self {
        // Steam app ids of the three expansions (OwnsDlc conditions use them).
        Self {
            difficulty: 0,
            challenge: 0,
            owned_dlc: vec![348780, 642280, 1272990],
            time_ms: 0,
            server: true,
            ascendant_tokens: Vec::new(),
            survival_mode: false,
            survival: Survival::default(),
            talk_ready: Vec::new(),
        }
    }
}

/// Engine object classes the Lua API distinguishes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjClass {
    Player,
    Character,
    Npc,
    Proxy,
    Door,
    Lever,
    Chest,
    Destructible,
    Riftgate,
    Shrine,
    AreaTrigger,
    ScriptEntity,
    Item,
    Entity,
}

impl ObjClass {
    pub fn from_record_class(class: &str) -> Self {
        let c = class.to_ascii_lowercase();
        match c.as_str() {
            "player" => Self::Player,
            "npc" | "npcmerchant" | "npcriftmerchant" => Self::Npc,
            "door"
            | "doorbossroom"
            | "fixeddoor"
            | "fixeditemdoor"
            | "dungeonentrance"
            | "endlessdungeonentrance"
            | "endlessdungeonexit" => Self::Door,
            "lever" | "fixedlever" => Self::Lever,
            "chest" | "lootchest" | "fixeditemcontainer" => Self::Chest,
            "destructible" => Self::Destructible,
            // The Lua `Riftgate` wraps a `StaticTeleporter` (`LuaRiftgate::SetLocked` →
            // `StaticTeleporter::SetLocked`): every stock gate record has that class.
            "staticteleporter" | "riftgate" | "travelingriftgate" => Self::Riftgate,
            "boxtrigger" | "spheretrigger" | "areatrigger" => Self::AreaTrigger,
            "scriptentity" => Self::ScriptEntity,
            _ if c.starts_with("proxy") => Self::Proxy,
            _ if c.starts_with("monster") || c.contains("character") || c.starts_with("pet") => {
                Self::Character
            }
            _ if c.contains("shrine") => Self::Shrine,
            _ if c.starts_with("item")
                || c.starts_with("weapon")
                || c.starts_with("armor")
                || c.starts_with("oneshot") =>
            {
                Self::Item
            }
            _ => Self::Entity,
        }
    }
    pub fn is_character(self) -> bool {
        matches!(self, Self::Player | Self::Character | Self::Npc)
    }
}

/// Position + orientation (rows = local X/Y/Z axes, like the `.map` Mat3).
#[derive(Clone, Copy, PartialEq)]
pub struct Coords {
    pub origin: [f32; 3],
    pub axes: [[f32; 3]; 3],
}

impl Coords {
    pub fn at(origin: [f32; 3]) -> Self {
        Self {
            origin,
            axes: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        }
    }
}

/// The fields of an object nothing scans every frame; the rest is in [`Entities`]' dense rows.
#[derive(Clone)]
pub struct WorldObject {
    pub record: Sym,
    pub locked: bool,
    pub open: bool,
    /// Destructible broken by `:Destroy` (engine `Destructible::BreakApart`): the object stays
    /// valid and queryable; the host shows the broken mesh / despawn.
    pub broken: bool,
    /// Npc: the conversation of the record's `conversation` field, an index into [`super::Dialogs`]
    /// ([`super::Dialogs::index_of`]).
    pub conversation: Option<u32>,
    pub available_for_conversation: bool,
    /// Created by a script (vs placed in a level).
    pub scripted: bool,
}

/// What the per-frame scans read of an object, one row per object in [`Entities::hot`].
#[derive(Clone, Copy)]
pub struct Hot {
    pub id: u32,
    pub origin: [f32; 3],
    pub class: ObjClass,
    /// Placed in the world (false after `Create` until `SetCoords`).
    pub in_world: bool,
    pub alive: bool,
}

/// One object's fields, borrowed from [`Entities`]; derefs to its [`WorldObject`].
#[derive(Clone, Copy)]
pub struct ObjRef<'a> {
    pub id: u32,
    pub class: ObjClass,
    pub in_world: bool,
    pub alive: bool,
    pub origin: [f32; 3],
    axes: &'a [[f32; 3]; 3],
    cold: &'a WorldObject,
}

impl ObjRef<'_> {
    pub fn coords(&self) -> Coords {
        Coords {
            origin: self.origin,
            axes: *self.axes,
        }
    }
    pub fn hot(&self) -> Hot {
        Hot {
            id: self.id,
            origin: self.origin,
            class: self.class,
            in_world: self.in_world,
            alive: self.alive,
        }
    }
}

impl core::ops::Deref for ObjRef<'_> {
    type Target = WorldObject;
    fn deref(&self) -> &WorldObject {
        self.cold
    }
}

/// The story's objects, struct-of-arrays in ascending id order (`hot` / `axes` / `cold` run in parallel; the ids
/// are the sort key of `hot`). The trigger scan and the host's per-frame passes walk `hot` linearly; only
/// the setters below write the placement and flags, so the rows never disagree.
#[derive(Default)]
pub struct Entities {
    hot: Vec<Hot>,
    axes: Vec<[[f32; 3]; 3]>,
    cold: Vec<WorldObject>,
    /// Level a script gave `Character.Create(record, level, ...)` (absent:
    /// the host picks it).
    pub levels: SortedMap<u32, u32>,
    /// `Character.Create(record, level, origin)`'s third arg: the host clamps the level to the
    /// region's limits around it (engine `GetLevelLimits`); absent = no origin given.
    pub origins: SortedMap<u32, [f32; 3]>,
    /// `Proxy.Create(record, vec, bool)`'s vec: `Proxy::SetLimitsLocation` before load.
    pub proxy_limits: SortedMap<u32, [f32; 3]>,
    /// `Proxy.Create(record, vec, true)`: `CreateAtIgnoreBoss` (byte +1612).
    pub proxy_ignore_boss: IdSet<u32>,
    /// World coords of the story characters' mesh attach points, for `Entity:GetAttachedCoords(name)`.
    pub attach_coords: IdMap<u32, Vec<(String, Coords)>>,
    /// Characters created with `Character.Create` / `CreateNearPlayer`: they start with their Spawn
    /// animation (`Character::EnableSpawnAnimation`).
    pub spawn_animation: SortedSet<u32>,
    next_id: u32,
}

impl Entities {
    /// Ids handed out to script-created objects start high so they never
    /// collide with host ids.
    pub const SCRIPT_ID_BASE: u32 = 0x4000_0000;

    fn index(&self, id: u32) -> Option<usize> {
        self.hot.search_by_key(&id, |h| h.id).ok()
    }
    fn at(&self, i: usize) -> ObjRef<'_> {
        let h = &self.hot[i];
        ObjRef {
            id: h.id,
            class: h.class,
            in_world: h.in_world,
            alive: h.alive,
            origin: h.origin,
            axes: &self.axes[i],
            cold: &self.cold[i],
        }
    }
    pub fn get(&self, id: u32) -> Option<ObjRef<'_>> {
        self.index(id).map(|i| self.at(i))
    }
    pub fn cold(&self, id: u32) -> Option<&WorldObject> {
        self.index(id).map(|i| &self.cold[i])
    }
    pub fn cold_mut(&mut self, id: u32) -> Option<&mut WorldObject> {
        let i = self.index(id)?;
        Some(&mut self.cold[i])
    }
    pub fn hot(&self) -> &[Hot] {
        &self.hot
    }
    pub fn iter(&self) -> impl Iterator<Item = ObjRef<'_>> {
        (0..self.hot.len()).map(|i| self.at(i))
    }
    pub fn insert(
        &mut self,
        id: u32,
        class: ObjClass,
        coords: Coords,
        in_world: bool,
        obj: WorldObject,
    ) {
        let hot = Hot {
            id,
            origin: coords.origin,
            class,
            in_world,
            alive: true,
        };
        match self.hot.search_by_key(&id, |h| h.id) {
            Ok(i) => {
                self.hot[i] = hot;
                self.axes[i] = coords.axes;
                self.cold[i] = obj;
            }
            Err(i) => {
                self.hot.insert(i, hot);
                self.axes.insert(i, coords.axes);
                self.cold.insert(i, obj);
            }
        }
    }
    pub fn create(&mut self, record: Sym, class: ObjClass) -> u32 {
        if self.next_id < Self::SCRIPT_ID_BASE {
            self.next_id = Self::SCRIPT_ID_BASE;
        }
        self.next_id += 1;
        let id = self.next_id;
        let obj = WorldObject {
            record,
            locked: false,
            open: false,
            broken: false,
            conversation: None,
            available_for_conversation: true,
            scripted: true,
        };
        self.insert(id, class, Coords::at([0.0; 3]), false, obj);
        id
    }
    pub fn set_coords(&mut self, id: u32, c: Coords) {
        if let Some(i) = self.index(id) {
            self.hot[i].origin = c.origin;
            self.axes[i] = c.axes;
        }
    }
    pub fn set_origin(&mut self, id: u32, origin: [f32; 3]) {
        if let Some(i) = self.index(id) {
            self.hot[i].origin = origin;
        }
    }
    pub fn set_in_world(&mut self, id: u32, in_world: bool) {
        if let Some(i) = self.index(id) {
            self.hot[i].in_world = in_world;
        }
    }
    pub fn set_alive(&mut self, id: u32, alive: bool) {
        if let Some(i) = self.index(id) {
            self.hot[i].alive = alive;
        }
    }
    pub fn remove(&mut self, id: u32) -> Option<WorldObject> {
        self.levels.remove(&id);
        self.origins.remove(&id);
        self.proxy_limits.remove(&id);
        self.proxy_ignore_boss.remove(&id);
        self.attach_coords.remove(&id);
        self.spawn_animation.remove(&id);
        let i = self.index(id)?;
        self.hot.remove(i);
        self.axes.remove(i);
        Some(self.cold.remove(i))
    }
}

/// Facts only the host knows, published into the story so the Lua bindings
/// that query them (`Proxy:AllKilled`, `Shrine:IsRestored`) can answer.
#[derive(Default)]
pub struct HostFacts {
    /// Proxies that were run (placed in the world, not held back by
    /// `delayedRun`) and whose spawn is still pending or has a Monster
    /// alive. `LuaProxy::AllKilled` is false for exactly these (the story adds
    /// a proxy when it runs it; the host removes it once its monsters died).
    // Dense: pruned by a sweep every frame.
    pub proxies_active: DenseSet<u32>,
    /// Proxies placed in the world whose record has `delayedRun`: they run
    /// when the script calls `Run` (`Proxy::DelayedRun`); until then the host
    /// spawns no pool for them (`Story::is_present`).
    pub proxies_delayed: IdSet<u32>,
    /// Entity uids of level objects by object id (shrines).
    pub object_uids: IdMap<u32, [u32; 4]>,
    /// Uids of the devotion shrines restored on this difficulty
    /// (`StaticShrine::IsCleansed`).
    pub restored_shrines: HashSet<[u32; 4]>,
    /// Objects re-created from their level's saved state (`Entity::IsRestored`, Lua `IsReloaded`): the host
    /// adds a placed object here when its level comes back after being streamed out this session.
    pub restored_objects: IdSet<u32>,
}

/// Something the host must do (or may show). Drained with `Story::take_effects`.
#[derive(Clone, PartialEq)]
pub enum Effect {
    /// HUD notification text tag (`UI.Notify`).
    Notify(String),
    /// Centre-screen cinematic text tag (quest action 17).
    CinematicText(String),
    /// A script placed an object in the world (a proxy: it runs); the host shows `Story::entities`.
    Spawn {
        id: u32,
        record: String,
        class: ObjClass,
        coords: Coords,
    },
    SetDoor {
        id: u32,
        open: bool,
    },
    SetLocked {
        id: u32,
        locked: bool,
    },
    Kill {
        id: u32,
    },
    GiveItem {
        record: String,
        count: i32,
        /// Fourth bool: a relic is given with a rolled completion bonus (`RollCompletionBonus`).
        complete_relic: bool,
    },
    GiveRandomItem {
        table: String,
        count: u32,
    },
    GiveMoney(i64),
    GiveTribute(i64),
    GiveExperience(u32),
    GiveLevels(u32),
    GiveSkillPoints(u32),
    GiveAttributePoints(u32),
    GiveDevotion(u32),
    /// `Game.UnlockNextDifficulty` (`GameEngine::GameWon`): the game was beaten.
    UnlockNextDifficulty,
    Faction {
        faction: String,
        delta: f32,
        set: bool,
    },
    UnlockFaction(String),
    /// `Game.KillAllMonsters`: every monster hostile to the player dies.
    KillAllMonsters,
    /// `Game.NotifyNewMutators(plural)`: cinematic `tagNewMutators` / `tagNewMutator`.
    NotifyNewMutators(bool),
    /// `Game.PlayFullscreenGlow` (`GameEngine::ShowGlowEffect`).
    FullscreenGlow,
    /// `Game.RemoveEndlessShrineBuffs` / `RemoveEndlessSoulBuffs` (`GameEngine::DispelEndlessShrineBuffs` /
    /// `DispelEndlessSoulBuffs`): the host removes those buffs from the player and the pets.
    RemoveEndlessShrineBuffs,
    RemoveEndlessSoulBuffs,
    /// `Game.ResetSurvivalEvent` (autosave first).
    SurvivalAutosave,
    /// `Game.SaveSurvivalScore`: the leaderboard gets the locked score (read when the script ran, a reset may
    /// follow before the host consumes the effect).
    SaveSurvivalScore(u32),
    /// `Game.UnlockNextSurvivalDifficulty` (`CompleteSurvivalDifficulty`) below the top difficulty: the newly
    /// stored greatest difficulty, for the cinematic `tagDifficultyLevelUnlocked`.
    CompleteSurvivalDifficulty(u8),
    PlaySound {
        record: String,
        at: Option<u32>,
    },
    /// Quest action 14 (`ScriptableAction_ControllerState`): the owner
    /// character (`id`, the conversation's NPC) plays the `AnimationSet_Type`
    /// `anim` once, if its animation set has that slot.
    PlayAnimation {
        id: Option<u32>,
        anim: u32,
        /// Third arg: hold the pose past the clip's end instead of reverting.
        hold: bool,
        /// `Some(allow)`: the controller's "QuestPlayAnimation" state (`Character.PlayAnimation`), `allow` its
        /// fourth arg, `ControllerAI.allowQuestInterruptions` (the monster fights an enemy only when set);
        /// `None`: a bare animation play with no controller state (quest action 14).
        quest: Option<bool>,
    },
    /// Quest action 28 (`GameEngine::PlayVideoRequest`): `video` joins the playing queue.
    PlayVideo {
        video: String,
    },
    /// Quest action 22 (`ScriptableAction_CastSkill`): `caster` casts `skill` on the player; None does nothing.
    CastSkill {
        skill: String,
        caster: Option<u32>,
    },
    /// `Character:UseSkillAction(skill, target, bool)`: the monster uses
    /// the named skill on `target` (an object id; none known: no target).
    UseSkill {
        id: u32,
        skill: String,
        target: u32,
    },
    /// `Character:MoveAction(target, coords, bool)`: the monster walks to
    /// the target object's position (else `coords`), then idles there.
    /// `interruptible`: `AllowQuestInterruptions` (the "QuestMove" state fights enemies only when set).
    MoveAction {
        id: u32,
        target: u32,
        coords: Coords,
        interruptible: bool,
    },
    /// `Proxy:LinkPatrolPointGroup(name)`: the proxy's monsters patrol the
    /// level's named "Patrol Points" instance group.
    LinkPatrolPointGroup {
        proxy: u32,
        group: String,
    },
    /// `Character:TeleportHome()`: back to its spawn point, anger cleared.
    TeleportHome {
        id: u32,
    },
    /// `AreaTrigger:DestroyItems()`: every dropped item inside the trigger.
    DestroyItems {
        trigger: u32,
    },
    UnlockTutorial(u32),
    TeleportPlayer {
        coords: Coords,
    },
    ScriptEvent(String),
    /// Quest progress for logs / UI. `Quest2Repository::BeginQuestTask`'s start; `queued`: the task was available,
    /// so `Quest2Task::Start` ran its incentives and queued it for the reward window.
    QuestTaskStarted {
        quest: u32,
        task: u32,
        queued: bool,
    },
    /// A task in progress completed; `queued`: `Quest2Task::Complete(true)` gave the rewards and queued the task
    /// for the reward window (`Complete(false)` queues nothing).
    QuestTaskCompleted {
        quest: u32,
        task: u32,
        queued: bool,
    },
    ObjectiveSatisfied {
        quest: u32,
        task: u32,
        objective: u32,
    },
    QuestCompleted {
        quest: String,
    },
    /// `Player:TakeItem(record, count, bool)`: engine `QuestCommandTakeItem` → SP
    /// `TakeItemFromStashes`; `extra` is the forwarded bool (filter semantics traced by the host).
    TakeItem {
        record: String,
        count: i32,
        extra: bool,
    },
    /// `Character:ToggleInvincible(bool)` → `combat::Invincible` on the entity.
    SetInvincible {
        id: u32,
        on: bool,
    },
    /// `Character:ToggleSkills(bool)` → gate in the monster skill chooser.
    SetSkillsEnabled {
        id: u32,
        on: bool,
    },
    /// `Character:Move(vec)`: engine `RequestMove` — a plain, non-interruptible walk.
    Move {
        id: u32,
        coords: Coords,
    },
    /// `Character:Attack(target)`: engine `RequestAttack` — engage if factions are hostile.
    Attack {
        id: u32,
        target: u32,
    },
    /// `Character:Say(tag)`: presentational speech bubble (engine UI vcall); headless no-op.
    Say {
        id: u32,
        tag: String,
    },
    /// `Game.ScreenShake(vec, secs, amplitude)`: presentational camera shake; headless no-op.
    ScreenShake {
        at: Coords,
        ms: u32,
        amplitude: f32,
    },
    /// `Player:GiveAffixItem(record, prefix, suffix)`: item with fixed affixes, resolved at player level.
    GiveAffixItem {
        record: String,
        prefix: String,
        suffix: String,
    },
    /// `Destructible:Destroy(dir, force, bool)`: engine `BreakApart` — broken flag, object stays.
    BreakDestructible {
        id: u32,
        dir: Coords,
        force: f32,
        timed: bool,
    },
    /// `Door:SetAutoClose(bool)`: engine `FixedDoor::SetAutoClose` — close countdown while open.
    SetAutoClose {
        id: u32,
        on: bool,
    },
}
