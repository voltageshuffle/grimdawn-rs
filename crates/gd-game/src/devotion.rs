//! Devotion: points, devotion shrines and celestial powers (rules in `gd_sim::devotion`).
//!
//! * Points: the bio's `devotion_points` (unspent) / `total_devotion`; the story's `GiveDevotion` and restored
//!   shrines grant them, capped by `maxDevotionPoints`.
//! * Shrines (`StaticShrine`): one with `<difficulty>Disabled` does not exist on that difficulty. Using a restored
//!   one only says so (`Player::IsShrineUIDKnown`); otherwise it opens the shrine window ([`ShrineWindow`]). A
//!   shrine with a `<difficulty>MonsterSpawn` proxy starts its fight when the window is accepted and is restored
//!   when every monster of it is dead (`RunProxy` / `AllKilled`); one with offerings (`<difficulty>Offering1..3`,
//!   one item each) takes them. Restoring gives `devotionPoints`, `<difficulty>XPReward` and the
//!   `<difficulty>LootTable` drops (`HandleShrineReward`), adds the uid to the restored and discovered lists (save
//!   block 17) and switches to the restored animation and effect.
//! * Celestial powers: a taken power (a star skill whose profile record has `templateAutoCast`) is bound to a skill
//!   (save: the bound skill's `autocast_skill` / `autocast_controller`) and gains the experience the player
//!   receives after its bonus % (`SkillManager::AddExperience`: the power's `devotionParent`, set when it is bound
//!   (`SkillManager::ReadProperties`), must be a skill with a level, and the profile needs more than one
//!   `skillExperienceLevels` entry; an unbound power gains none).
//!
//! A shrine counts as discovered within 50 m of the player (`StaticShrine::UpdateSelf`, not `bindRadius`; there it also
//! unlocks tutorial page [`SHRINE_TUTORIAL`]); a
//! `<difficulty>Locked` shrine stays locked until a quest script calls `shrine:SetLocked(false)`
//! ([`story_devotion`]); the XP reward goes through `Character::ReceiveExperience` (source 2, as quest XP); the
//! loot is thrown one item at a time from the shrine's drop point (`StaticShrine::GetLootDropCoords`).
//!
//! Shrine window:
//! * Using an unrestored shrine sends `EngageShrineRequest`: a locked shrine answers `tagShrineLocked`, one
//!   restored for this player `tagShrineHostActivated`, one in use `tagShrineBusy`; otherwise game event 60 opens
//!   one of two windows (`records/ui/shrine/shrine_table.dbr`): the "Ruined Shrine" offering window or, for a
//!   shrine with a proxy, the "Desecrated Shrine" window (`tagShrineConfirmProxy`, button `tagShrineButton02`),
//!   whose button runs the proxy (`ShrineProxyWindow::OnButtonPress`).
//! * The offering window (`ShrineWindow::Update`) counts each offering with `Player::GetItemCountInStashes` (bags,
//!   material storage, private stash, transfer stash), less the earlier slots asking for the same item; a slot is
//!   filled when one is left ([`offering_slots`]). "Offer" is enabled only when every slot is filled; its press
//!   (`CleanseShrineConfigCmd`) takes one of each offering in the same order (`TakeOfferings`), then
//!   `StaticShrine::CleanseShrine` rewards the players within `bindRadius` and restores it.
//! * Cancel and the close button only hide the window; it also closes when the player is farther than the shrine's
//!   `uiCloseDistance` (3D). Nothing is taken until "Offer".
//! * Saving (`ShrineWindow::OnShow`): showing the offering window disables saving; hiding it re-enables it and
//!   autosaves. Here [`save_disabled`] holds the timed autosave back while it is open and [`shrine_autosave`]
//!   sends a `SaveRequest` when it closes. PORT: the proxy window's show handler was not decompiled, so it neither
//!   blocks nor triggers saves; F5, the menu's save and the quit save are not blocked. The `bindRadius` check is
//!   left out: the window's player is always within it (`uiCloseDistance` 7 m vs `bindRadius` 80 m on stock
//!   shrines).
use crate::movement::MovePath;
use crate::nav::Nav;
use crate::prelude::*;
use gd_formats::map::{Uid, uid_bytes, uid_words};
use gd_game_core::data::GameData;
use gd_game_core::player::{Loadout, Player, ProfileDirty};
use gd_rules::Rng;
use gd_sim::devotion::Devotions;

/// A celestial power bound to a skill.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    /// The skill that triggers it (`DEFAULT_ATTACK` for the plain attack).
    pub skill: Sym,
    pub power: Sym,
    pub controller: String,
    /// The item skill instance bound; none for a learned skill or the plain attack. Two item skills of one record
    /// keep their own powers.
    pub item: Option<gd_game_core::player::ItemSkillSource>,
}

#[derive(Resource)]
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

impl DevotionState {
    /// Grants points (capped at the rules' `max_devotion_points`); returns how many were added.
    pub fn grant(&mut self, n: u32, rules: &gd_game_core::rules::CombatRules) -> u32 {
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
        item: Option<gd_game_core::player::ItemSkillSource>,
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

/// A shrine record's per-difficulty fields (normal, epic, legendary): `<difficulty>Disabled`, `Offering1..3`,
/// `MonsterSpawn`, `XPReward`, `LootTable`, `Locked`.
const SHRINE_KEYS: [[&str; 8]; 3] = [
    [
        "normalDisabled",
        "normalOffering1",
        "normalOffering2",
        "normalOffering3",
        "normalMonsterSpawn",
        "normalXPReward",
        "normalLootTable",
        "normalLocked",
    ],
    [
        "epicDisabled",
        "epicOffering1",
        "epicOffering2",
        "epicOffering3",
        "epicMonsterSpawn",
        "epicXPReward",
        "epicLootTable",
        "epicLocked",
    ],
    [
        "legendaryDisabled",
        "legendaryOffering1",
        "legendaryOffering2",
        "legendaryOffering3",
        "legendaryMonsterSpawn",
        "legendaryXPReward",
        "legendaryLootTable",
        "legendaryLocked",
    ],
];

pub struct DevotionRequestsPlugin;

impl Plugin for DevotionRequestsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<TakeStar>()
            .add_message::<RemoveStar>()
            .add_message::<BindPower>()
            .add_message::<UndoDevotion>()
            .add_message::<CommitDevotionUndo>()
            .init_default::<DevotionUndo>()
            .add_systems(
                Update,
                devotion_point_requests
                    .in_set(crate::points::PlayerRequests)
                    .run_if(resource_exists::<DevotionState>),
            );
    }
}

