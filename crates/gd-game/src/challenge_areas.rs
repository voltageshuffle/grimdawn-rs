//! Challenge areas: the sectors of the map's challenge layer (sector layer 13, one
//! `ChallengeArea` record each, [`gd_formats::map::sector::Challenge`]).
//!
//! The area object (`GameEngine::GetChallengeArea`, [`ChallengeAreas`]): one per layer id,
//! loaded on the first lookup that names its record, kept for the session. Load rolls the
//! mutators (`GenerateMutators`, once for `min/maxMutators` + `mutatorPakList`, once for the
//! player list): `IGenerate(min, min(max, list length))` of the shuffled list, each added as an
//! engine mutator of type 2 with the area's id. PORT: the engine's streams (`RandomUniformLocked`,
//! CRT `rand()`) are not reproducible; the port draws from `gd_game_core::rng` with the same
//! distribution.
//!
//! Who is in which area (`Character.challengeArea`, [`InChallengeArea`]):
//! - the player, every update (`Player::UpdateSelf`): the layer-13 id of its cell in its own
//!   region's level; none leaves the area;
//! - a monster once, at its spawn point (`Monster::InitialUpdate`), wherever it walks after;
//! - a pet, every update (`Pet::UpdateSelf`): it takes its area's player mutators and no area
//!   scaling. PORT: a pet's region is its owner's;
//! - containers when they roll their loot ([`challenge_area_at`]).
//!
//! What an area does:
//! - the effect pak (`ChallengeArea::ApplyVisualEffects`): the controlled player only, a
//!   non-empty `auraCharFxPakName` added on entering, removed on leaving, keyed by the record;
//! - mutators and scaling ([`AreaRules`]): the type-2 mutators with the area's id (monsters
//!   those without `affectsPlayers`, players those with it), except in the Crucible and the
//!   Shattered Realm's dungeon; monsters add the area's `difficultyAdjustment` pak;
//! - loot: monster misc drops and container drops take the area's weight maps and extra drop;
//! - the timed debuff (`ChallengeArea::ApplyDebuff`): entering applies it and sets
//!   `Player.challengeDebuffTimer` to `debuffTime` ms; at 0, still in an area, that area's is
//!   applied again. Applying needs a non-empty `skillBuffCheck` the player does not have active
//!   and a player not invincible or dead; the `debuff` lands like `Character::DebufTarget`
//!   (level 1, `debuffTime` long). PORT: the transfer has no caster (id 0); the port names the
//!   player;
//! - the HUD (`UIPlayerHud::Update`): with `shouldDisplayUI` (default true), entering a displayed
//!   area other than the last one announced shows its `nameTag` as a type-0 cinematic text
//!   ([`announce`]).
use crate::prelude::*;
use anvil_platform::collections::HashMap;

use gd_game_core::data::GameData;
use gd_game_core::levels::Levels;
use gd_game_core::player::Player;
use gd_game_core::rules::CombatRules;
use gd_game_core::visuals::BuffFx;
use gd_sim::actor::Rules;

pub const CHALLENGE_LAYER: usize = 13;

/// The challenge area a character stands in (`Character.challengeArea`): layer id and record.
#[derive(Component, Clone, Debug, PartialEq, Eq)]
pub struct InChallengeArea {
    pub id: [i32; 4],
    pub record: String,
}

/// The combat rules of a character in a challenge area, as the index of [`ChallengeAreas::rules_of`]; the profile
/// rebuilds use them instead of [`CombatRules`].
#[derive(Component, Clone, Copy)]
pub struct AreaRules(pub u32);

/// One area object: its record and the mutator paks `GenerateMutators` rolled.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    pub record: String,
    pub mutators: Vec<String>,
}

/// The session's area objects by layer id (`GameEngine.challengeAreas`).
#[derive(Resource, Default)]
pub struct ChallengeAreas {
    pub areas: HashMap<[i32; 4], Area>,
    /// The last displayed area whose name was announced (`UIPlayerHud.announcedChallengeArea`).
    pub announced: Option<[i32; 4]>,
    /// Derived rules per (area, keeps the session's mutators), the indexes [`AreaRules`] holds; a changed
    /// [`CombatRules`] rebuilds them in place ([`Self::rebase`]).
    variants: Vec<(([i32; 4], bool), Rules)>,
}