/// Spend a devotion point on star `star` of `constellation` (refused in the reclaim mode).
#[derive(Message, Clone, Copy, Debug)]
pub struct TakeStar {
    pub constellation: usize,
    pub star: usize,
}

/// Refund star `star` of `constellation` (costs gold and aether, [`reclaim_cost`]); only in the reclaim mode.
#[derive(Message, Clone, Copy, Debug)]
pub struct RemoveStar {
    pub constellation: usize,
    pub star: usize,
}

/// Bind the taken celestial power `power` to the skill `skill` (`None`: unbind it).
#[derive(Message, Clone, Debug)]
pub struct BindPower {
    pub power: Sym,
    pub skill: Option<Sym>,
    /// The item skill instance picked (the skill-select list's row); none for a learned skill, and for a hot slot
    /// key, whose slot names a skill only: then an unlearned skill's first worn, else cached, instance.
    pub item: Option<gd_game_core::player::ItemSkillSource>,
}

/// Undo every star taken or refunded since the devotion window opened.
#[derive(Message, Clone, Copy, Debug)]
pub struct UndoDevotion;

/// The devotion window was hidden: the changes stay.
#[derive(Message, Clone, Copy, Debug)]
pub struct CommitDevotionUndo;

/// One change made in the open devotion window.
#[derive(Clone, Debug)]
pub enum DevotionStep {
    Taken(Sym),
    /// A refunded star with what the refund cost (gold, aether) and the
    /// power's level / experience and bindings it dropped.
    Removed {
        skill: Sym,
        cost: (u64, u32),
        power: Option<(u32, u32)>,
        bindings: Vec<Binding>,
    },
}

/// Changes made in the open devotion window, in order.
///
/// `DevotionWindow`: the undo button is enabled while any star has clicks (`canUndo`). Undo walks every clicked
/// star: in reclaim mode it re-takes the skill and spends the points, else it removes the skill and returns the
/// points; then `SkillManager::UseDevotionReclamationPoints(-removals)` refunds the removals' gold and aether
/// (`RefundDevotionReclamation`). All-or-nothing. Hiding the pane makes the changes final.
/// PORT: the engine keeps unordered per-star counts; here every click is a step undone newest first (same result
/// for one mode). A refunded power's experience and bindings are restored; aether crystals return to the material
/// storage, or to the bags while it is blocked, and with no room there the undo is refused (error sound).
#[derive(Resource, Default, Debug, Clone)]
pub struct DevotionUndo(pub Vec<DevotionStep>);

impl DevotionUndo {
    /// Whether the window's undo button is enabled.
    pub fn available(&self) -> bool {
        !self.0.is_empty()
    }
}

/// Gold and aether for refunding one devotion point after `reclaimed`
/// refunds (`GetCurrentDevotionReclamationCost`: the cost of the first tier
/// band `[tiers[i], tiers[i + 1])` holding the count, else the last).
pub fn reclaim_cost(db: &gd_formats::vfs::Database, reclaimed: u32) -> (u64, u32) {
    let Some(rec) = db.get(gd_sim::reclamation::PLAYER_RECORD) else {
        return (0, 0);
    };
    let tiers = rec.f32s("devotionReclamationPointTiers");
    let costs = rec.f32s("devotionReclamationPointCosts");
    let c = reclaimed as f32;
    let i = tiers
        .windows(2)
        .position(|w| c >= w[0] && c < w[1])
        .unwrap_or(tiers.len().saturating_sub(1));
    let gold = costs.get(i).copied().unwrap_or(0.0).max(0.0) as u64;
    (
        gold,
        rec.i32("devotionReclamationAetherCost").unwrap_or(0).max(0) as u32,
    )
}

/// The aether crystals the player holds in the bags, the stashes and the material storage
/// (`Player::GetCurrentAether`).
pub fn aether_held(
    data: &GameData,
    inv: &gd_game_core::inventory::Inventory,
    stash: &gd_game_core::stash::Stash,
) -> u32 {
    gd_game_core::stash::count(data.engine().aether_crystal.as_slice(), inv, stash)
}

/// The star requests, then the devotion undo.
#[inline(never)]
fn devotion_point_requests(
    mut s: ParamSet<(
        (
            Commands,
            MessageReader<TakeStar>,
            MessageReader<RemoveStar>,
            MessageReader<BindPower>,
            ResMut<DevotionState>,
            Query<(Entity, &mut Loadout), With<Player>>,
            Res<GameData>,
            Option<ResMut<gd_game_core::inventory::Inventory>>,
            Option<ResMut<gd_game_core::stash::Stash>>,
            Option<ResMut<gd_game_core::progress::PlayerProgress>>,
            ResMut<DevotionUndo>,
            Option<Res<crate::reclamation::SkillReclamation>>,
        ),
        (
            Commands,
            MessageReader<UndoDevotion>,
            MessageReader<CommitDevotionUndo>,
            ResMut<DevotionUndo>,
            ResMut<DevotionState>,
            Query<(Entity, &mut Loadout), With<Player>>,
            (
                Option<ResMut<gd_game_core::stash::Stash>>,
                Option<ResMut<gd_game_core::inventory::Inventory>>,
            ),
            Option<ResMut<gd_game_core::progress::PlayerProgress>>,
            Res<GameData>,
            (
                Res<gd_game_core::stash::SharedFiles>,
                Res<gd_game_core::session::Choice>,
                Res<gd_game_core::session::SaveDir>,
                MessageWriter<gd_game_core::stash::QuickActionError>,
            ),
        ),
    )>,
) {
    let (a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11) = s.p0();
    devotion_requests(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11);
    let (a0, a1, a2, a3, a4, a5, a6, a7, a8, a9) = s.p1();
    undo_devotion(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9);
}