impl ChallengeAreas {
    /// `GameEngine::GetChallengeArea`: the area of `id`, made (mutators rolled) on first use.
    pub fn area(&mut self, db: &gd_formats::vfs::Database, id: [i32; 4], record: &str) -> &Area {
        self.areas.entry(id).or_insert_with(|| Area {
            record: record.to_owned(),
            mutators: roll_mutators(db, record),
        })
    }

    /// The [`AreaRules`] index of a character in area `id`; `keep`: the session's mutators stay.
    pub fn rules(
        &mut self,
        db: &gd_formats::vfs::Database,
        base: &Rules,
        id: [i32; 4],
        keep: bool,
    ) -> Option<AreaRules> {
        if let Some(i) = self.variants.iter().position(|v| v.0 == (id, keep)) {
            return Some(AreaRules(i as u32));
        }
        let rules = self.derive(db, base, id, keep)?;
        self.variants.push(((id, keep), rules));
        Some(AreaRules(self.variants.len() as u32 - 1))
    }

    /// The rules of `area`.
    pub fn rules_of(&self, area: AreaRules) -> &Rules {
        &self.variants[area.0 as usize].1
    }

    /// `base` changed: every variant is derived from it again, keeping its index.
    fn rebase(&mut self, db: &gd_formats::vfs::Database, base: &Rules) {
        for i in 0..self.variants.len() {
            let (id, keep) = self.variants[i].0;
            if let Some(r) = self.derive(db, base, id, keep) {
                self.variants[i].1 = r;
            }
        }
    }

    fn derive(
        &self,
        db: &gd_formats::vfs::Database,
        base: &Rules,
        id: [i32; 4],
        keep: bool,
    ) -> Option<Rules> {
        let area = self.areas.get(&id)?;
        let adjustment = db
            .get(&area.record)
            .and_then(|r| r.str("difficultyAdjustment"));
        Some(base.with_challenge_area(db, adjustment, (!keep).then_some(&area.mutators[..])))
    }
}

/// `ChallengeArea::GenerateMutators` for both lists of `record`.
fn roll_mutators(db: &gd_formats::vfs::Database, record: &str) -> Vec<String> {
    let Some(rec) = db.get(record) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (min, max, list) in [
        ("minMutators", "maxMutators", "mutatorPakList"),
        (
            "minPlayerMutators",
            "maxPlayerMutators",
            "playerMutatorPakList",
        ),
    ] {
        let mut paks: Vec<String> = rec
            .strs(list)
            .iter()
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect();
        let lo = rec.i32(min).unwrap_or(0).max(0) as usize;
        let hi = (rec.i32(max).unwrap_or(0).max(0) as usize).min(paks.len());
        let n = if lo >= hi {
            hi.min(lo)
        } else {
            gd_game_core::rng::usize(lo..=hi)
        };
        gd_game_core::rng::shuffle(&mut paks);
        out.extend(paks.into_iter().take(n));
    }
    out
}

/// `Player.challengeDebuffTimer`, ms.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct DebuffTimer(pub i32);

pub struct ChallengeAreasPlugin;

impl Plugin for ChallengeAreasPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<ChallengeAreas>().add_systems(
            Update,
            (
                track_challenge_area,
                monster_challenge_area,
                pet_challenge_area,
                area_rules,
                pet_profiles,
            )
                .chain()
                .run_if(resource_exists::<Levels>)
                .run_if(resource_exists::<GameData>)
                .run_if(resource_exists::<CombatRules>)
                .before(gd_game_core::player::PlayerSet),
        );
    }
}