/// Applies the devotion window's requests: taking a star, refunding one, binding a power.
///
/// `DevotionWindow::OnStarClick`: opened plainly, a left click takes a star; opened by a spirit guide (reclaim
/// mode) it refunds a taken one (`UseDevotionReclamationPoints(1)`, the point back, a power's binding dropped). So a
/// [`TakeStar`] is refused in the mode and a [`RemoveStar`] outside it.
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn devotion_requests(
    mut commands: Commands,
    mut take: MessageReader<TakeStar>,
    mut remove: MessageReader<RemoveStar>,
    mut bind: MessageReader<BindPower>,
    mut state: ResMut<DevotionState>,
    mut players: Query<(Entity, &mut Loadout), With<Player>>,
    data: Res<GameData>,
    mut inv: Option<ResMut<gd_game_core::inventory::Inventory>>,
    mut stash: Option<ResMut<gd_game_core::stash::Stash>>,
    mut progress: Option<ResMut<gd_game_core::progress::PlayerProgress>>,
    mut undo: ResMut<DevotionUndo>,
    reclaim: Option<Res<crate::reclamation::SkillReclamation>>,
) {
    let reclaiming = reclaim.is_some_and(|r| r.devotion_mode());
    let Some((player, mut loadout)) = players.single_mut() else {
        take.clear();
        remove.clear();
        bind.clear();
        return;
    };
    for b in bind.read() {
        match b.skill {
            Some(skill) => {
                let item = b.item.clone().or_else(|| {
                    (skill != gd_game_core::casting::default_attack()
                        && loadout.skills.level(skill) == 0)
                        .then(|| loadout.item_skill_source(skill))
                        .flatten()
                });
                if loadout.skills.level(b.power) > 0 && state.bind(data.db, b.power, skill, item) {
                    info!("devotion: {} bound to {skill}", b.power);
                }
            }
            None => state.unbind(b.power),
        }
    }
    let mut book_changed = false;
    for t in take.read() {
        let Some(star) = state
            .data
            .list
            .get(t.constellation)
            .and_then(|c| c.stars.get(t.star))
        else {
            continue;
        };
        let skill = star.skill;
        if reclaiming {
            info!("devotion: cannot take {skill} in the reclaim mode");
            continue;
        }
        let taken = |n: Sym| loadout.skills.level(n) > 0;
        if let Some(why) = state
            .data
            .cannot_take(t.constellation, t.star, &taken, state.points)
        {
            info!("devotion: cannot take {skill}: {why}");
            continue;
        }
        loadout.skills.skills.push((skill, 1));
        book_changed = true;
        state.points -= 1;
        undo.0.push(DevotionStep::Taken(skill));
        state.powers.entry(skill).or_insert((1, 0));
        state.version += 1;
        info!("devotion: took {skill} ({} points left)", state.points);
        commands.entity(player).put(ProfileDirty);
    }
    for r in remove.read() {
        let Some(star) = state
            .data
            .list
            .get(r.constellation)
            .and_then(|c| c.stars.get(r.star))
        else {
            continue;
        };
        let skill = star.skill;
        if !reclaiming {
            info!("devotion: cannot remove {skill} outside the reclaim mode (a spirit guide)");
            continue;
        }
        let taken = |n: Sym| loadout.skills.level(n) > 0;
        if let Some(why) = state.data.cannot_remove(r.constellation, r.star, &taken) {
            info!("devotion: cannot remove {skill}: {why}");
            continue;
        }
        let (Some(inv), Some(stash), Some(progress)) = (
            inv.as_deref_mut(),
            stash.as_deref_mut(),
            progress.as_deref_mut(),
        ) else {
            continue;
        };
        let (gold, aether) = reclaim_cost(data.db, state.reclaimed);
        if progress.gold < gold || (aether > 0 && aether_held(&data, inv, stash) < aether) {
            info!("devotion: cannot remove {skill}: refund costs {gold} gold and {aether} aether");
            continue;
        }
        progress.gold -= gold;
        if aether > 0 {
            gd_game_core::stash::take(data.engine().aether_crystal.as_slice(), aether, inv, stash);
        }
        state.reclaimed += 1;
        loadout.skills.skills.retain(|(n, _)| *n != skill);
        book_changed = true;
        state.points += 1;
        let bindings = state
            .bindings
            .iter()
            .filter(|b| b.power == skill)
            .cloned()
            .collect();
        undo.0.push(DevotionStep::Removed {
            skill,
            cost: (gold, aether),
            power: state.powers.remove(&skill),
            bindings,
        });
        state.unbind(skill);
        info!("devotion: removed {skill} ({} points left)", state.points);
        commands.entity(player).put(ProfileDirty);
    }
    if book_changed {
        loadout.skills.touched();
    }
}

/// The window's undo or its close.
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn undo_devotion(
    mut commands: Commands,
    mut undos: MessageReader<UndoDevotion>,
    mut commits: MessageReader<CommitDevotionUndo>,
    mut undo: ResMut<DevotionUndo>,
    mut state: ResMut<DevotionState>,
    mut players: Query<(Entity, &mut Loadout), With<Player>>,
    (mut stash, mut inv): (
        Option<ResMut<gd_game_core::stash::Stash>>,
        Option<ResMut<gd_game_core::inventory::Inventory>>,
    ),
    mut progress: Option<ResMut<gd_game_core::progress::PlayerProgress>>,
    data: Res<GameData>,
    (shared, choice, save_dir, mut error): (
        Res<gd_game_core::stash::SharedFiles>,
        Res<gd_game_core::session::Choice>,
        Res<gd_game_core::session::SaveDir>,
        MessageWriter<gd_game_core::stash::QuickActionError>,
    ),
) {
    let undone = undos.read().count() > 0;
    let committed = commits.read().count() > 0;
    if undone
        && !undo.0.is_empty()
        && let Some((player, mut loadout)) = players.single_mut()
    {
        let engine = data.engine();
        let crystal = engine.aether_crystal;
        // The material storage takes the crystals back only while the save writes it; else the bags, or the undo
        // is refused.
        let mut to_storage = true;
        let aether: u32 = undo
            .0
            .iter()
            .map(|s| match s {
                DevotionStep::Removed {
                    cost: (_, aether), ..
                } => *aether,
                DevotionStep::Taken(_) => 0,
            })
            .sum();
        if aether > 0
            && let Some(c) = crystal
            && !shared.accepts(&choice, &save_dir, gd_formats::save::Shared::Reagents)
        {
            to_storage = false;
            let item = gd_formats::save::item::Item {
                base_name: c.into(),
                seed: gd_game_core::rng::u32(1..0x7FFF_FFFF),
                stack_count: aether,
                ..Default::default()
            };
            if !inv.as_deref_mut().is_some_and(|i| i.add_to_bags(item)) {
                info!("devotion: no room in the bags for the refunded aether; undo refused");
                error.write(gd_game_core::stash::QuickActionError { notify: false });
                return;
            }
        }
        for step in undo.0.drain(..).rev() {
            match step {
                DevotionStep::Taken(skill) => {
                    loadout.skills.skills.retain(|(n, _)| *n != skill);
                    state.powers.remove(&skill);
                    state.unbind(skill);
                    state.points += 1;
                }
                DevotionStep::Removed {
                    skill,
                    cost: (gold, aether),
                    power,
                    bindings,
                } => {
                    loadout.skills.skills.push((skill, 1));
                    state.powers.insert(skill, power.unwrap_or((1, 0)));
                    state.bindings.extend(bindings);
                    state.points = state.points.saturating_sub(1);
                    state.reclaimed = state.reclaimed.saturating_sub(1);
                    if let Some(p) = progress.as_deref_mut() {
                        crate::loot::add_gold(&mut p.gold, gold as i64);
                    }
                    if aether > 0
                        && to_storage
                        && let (Some(st), Some(c)) = (stash.as_deref_mut(), crystal)
                    {
                        gd_game_core::stash::store_material(&mut st.materials, c, aether);
                    }
                }
            }
        }
        loadout.skills.touched();
        state.version += 1;
        commands.entity(player).put(ProfileDirty);
    } else if committed {
        undo.0.clear();
    }
}