/// The challenge area at `pos`: the layer-13 entry of the cell in `region`'s level (else any
/// loaded level covering `pos`). An entry with an empty record is no area.
pub fn challenge_area_at(
    levels: &Levels,
    region: Option<usize>,
    pos: Vec3,
) -> Option<([i32; 4], &str)> {
    let guid = match region.filter(|r| *r != usize::MAX) {
        Some(r) => levels.sector_guid_in(r, pos, CHALLENGE_LAYER)?,
        None => levels.sector_guid(pos, CHALLENGE_LAYER)?,
    };
    levels
        .challenges
        .iter()
        .find(|c| c.base.ints == guid)
        .filter(|c| !c.record.is_empty())
        .map(|c| (guid, c.record.as_str()))
}

/// Whether the session's own mutators win over an area's at `region`: the Crucible, or the
/// Shattered Realm's dungeon.
fn keeps_mutators(rt: Option<&gd_game_core::story::StoryRuntime>, region: Option<usize>) -> bool {
    let Some(rt) = rt else { return false };
    let s = &rt.story;
    s.game.survival_mode || region.is_some_and(|r| s.endless.in_dungeon(r, false))
}

/// `Player::UpdateSelf`'s challenge-area step: the area, its effect pak, the debuff timer and
/// the name announcement.
#[allow(clippy::too_many_arguments)] // the engine system params
#[inline(never)]
fn track_challenge_area(
    mut commands: Commands,
    data: Res<GameData>,
    levels: Res<Levels>,
    time: Res<Time>,
    mut carry: Local<f32>,
    mut areas: ResMut<ChallengeAreas>,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    mut players: Query<
        (
            Entity,
            &Transform,
            Option<&InChallengeArea>,
            Option<&mut DebuffTimer>,
            DebuffTarget,
        ),
        With<Player>,
    >,
    fx: Query<(Entity, &BuffFx)>,
    mut cinematic: MessageWriter<gd_game_core::story::CinematicText>,
) {
    let region = gd_game_core::riftgates::player_region(rt.as_deref());
    let dt_ms = gd_game_core::session::frame_ms(&mut carry, &time);
    for (player, tf, cur, timer, mut target) in &mut players {
        let now = challenge_area_at(&levels, region, tf.translation);
        let mut left = timer.as_ref().map_or(0, |t| t.0);
        // The timer runs first, with the area of the last update.
        if left > 0 {
            left -= dt_ms;
            if left <= 0
                && let Some(cur) = cur
            {
                let area = areas.area(data.db, cur.id, &cur.record).clone();
                apply_debuff(
                    &mut commands,
                    &data,
                    player,
                    tf.translation,
                    &area,
                    &mut target,
                );
                left = debuff_ms(&data, &area.record);
            }
        }
        let changed = now.map(|n| n.0) != cur.map(|c| c.id);
        if changed {
            if let Some(old) = cur {
                let old = Sym::get(&old.record);
                for (e, b) in &fx {
                    if b.owner == player && Some(b.skill) == old {
                        commands.entity(e).try_despawn();
                    }
                }
            }
            match now {
                Some((id, record)) => {
                    debug!("challenge area: {record}");
                    let area = areas.area(data.db, id, record).clone();
                    commands.entity(player).try_put(InChallengeArea {
                        id,
                        record: record.to_owned(),
                    });
                    let rec = data.db.get(record);
                    let pak = rec
                        .as_ref()
                        .and_then(|r| r.str("auraCharFxPakName"))
                        .filter(|p| !p.is_empty());
                    if let Some(pak) = pak {
                        crate::casting::attach_buff_fx(
                            &mut commands,
                            &data,
                            Sym::new(pak),
                            player,
                            Sym::new(record),
                            false,
                        );
                    }
                    apply_debuff(
                        &mut commands,
                        &data,
                        player,
                        tf.translation,
                        &area,
                        &mut target,
                    );
                    left = debuff_ms(&data, record);
                }
                None => {
                    commands.entity(player).try_strip::<InChallengeArea>();
                }
            }
        }
        match timer {
            Some(mut t) if t.0 != left => t.0 = left,
            Some(_) => {}
            None if left != 0 => {
                commands.entity(player).try_put(DebuffTimer(left));
            }
            None => {}
        }
        if let Some((id, record)) = now
            && let Some(tag) = announce(&data, &mut areas, id, record)
        {
            cinematic.write(gd_game_core::story::CinematicText::plain(tag, 0));
        }
    }
}

/// `ChallengeArea::GetDisplayUI`: `shouldDisplayUI`, default true.
pub fn displays_ui(data: &GameData, record: &str) -> bool {
    data.db
        .get(record)
        .is_none_or(|r| r.f32("shouldDisplayUI").is_none_or(|v| v != 0.0))
}

/// `UIPlayerHud::Update`'s announcement: a displayed area other than the last announced one
/// becomes the last and its `nameTag` is returned.
pub fn announce(
    data: &GameData,
    areas: &mut ChallengeAreas,
    id: [i32; 4],
    record: &str,
) -> Option<String> {
    if !displays_ui(data, record) || areas.announced == Some(id) {
        return None;
    }
    areas.announced = Some(id);
    data.db
        .get(record)
        .and_then(|r| r.str("nameTag").map(str::to_owned))
}

fn debuff_ms(data: &GameData, record: &str) -> i32 {
    data.db
        .get(record)
        .and_then(|r| r.f32("debuffTime"))
        .map_or(0, |s| (s * 1000.0) as i32)
}

type DebuffTarget = (
    Option<&'static mut gd_game_core::skill_buffs::ReceivedBuffs>,
    Option<&'static gd_game_core::player::Loadout>,
    Has<gd_game_core::combat::Dead>,
    Has<crate::combat::Invincible>,
);

/// `Character::IsSkillBuffActive`. PORT: the port keeps the buffs in two places, the timed self
/// buffs and the received buffs.
fn buff_active(
    data: &GameData,
    buff: Sym,
    received: Option<&gd_game_core::skill_buffs::ReceivedBuffs>,
    loadout: Option<&gd_game_core::player::Loadout>,
) -> bool {
    let is = |s: Sym| {
        s == buff
            || data
                .db
                .get_sym(s)
                .and_then(gd_sim::skills::profile_name)
                .is_some_and(|p| p.eq_ignore_ascii_case(buff.as_str()))
    };
    received.is_some_and(|r| r.has(buff))
        || loadout.is_some_and(|l| l.buffs.list.iter().any(|b| is(b.0)))
}

/// `ChallengeArea::ApplyDebuff(player, true)`.
fn apply_debuff(
    commands: &mut Commands,
    data: &GameData,
    player: Entity,
    at: Vec3,
    area: &Area,
    target: &mut anvil_ecs::query::QueryItem<'_, DebuffTarget>,
) {
    let Some(rec) = data.db.get(&area.record) else {
        return;
    };
    let check = rec.str("skillBuffCheck").unwrap_or("");
    let debuff = rec.str("debuff").unwrap_or("");
    let (received, loadout, dead, invincible) = target;
    if check.is_empty()
        || debuff.is_empty()
        || *dead
        || *invincible
        || buff_active(data, Sym::new(check), received.as_deref(), *loadout)
    {
        return;
    }
    let secs = debuff_ms(data, &area.record) as f32 / 1000.0;
    let b = gd_game_core::skill_buffs::ReceivedBuff::new(
        data.db,
        Sym::new(debuff),
        Sym::new(debuff),
        0,
        player,
        &[],
        secs,
    );
    let put = match received {
        Some(l) => {
            let put = l.land(b.clone(), |_| true);
            if l.take_changed() {
                commands
                    .entity(player)
                    .try_put(gd_game_core::player::ProfileDirty);
            }
            put
        }
        None => {
            let mut l = gd_game_core::skill_buffs::ReceivedBuffs::default();
            let put = l.land(b.clone(), |_| true);
            commands
                .entity(player)
                .try_insert((l, gd_game_core::player::ProfileDirty));
            put
        }
    };
    if put.created() {
        crate::skill_buffs::on_created(commands, data, &b, player, at, put);
    }
}