/// What the shrine window's requests need: the devotion state and the bags (the offerings).
fn shrine_window_inputs(
    state: Option<Res<DevotionState>>,
    inv: Option<Res<gd_game_core::inventory::Inventory>>,
) -> bool {
    state.is_some() && inv.is_some()
}

pub struct DevotionPlugin;

impl Plugin for DevotionPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<ShrineWindow>()
            .add_message::<ShrineLock>()
            .add_message::<ShrineRequest>()
            .add_message::<ShrineCleansed>()
            .add_systems(
                Update,
                (
                    init_devotion.run_if(resource_exists::<gd_game_core::rules::CombatRules>),
                    story_devotion.run_if(resource_exists::<gd_game_core::rules::CombatRules>),
                    power_experience
                        .run_if(resource_exists::<gd_game_core::progress::PlayerProgress>)
                        .run_if(resource_exists::<DevotionState>),
                    discover_shrines.run_if(resource_exists::<DevotionState>),
                    use_shrine.run_if(resource_exists::<DevotionState>),
                    shrine_requests.run_if(shrine_window_inputs),
                    shrine_autosave,
                    shrine_fights.run_if(resource_exists::<DevotionState>),
                )
                    .chain()
                    .after(gd_game_core::player::PlayerSet),
            );
    }
}

/// The open shrine window: the shrine and whether it is the proxy ("Desecrated Shrine") window. `version` changes
/// whenever it opens or closes.
#[derive(Resource, Default)]
pub struct ShrineWindow {
    pub shrine: Option<Entity>,
    pub proxy: bool,
    pub version: u64,
}

impl ShrineWindow {
    fn set(&mut self, shrine: Option<Entity>, proxy: bool) {
        self.shrine = shrine;
        self.proxy = proxy;
        self.version += 1;
    }
}

/// Whether the offering window is open, which disables saving.
pub fn save_disabled(window: &ShrineWindow) -> bool {
    window.shrine.is_some() && !window.proxy
}

/// Closing the offering window autosaves (`GameEngine::AutoSave`).
pub fn shrine_autosave(
    window: Res<ShrineWindow>,
    mut was_open: Local<bool>,
    mut fresh: gd_game_core::session::NewSession,
    mut save: MessageWriter<crate::save::SaveRequest>,
) {
    // The window of a finished session is gone with it: no close to autosave.
    if fresh.begun() {
        *was_open = false;
    }
    let open = save_disabled(&window);
    if *was_open && !open {
        info!("devotion: shrine window closed, autosave");
        save.write(crate::save::SaveRequest);
    }
    *was_open = open;
}

/// The player's answer to the shrine window.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShrineRequest {
    /// "Offer" (ignored unless every slot is filled) or, for a proxy shrine, "Start".
    Accept,
    /// Cancel, the close button, Esc.
    Cancel,
}

/// `CleanseShrine`: the offerings were taken; restore the shrine and pay its reward.
#[derive(Message, Clone, Copy, Debug)]
pub struct ShrineCleansed(pub Entity);

/// The window's three offering slots: each one's offering (None: covered) and whether the player has it, counting
/// each item once per slot asking for it (`ShrineWindow::Update`).
pub fn offering_slots(
    sh: &Shrine,
    inv: &gd_game_core::inventory::Inventory,
    stash: Option<&gd_game_core::stash::Stash>,
) -> [Option<(String, bool)>; 3] {
    let count = |rec: &String| {
        stash.map_or_else(
            || inv.count_by_record(rec),
            |s| gd_game_core::stash::count(core::slice::from_ref(rec), inv, s),
        )
    };
    core::array::from_fn(|i| {
        let rec = sh.offerings[i].as_ref()?;
        let earlier = sh.offerings[..i]
            .iter()
            .flatten()
            .filter(|o| o.eq_ignore_ascii_case(rec))
            .count() as u32;
        let have = count(rec) > earlier;
        Some((rec.clone(), have))
    })
}

/// `StaticShrine::UpdateSelf`: discovered within 50 m.
const DISCOVER_RANGE: f32 = 50.0;

/// A script's `shrine:SetLocked` on the shrine of `record` at `at`.
#[derive(Message, Clone, Debug)]
pub struct ShrineLock {
    pub record: &'static str,
    pub at: Vec3,
    pub locked: bool,
}

/// A devotion shrine placed in a streamed-in level.
#[derive(Component)]
pub struct Shrine {
    pub uid: Uid,
    pub record: Sym,
    /// `Actor::GetRadius`: the use range's and the hover pick's.
    pub radius: f32,
    /// The record's `usableRange`.
    pub range: f32,
    pub points: u32,
    /// `<difficulty>Offering1..3`.
    pub offerings: [Option<String>; 3],
    pub proxy: Option<String>,
    pub xp: u32,
    pub loot: Option<String>,
    pub locked: Option<String>,
    /// A monster totem (`MonsterShrine`): a fight for XP and loot, no
    /// devotion point, not kept in the save's shrine lists.
    pub totem: bool,
    /// A running fight: the proxy's monsters.
    pub fight: Option<Vec<Entity>>,
}

impl Shrine {
    /// `IsOfInterest`: `StaticShrine` while dormant (1), 4 or restored (6), not during its fight (2) or the
    /// restoring animation (5); `MonsterShrine` only while dormant.
    pub fn is_of_interest(&self, state: Option<&DevotionState>) -> bool {
        self.fight.is_none()
            && !(self.totem && state.is_some_and(|s| s.totems_done.contains(&self.uid)))
    }
}

/// Spawns a shrine (None when disabled on this difficulty).
pub fn spawn_shrine(
    commands: &mut Commands,
    db: &gd_formats::vfs::Database,
    tf: Transform,
    record: &str,
    uid: Uid,
    mode: gd_rules::mode::Mode,
) -> Option<Entity> {
    let rec = db.get(record)?;
    let difficulty = mode.difficulty;
    let [disabled, o1, o2, o3, spawn, xp, loot, locked] = SHRINE_KEYS[difficulty.min(2)];
    let f = |k: &str| rec.str(k).filter(|s| !s.is_empty()).map(str::to_owned);
    if rec.i32(disabled).unwrap_or(0) != 0 {
        return None;
    }
    let shrine = Shrine {
        uid,
        record: Sym::new(rec.name),
        radius: gd_game_core::combat::get_radius(Some(rec), gd_game_core::combat::ACTOR_RADIUS),
        range: gd_game_core::combat::fixed_usable_range(Some(rec)),
        points: rec.i32("devotionPoints").unwrap_or(0).max(0) as u32,
        offerings: [f(o1), f(o2), f(o3)],
        proxy: f(spawn),
        xp: rec.i32(xp).unwrap_or(0).max(0) as u32,
        // Ultimate Veteran: `ascendantLootTable` (`StaticShrine::Load`).
        loot: if mode.ultimate_veteran() {
            rec.str("ascendantLootTable")
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| f(loot))
        } else {
            f(loot)
        },
        locked: (rec.i32(locked).unwrap_or(0) != 0)
            .then(|| rec.str("lockedTextTag").unwrap_or("").to_owned()),
        totem: rec.class == "MonsterShrine",
        fight: None,
    };
    debug!("devotion: shrine {record} at {:?}", tf.translation);
    let interact = crate::player_orders::Interactable::fixed(shrine.radius);
    Some(
        commands
            .spawn((tf, GlobalTransform::from(tf), shrine, interact))
            .id(),
    )
}

pub fn init_devotion(
    mut commands: Commands,
    have: Option<Res<DevotionState>>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    data: Res<gd_game_core::data::GameData>,
    players: Query<(), With<Player>>,
) {
    if have.is_some() || players.is_empty() {
        return;
    }
    let mut s = DevotionState {
        difficulty: 0,
        points: 0,
        total: 0,
        restored: Vec::new(),
        discovered: Vec::new(),
        totems_done: Vec::new(),
        reclaimed: 0,
        powers: SymMap::default(),
        bindings: Vec::new(),
        data: Devotions::load(data.db),
        version: 1,
    };
    if let Some(c) = &loaded {
        let g = &c.0;
        let d = g.info.difficulty();
        s.difficulty = d;
        s.points = g.bio.devotion_points;
        s.reclaimed = g.skills.devotion_reclamation_points_used;
        s.total = g.bio.total_devotion;
        s.restored = g.shrines.lists[d][0].iter().map(uid_words).collect();
        s.discovered = g.shrines.lists[d][1].iter().map(uid_words).collect();
        for k in &g.skills.skills {
            let name = Sym::new(&k.name);
            if s.data.locate(name).is_some() {
                s.powers
                    .insert(name, (k.devotion_level, k.devotion_experience));
            }
            if !k.autocast_skill.is_empty() && !k.autocast_controller.is_empty() {
                s.bindings.push(Binding {
                    skill: name,
                    power: Sym::new(&k.autocast_skill),
                    controller: k.autocast_controller.clone(),
                    item: None,
                });
            }
        }
        // An item skill's binding.
        for k in &g.skills.item_skills {
            if k.autocast_skill.is_empty() || k.autocast_controller.is_empty() {
                continue;
            }
            if let Some(item) = gd_game_core::player::item_skill_binding_restored(data.db, g, k) {
                s.bindings.push(Binding {
                    skill: Sym::new(&k.skill_name),
                    power: Sym::new(&k.autocast_skill),
                    controller: k.autocast_controller.clone(),
                    item: Some(item),
                });
            }
        }
    }
    info!(
        "devotion: {} constellations, {} / {} points, {} shrines restored",
        s.data.list.len(),
        s.points,
        s.total,
        s.restored.len()
    );
    commands.insert_resource(s);
}