/// `Monster::InitialUpdate`'s challenge-area step: the area of the spawn point in the monster's
/// own region's level.
fn monster_challenge_area(
    mut commands: Commands,
    data: Res<GameData>,
    levels: Res<Levels>,
    mut areas: ResMut<ChallengeAreas>,
    monsters: Query<
        (Entity, &gd_game_core::monsters::Monster, &Transform),
        Added<gd_game_core::monsters::Monster>,
    >,
) {
    for (e, m, tf) in &monsters {
        let Some((id, record)) = challenge_area_at(&levels, Some(m.slot.0), tf.translation) else {
            continue;
        };
        areas.area(data.db, id, record);
        commands.entity(e).try_put(InChallengeArea {
            id,
            record: record.to_owned(),
        });
    }
}

/// `Pet::UpdateSelf`'s challenge-area step.
fn pet_challenge_area(
    mut commands: Commands,
    data: Res<GameData>,
    levels: Res<Levels>,
    mut areas: ResMut<ChallengeAreas>,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    pets: Query<(Entity, &Transform, Option<&InChallengeArea>), With<crate::pets::Pet>>,
) {
    let region = gd_game_core::riftgates::player_region(rt.as_deref());
    for (e, tf, cur) in &pets {
        let now = challenge_area_at(&levels, region, tf.translation);
        if now.map(|n| n.0) == cur.map(|c| c.id) {
            continue;
        }
        match now {
            Some((id, record)) => {
                areas.area(data.db, id, record);
                commands.entity(e).try_put(InChallengeArea {
                    id,
                    record: record.to_owned(),
                });
            }
            None => {
                commands.entity(e).try_strip::<InChallengeArea>();
            }
        }
    }
}

/// A pet's [`AreaRules`] came, changed or went: its profile is rebuilt.
fn pet_profiles(
    mut changed: Query<&mut crate::pets::Pet, Changed<AreaRules>>,
    mut gone: RemovedComponents<AreaRules>,
    mut pets: Query<&mut crate::pets::Pet, Without<AreaRules>>,
) {
    for mut p in &mut changed {
        p.mark_profile_dirty();
    }
    for e in gone.read() {
        if let Ok(mut p) = pets.get_mut(e) {
            p.mark_profile_dirty();
        }
    }
}

/// Keeps [`AreaRules`] (and the profile) in step with [`InChallengeArea`] and [`CombatRules`].
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // the engine system params
fn area_rules(
    mut commands: Commands,
    data: Res<GameData>,
    rules: Res<CombatRules>,
    mut areas: ResMut<ChallengeAreas>,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    mut q: Query<(
        Entity,
        Ref<InChallengeArea>,
        Option<&gd_game_core::monsters::Monster>,
        Option<&mut crate::monster_skills::MonsterSkills>,
        Has<Player>,
        Has<AreaRules>,
    )>,
    mut gone: RemovedComponents<InChallengeArea>,
    mut left: Query<
        (
            Has<Player>,
            Option<&mut crate::monster_skills::MonsterSkills>,
        ),
        Without<InChallengeArea>,
    >,
) {
    if rules.is_changed() {
        areas.rebase(data.db, &rules.0);
    }
    let player_region = gd_game_core::riftgates::player_region(rt.as_deref());
    for (e, area, monster, ms, is_player, has_rules) in &mut q {
        if !(area.is_changed() || rules.is_changed() || !has_rules) {
            continue;
        }
        // A monster's skills (and profile rebuild) start a frame after it spawns: wait.
        if monster.is_some() && ms.is_none() {
            continue;
        }
        let region = monster.map(|m| m.slot.0).or(player_region);
        let keep = keeps_mutators(rt.as_deref(), region);
        areas.area(data.db, area.id, &area.record);
        let Some(r) = areas.rules(data.db, &rules.0, area.id, keep) else {
            continue;
        };
        commands.entity(e).try_put(r);
        if is_player {
            commands
                .entity(e)
                .try_put(gd_game_core::player::ProfileDirty);
        }
        if let Some(mut ms) = ms {
            ms.mark_profile_dirty();
        }
    }
    for e in gone.read() {
        let Ok((is_player, ms)) = left.get_mut(e) else {
            continue;
        };
        commands.entity(e).try_strip::<AreaRules>();
        if is_player {
            commands
                .entity(e)
                .try_put(gd_game_core::player::ProfileDirty);
        }
        if let Some(mut ms) = ms {
            ms.mark_profile_dirty();
        }
    }
}