/// Story grants, and the scripts' `shrine:SetLocked`. The script's object is matched to the level's shrine by record
/// and position; the state is remembered for shrines streamed in later.
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn story_devotion(
    mut fresh: gd_game_core::session::NewSession,
    mut events: MessageReader<gd_game_core::story::StoryEffect>,
    mut state: Option<ResMut<DevotionState>>,
    mut shrine_locks: MessageReader<ShrineLock>,
    rules: Res<gd_game_core::rules::CombatRules>,
    data: Res<gd_game_core::data::GameData>,
    mut shrines: Query<(&Transform, &mut Shrine)>,
    mut locks: Local<Vec<(&'static str, Vec3, bool)>>,
    mut cinematic: MessageWriter<gd_game_core::story::CinematicText>,
) {
    if fresh.begun() {
        *locks = Default::default();
    }
    for ev in events.read() {
        if let gd_story::story::Effect::GiveDevotion(n) = &ev.0
            && let Some(s) = state.as_mut()
        {
            let add = s.grant(*n, &rules);
            info!(
                "devotion: +{add} point(s) from the story ({} unspent)",
                s.points
            );
            // `ScriptableAction_GiveDevotion`: the points granted as the headline, type 4; nothing when none were.
            if add > 0 {
                let tag = if add == 1 {
                    "tagDevotionPointAwarded"
                } else {
                    "tagDevotionPointsAwarded"
                };
                let head = data
                    .tags()
                    .get(tag)
                    .unwrap_or(tag)
                    .replace("{%d0}", &add.to_string());
                cinematic.write(gd_game_core::story::CinematicText::plain(head, 4));
            }
        }
    }
    let new_locks = !shrine_locks.is_empty();
    for l in shrine_locks.read() {
        locks.retain(|(r, p, _)| !(r.eq_ignore_ascii_case(l.record) && p.distance(l.at) < 1.0));
        locks.push((l.record, l.at, l.locked));
    }
    // The match only changes with a new lock or a shrine streamed in.
    if locks.is_empty() || (!new_locks && !shrines.iter_mut().any(|(_, sh)| sh.is_added())) {
        return;
    }
    for (tf, mut sh) in &mut shrines {
        let Some(&(_, _, locked)) = locks.iter().find(|(r, p, _)| {
            r.eq_ignore_ascii_case(sh.record.as_str()) && p.distance(tf.translation) < 1.0
        }) else {
            continue;
        };
        if sh.locked.is_some() != locked {
            sh.locked = locked.then(|| {
                data.db
                    .get_sym(sh.record)
                    .and_then(|r| r.str("lockedTextTag").map(str::to_owned))
                    .unwrap_or_default()
            });
            info!(
                "devotion: shrine {} {}",
                sh.record.as_str().rsplit('/').next().unwrap_or(""),
                if locked { "locked" } else { "unlocked" }
            );
        }
    }
}

/// Bound celestial powers gain the experience the player receives (`SkillManager::AddExperience`, called by
/// `Character::ReceiveExperience` with the amount after the bonus % for every source but the gravestone's):
/// [`gd_sim::progress::Progress::power_xp`], queued by every gain since the last frame. A loaded character's
/// experience is not a gain.
pub fn power_experience(
    mut p: ResMut<gd_game_core::progress::PlayerProgress>,
    mut s: ResMut<DevotionState>,
    players: Query<&gd_game_core::player::Loadout, With<Player>>,
    data: Res<gd_game_core::data::GameData>,
    mut levels: Local<Vec<i32>>,
    mut cinematic: MessageWriter<gd_game_core::story::CinematicText>,
) {
    if p.progress.power_xp == 0 {
        return;
    }
    let gain = core::mem::take(&mut p.progress.power_xp).min(u32::MAX as u64) as u32;
    let Some(loadout) = players.single() else {
        return;
    };
    let bound: Vec<Sym> = s
        .bindings
        .iter()
        .filter(|b| {
            b.skill == gd_game_core::casting::default_attack() || loadout.skills.level(b.skill) > 0
        })
        .map(|b| b.power)
        .collect();
    for power in bound {
        // The profile record's table (a wrapper's `buffSkillName`, e.g. Dying God).
        let Some(rec) = gd_sim::skills::profile_record_ref(data.db, power.as_str()) else {
            continue;
        };
        levels.clear();
        levels.extend(rec.f32s_iter("skillExperienceLevels").map(|v| v as i32));
        // `SkillProfile::LoadProfile`: no experience levels unless the table has more than one entry.
        if levels.len() < 2 {
            continue;
        }
        let e = s.powers.entry(power).or_insert((1, 0));
        let before = e.0;
        *e = gd_sim::devotion::add_power_experience(&levels, e.0, e.1, gain);
        if e.0 != before {
            info!(
                "devotion: {} reached level {}",
                power.as_str().rsplit('/').next().unwrap_or(""),
                e.0
            );
            // `SkillManager::AddExperience`: type 4, `tagDevotionUpdate`
            // over `tagDevotionSkillLevelUp(skill name, rank)`, or `tagDevotionSkillMaxLevel(name)` at the last rank.
            let name = rec.str("skillDisplayName").unwrap_or_default();
            let max = e.0 as usize >= levels.len();
            let mut args = vec![gd_game_core::floating::TextArg::Tag(name.into())];
            if !max {
                args.push(gd_game_core::floating::TextArg::Num(e.0 as f32));
            }
            cinematic.write(gd_game_core::story::CinematicText {
                head: "tagDevotionUpdate".into(),
                sub: if max {
                    "tagDevotionSkillMaxLevel"
                } else {
                    "tagDevotionSkillLevelUp"
                }
                .into(),
                sub_args: args,
                kind: 4,
                front: false,
            });
            s.version += 1;
        }
    }
}

/// The tutorial page a shrine within `DISCOVER_RANGE` unlocks.
pub const SHRINE_TUTORIAL: u32 = 0x38;

/// A shrine counts as discovered within `DISCOVER_RANGE` (`StaticShrine::UpdateSelf`), which also unlocks tutorial
/// page [`SHRINE_TUTORIAL`]; a monster totem's `MonsterShrine::UpdateSelf` does neither.
pub fn discover_shrines(
    mut s: ResMut<DevotionState>,
    shrines: Query<(&GlobalTransform, &Shrine)>,
    players: Query<&Transform, With<Player>>,
    mut tutorial: MessageWriter<crate::tutorials::UnlockTutorial>,
    (mut near, mut fresh): (Local<bool>, gd_game_core::session::NewSession),
) {
    if fresh.begun() {
        *near = false;
    }
    let Some(ptf) = players.single() else {
        return;
    };
    let mut any = false;
    for (gt, sh) in &shrines {
        if !sh.totem && gt.translation().distance(ptf.translation) <= DISCOVER_RANGE {
            any = true;
            if !s.discovered.contains(&sh.uid) {
                s.discovered.push(sh.uid);
                debug!("devotion: shrine discovered at {:?}", gt.translation());
            }
        }
    }
    // The engine unlocks it every frame in range; the page unlocks once, so only the way in is sent.
    if any && !*near {
        tutorial.write(crate::tutorials::UnlockTutorial(SHRINE_TUTORIAL));
    }
    *near = any;
}

/// Within reach of the clicked shrine: say why it can't be used, or open its window (a monster totem starts its
/// fight at once).
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn use_shrine(
    mut commands: Commands,
    #[cfg(feature = "dev")] mut scratch: Local<gd_sim::nav::PathScratch>,
    mut window: ResMut<ShrineWindow>,
    mut shrines: Query<(Entity, &GlobalTransform, &mut Shrine)>,
    mut players: Query<
        (
            &Transform,
            &mut MovePath,
            &mut crate::player_orders::InteractTarget,
            &gd_game_core::combat::Combatant,
            &gd_game_core::character::Character,
        ),
        With<Player>,
    >,
    s: Res<DevotionState>,
    mut notify: MessageWriter<gd_game_core::story::Notify>,
    mut fights: ShrineFights,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    #[cfg(feature = "dev")] nav: Res<crate::nav::Nav>,
    data: Res<gd_game_core::data::GameData>,
    mut sound: MessageWriter<gd_game_core::visuals::PlaySound>,
    #[cfg(feature = "dev")] mut tested: Local<bool>,
) {
    let Some((ptf, mut path, mut interact, pcb, ch)) = players.single_mut() else {
        return;
    };
    #[cfg(feature = "dev")]
    if hooks.gameplay.use_shrine && !*tested && interact.0.is_none() {
        let near = shrines
            .iter()
            .map(|(e, gt, sh)| {
                (
                    e,
                    gt.translation(),
                    sh.radius,
                    gt.translation().distance(ptf.translation),
                )
            })
            .filter(|x| x.3 < 40.0)
            .min_by(|a, b| a.3.total_cmp(&b.3));
        if let Some((e, at, r, _)) = near {
            *tested = true;
            interact.0 = Some(e);
            if let Some(p) = crate::chests::path_near(&nav.0, &mut scratch, ptf.translation, at, r)
            {
                path.points = p;
            }
        }
    }
    let Some(e) = interact.0 else { return };
    let Ok((_, gt, mut sh)) = shrines.get_mut(e) else {
        return;
    };
    let at = gt.translation();
    let range = gd_game_core::player_orders::usable_range(
        pcb.radius,
        sh.radius,
        sh.range,
        path.points.is_empty(),
    );
    if ptf.translation.distance(at) > range {
        return;
    }
    interact.0 = None;
    path.points.clear();
    let mut say = |t: &str| {
        info!("devotion: {t}");
        notify.write(gd_game_core::story::Notify(t.to_owned()));
    };
    if s.restored.contains(&sh.uid) || s.totems_done.contains(&sh.uid) {
        say("tagShrineActivated");
        return;
    }
    if let Some(tag) = &sh.locked {
        say(if tag.is_empty() {
            "tagShrineLocked"
        } else {
            tag
        });
        // `Player::PlayLockedShrineVox`.
        if let Some(pak) =
            crate::char_sounds::locked_vox(&data, ch, crate::char_sounds::LockedKind::Shrine)
        {
            sound.write(gd_game_core::visuals::PlaySound {
                pak,
                at: Some(ptf.translation),
            });
        }
        return;
    }
    if sh.fight.is_some() {
        return;
    }
    if sh.totem {
        fights.start(&mut commands, &mut sh, at);
        return;
    }
    info!(
        "devotion: shrine window opened ({})",
        if sh.proxy.is_some() {
            "proxy"
        } else {
            "offerings"
        }
    );
    window.set(Some(e), sh.proxy.is_some());
}

/// What starting a shrine's proxy fight needs.
#[derive(anvil_ecs::system::SystemParam)]
pub struct ShrineFights<'w> {
    // Option (SystemParam): `start` does nothing without rules; progress (else level 1) and factions are optional.
    progress: Option<Res<'w, gd_game_core::progress::PlayerProgress>>,
    rules: Option<Res<'w, gd_game_core::rules::CombatRules>>,
    world: Res<'w, gd_game_core::levels::Levels>,
    nav: Res<'w, Nav>,
    data: Res<'w, GameData>,
    profiles: ResMut<'w, Profiles>,
    bodies: ResMut<'w, gd_game_core::creature::BodyCache>,
    meshes: ResMut<'w, anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    session: crate::session::Session<'w>,
    factions: Option<Res<'w, crate::factions::PlayerFactions>>,
    bosses: ResMut<'w, crate::monsters::HeroBosses>,
}

impl ShrineFights<'_> {
    /// `RunProxy`: spawns the shrine's `<difficulty>MonsterSpawn` proxy.
    fn start(&mut self, commands: &mut Commands, sh: &mut Shrine, at: Vec3) {
        let (Some(proxy), Some(rules)) = (sh.proxy.clone(), self.rules.as_deref()) else {
            return;
        };
        let player_level = self
            .progress
            .as_ref()
            .map_or(1, |p| p.progress.level)
            .max(1);
        let id = sh.uid[0] | 0x8000_0000;
        let mobs = crate::monsters::spawn_story_proxy(
            &mut self.profiles,
            commands,
            &self.data,
            &mut self.bodies,
            &mut self.meshes,
            &self.nav,
            rules,
            Some(&*self.world),
            &proxy,
            at,
            player_level,
            &self.session,
            self.factions.as_deref(),
            id,
            &[],
            None,
            false,
            &mut self.bosses,
            // A devotion shrine stands in the main world, never in a Shattered Realm region.
            None,
        );
        info!("devotion: shrine fight, {} monsters", mobs.len());
        sh.fight = Some(mobs);
    }
}

/// The shrine window's requests: "Offer" takes one of each offering and restores the shrine, "Start" starts a
/// proxy shrine's fight, Cancel closes it. The window also closes when the player walks farther than the shrine's
/// `uiCloseDistance` or the shrine leaves the world.
#[allow(clippy::too_many_arguments)] // the engine system params
#[inline(never)]
pub fn shrine_requests(
    mut commands: Commands,
    mut requests: MessageReader<ShrineRequest>,
    mut window: ResMut<ShrineWindow>,
    mut shrines: Query<(&GlobalTransform, &mut Shrine)>,
    players: Query<&Transform, With<Player>>,
    s: Res<DevotionState>,
    // Option (stash): without it the offerings are counted and taken from the bags alone.
    (mut inv, mut stash): (
        ResMut<gd_game_core::inventory::Inventory>,
        Option<ResMut<gd_game_core::stash::Stash>>,
    ),
    mut cleansed: MessageWriter<ShrineCleansed>,
    mut fights: ShrineFights,
) {
    let Some(e) = window.shrine else {
        requests.clear();
        return;
    };
    let (Some(ptf), Ok((gt, mut sh))) = (players.single(), shrines.get_mut(e)) else {
        requests.clear();
        window.set(None, false);
        return;
    };
    if s.restored.contains(&sh.uid) || sh.fight.is_some() {
        requests.clear();
        window.set(None, false);
        return;
    }
    let at = gt.translation();
    for r in requests.read() {
        if window.shrine.is_none() {
            break;
        }
        match r {
            ShrineRequest::Cancel => window.set(None, false),
            ShrineRequest::Accept if window.proxy => {
                window.set(None, false);
                fights.start(&mut commands, &mut sh, at);
            }
            ShrineRequest::Accept => {
                let slots = offering_slots(&sh, &inv, stash.as_deref());
                if slots.iter().flatten().any(|(_, have)| !have) {
                    info!("devotion: shrine offerings missing");
                    continue;
                }
                for (rec, _) in slots.iter().flatten() {
                    match stash.as_deref_mut() {
                        Some(st) => {
                            gd_game_core::stash::take(core::slice::from_ref(rec), 1, &mut inv, st)
                        }
                        None => {
                            inv.remove_by_record(rec, 1);
                        }
                    }
                }
                window.set(None, false);
                cleansed.write(ShrineCleansed(e));
            }
        }
    }
    if window.shrine.is_some()
        && ptf.translation.distance(at)
            > crate::conversation::close_distance(fights.data.db.get_sym(sh.record))
    {
        debug!("devotion: shrine window closed (walked away)");
        window.set(None, false);
    }
}

/// Marks the shrine restored and grants its points; returns the notice.
fn restore(
    s: &mut DevotionState,
    sh: &Shrine,
    rules: &gd_game_core::rules::CombatRules,
) -> Option<gd_game_core::story::CinematicText> {
    if sh.totem {
        // `GameEngine::HandleShrineReward`: a `MonsterShrine` shows nothing.
        s.totems_done.push(sh.uid);
        s.version += 1;
        info!("devotion: monster totem {} cleared", sh.record);
        return None;
    }
    s.restored.push(sh.uid);
    if !s.discovered.contains(&sh.uid) {
        s.discovered.push(sh.uid);
    }
    let add = s.grant(sh.points, rules);
    info!(
        "devotion: shrine {} restored, +{add} point(s) ({} unspent, {} total)",
        sh.record, s.points, s.total
    );
    // `GameEngine::HandleShrineReward`: type 4, `tagDevotionShrine` over
    // `tagDevotionPoint(s)Awarded` (none when no point was granted).
    Some(gd_game_core::story::CinematicText {
        head: "tagDevotionShrine".into(),
        sub: match add {
            0 => "".into(),
            1 => "tagDevotionPointAwarded".into(),
            _ => "tagDevotionPointsAwarded".into(),
        },
        sub_args: vec![gd_game_core::floating::TextArg::Num(add as f32)],
        kind: 4,
        front: false,
    })
}

#[allow(clippy::too_many_arguments)] // the engine system params
fn give_reward(
    commands: &mut Commands,
    data: &GameData,
    nav: &Nav,
    rewards: &mut MessageWriter<gd_game_core::story::StoryEffect>,
    idb: &gd_formats::vfs::Database,
    sh: &Shrine,
    (at, rot): (Vec3, Quat),
    player_level: i32,
    difficulty: usize,
    world: Option<&gd_game_core::levels::Levels>,
    container: &mut crate::loot::ContainerLoot,
    bodies: &mut gd_game_core::creature::BodyCache,
    meshes: &mut anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
) {
    if sh.xp > 0 {
        rewards.write(gd_game_core::story::StoryEffect(
            gd_story::story::Effect::GiveExperience(sh.xp),
        ));
    }
    let Some(loot) = &sh.loot else { return };
    let Some(rec) = data.db.get(loot) else { return };
    // PORT: the shrine's region is not carried here (not traced): position lookup.
    let limits = world.and_then(|w| w.level_limits(None, at, difficulty));
    let level = gd_sim::items::loot::container_level(rec, player_level, difficulty, limits, 0);
    let mut rng = Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
    let drops = container.drops(idb, loot, level, player_level as u32, Some(at), &mut rng);
    info!(
        "devotion: shrine loot (level {level}): {} items",
        drops.len()
    );
    // `StaticShrine::CleanseShrine`: tossed one per release from `GetLootDropCoords` / `GetLootDropRadius`.
    let srec = data.db.get_sym(sh.record);
    let body = srec
        .as_ref()
        .and_then(|r| r.str("mesh"))
        .and_then(|m| bodies.get(meshes, data, m));
    let drop = crate::loot::fixed_drop_point(
        nav,
        at,
        rot,
        body.as_ref()
            .map(|h| gd_game_core::character::mesh_of(meshes, h)),
    );
    let radius = srec
        .and_then(|r| r.f32("actorRadius"))
        .unwrap_or(gd_game_core::combat::ACTOR_RADIUS);
    crate::loot::drop_loot_by(
        commands,
        idb,
        drop,
        drops.iter().map(|d| d.to_item()),
        &[],
        crate::loot::Dropper::one_by_one(radius),
    );
}

/// Restores a shrine whose offerings were taken ([`ShrineCleansed`]) or
/// whose fight ended (all its monsters dead, `AllKilled`), and pays it.
#[allow(clippy::too_many_arguments)] // the engine system params
#[inline(never)]
pub fn shrine_fights(
    mut commands: Commands,
    rules: Res<gd_game_core::rules::CombatRules>,
    mut shrines: Query<(Entity, &GlobalTransform, &mut Shrine)>,
    alive: Query<
        (),
        (
            With<gd_game_core::combat::Combatant>,
            Without<gd_game_core::combat::Dead>,
        ),
    >,
    mut s: ResMut<DevotionState>,
    mut cinematic: MessageWriter<gd_game_core::story::CinematicText>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    world: Res<gd_game_core::levels::Levels>,
    nav: Res<Nav>,
    data: Res<GameData>,
    mut rewards: MessageWriter<gd_game_core::story::StoryEffect>,
    mut loot: crate::loot::ContainerLoot,
    mut cleansed: MessageReader<ShrineCleansed>,
    mut bodies: ResMut<gd_game_core::creature::BodyCache>,
    mut meshes: ResMut<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    mut stats: MessageWriter<crate::play_stats::PlayStat>,
) {
    let offered: Vec<Entity> = cleansed.read().map(|c| c.0).collect();
    for (e, gt, mut sh) in &mut shrines {
        if let Some(mobs) = &sh.fight {
            if mobs.iter().any(|m| alive.contains(*m)) {
                continue;
            }
            sh.fight = None;
        } else if !offered.contains(&e) || s.restored.contains(&sh.uid) {
            continue;
        }
        let reward = restore(&mut s, &sh, &rules);
        let player_level = progress.as_ref().map_or(1, |p| p.progress.level).max(1);
        give_reward(
            &mut commands,
            &data,
            &nav,
            &mut rewards,
            data.db,
            &sh,
            (gt.translation(), gt.rotation()),
            player_level,
            s.difficulty,
            Some(&*world),
            &mut loot,
            &mut bodies,
            &mut meshes,
        );
        if let Some(text) = reward {
            cinematic.write(text);
            stats.write(crate::play_stats::PlayStat::ShrineRestored);
        }
    }
}

/// Save block 17 lists for this difficulty: [restored, discovered].
pub fn shrine_lists(s: &DevotionState) -> [Vec<[u8; 16]>; 2] {
    [
        s.restored.iter().map(uid_bytes).collect(),
        s.discovered.iter().map(uid_bytes).collect(),
    ]
}
