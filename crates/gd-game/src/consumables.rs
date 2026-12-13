//! Using consumables from the bags (right click queues them in `Inventory::used`).
//!
//! `OneShot_Scroll` (elixirs, oils, potions): `Use` activates its `skillName` on the user
//! (`Character::ActivateSkill` at its coords). `UseItem` → `UsePotionOfType`: refused and kept while the cooldown
//! of its scroll `type` (Elixir / Oil / Tincture, shared per type, `GetCurrentScrollCooldown`) or, untyped, of the
//! record runs; using one starts it at `useDelayTime`. `AddToScrollSkillList` stops the previous scroll skill of the
//! same type (`Skill_BuffSelfToggled::StopSkill`). Item skill records are single-valued: cast level index 0.
//!
//! `ItemUsableSkill` (binding stones, pet summons): `Use` plays `useSound` and activates its `skillName` on the
//! user like a scroll, with no item cooldown and no cooldown test; it is used up unless a single `infiniteUse`
//! item. `ItemUsableSkill_Use` looks the skill up in the user's skill manager (`SkillManager::FindSkillId`: its skill
//! list by `skillName`, ignoring case, else the manager's name map; nothing happens when none) and activates that
//! skill by its reference number at the user's coords. PORT: the port casts the record directly; how the stone's
//! skill gets into the manager is not traced, so the not-found case is not reproduced.
//!
//! `OneShot_Sack` / `OneShot_Food` never stay in the bags: `Inventory::add_to_bags` uses them at once; food is
//! picked up within 1 m. Food's life / mana fields are `Character::TakeBonus` like the charge potion's own
//! (`casting::take_bonus`); `bonusConstitution*` fill [`crate::constitution::Constitution`]; its other bonus fields
//! are 0 in stock data and not applied.
//!
//! `OneShot_SkillUnlock` unlocks potion containers / modifiers (`gd_sim::potions`), applied to every character on
//! load. PORT: kept account-wide in the shared folder's `potionunlocks.txt` (`potionunlocks_hardcore.txt`), the
//! port's own file; the game uses its encrypted shared save `potions.gst` / `potions.gsh`.
//!
//! `ItemDevotionReset` (Tonic of Clarity) → `CursorHandlerDevotionReset`: `AllowUse` = some devotion points spent.
//! Allowed: the `tagDevotionResetConfirmation` question ([`Inventory::use_ask`], answered with [`UseAnswer`]);
//! refused: the "cannot" sound (`GameEngine.genericErrorSound`), kept, no question ([`ask_use`]). `Use` →
//! `DevotionWindow_ResetAll`: every star removed, unspent = total (shrines stay); skipped while the devotion pane is
//! in its reclaim mode, the tonic still used up; then `useSound`.
//!
//! `ItemAttributeReset` (Tonic of Reshaping) → `CursorHandlerAttributeReset`, the same shape
//! (`tagAttributeResetConfirmation`); `AllowUse` = some attribute point spent; `Use`: the refund, then `useSound`.
//! PORT: `AttributeResetListener::OnReset` is not traced (taken as a UI refresh).
//!
//! `ItemFactionBooster` / `ItemFactionWarrant` (writs / bounties) → `CursorHandlerFactionBooster`: asks
//! `tagFactionWarrantConfirmation` (a bounty while the faction has a positive boost) or
//! `tagFactionMandateConfirmation` (any while it has a negative boost), else `UseItem` at once.
//!
//! `ItemUpgrade` / `MasteryReset` / `SkillReset` / `Respec` / `InventorBlueprint` are not in stock data.
use crate::constitution::Constitution;
use crate::prelude::*;
use gd_game_core::casting::{Caster, Casting, Kind, ProcCast};
use gd_game_core::consumables::UseAsk;
use gd_game_core::data::GameData;
use gd_game_core::inventory::Inventory;
use gd_game_core::player::{Loadout, Player, ProfileDirty};

pub struct ConsumablesPlugin;

impl Plugin for ConsumablesPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<DifficultyUnlockUsed>()
            .add_message::<UseAnswer>()
            .add_systems(
                Update,
                use_consumables
                    .in_set(ConsumableStage::Use)
                    .after(gd_game_core::inventory::InventorySet)
                    .before(gd_game_core::player::PlayerSet)
                    .run_if(resource_exists::<gd_game_core::inventory::Inventory>),
            );
        #[cfg(feature = "dev")]
        app.add_systems(
            Update,
            test_use
                .before(use_consumables)
                .after(gd_game_core::inventory::InventorySet)
                .before(gd_game_core::player::PlayerSet)
                .run_if(resource_exists::<gd_game_core::inventory::Inventory>),
        );
    }
}

/// The use questions, the used items, then the difficulty unlocks they unlocked.
#[inline(never)]
fn use_consumables(
    mut s: ParamSet<(
        (
            Res<GameData>,
            ResMut<Inventory>,
            Option<Res<crate::devotion::DevotionState>>,
            Option<Res<crate::factions::PlayerFactions>>,
            Query<&Loadout, With<Player>>,
            MessageReader<UseAnswer>,
        ),
        (
            Res<Profiles>,
            gd_game_core::session::NewSession,
            Commands,
            Res<GameData>,
            ResMut<Inventory>,
            Option<ResMut<crate::devotion::DevotionState>>,
            Query<
                (
                    Entity,
                    &Transform,
                    &mut Caster,
                    &mut Loadout,
                    &gd_game_core::inventory::Requirements,
                ),
                With<Player>,
            >,
            Query<
                (
                    &mut gd_game_core::combat::Combatant,
                    Option<&gd_game_core::casting::PotionOverTime>,
                    Option<&mut Constitution>,
                ),
                With<Player>,
            >,
            MessageWriter<ProcCast>,
            Res<gd_game_core::session::SaveDir>,
            Local<SymMap<Sym>>,
            (
                MessageWriter<crate::lore::UseNote>,
                MessageWriter<crate::illusion::UseTransmuteSet>,
                MessageWriter<gd_game_core::visuals::PlaySound>,
                Option<Res<crate::reclamation::SkillReclamation>>,
            ),
            (
                Res<gd_game_core::session::Choice>,
                Option<NonSendMut<gd_game_core::story::StoryRuntime>>,
                Option<Res<gd_game_core::session::DifficultyUnlock>>,
                MessageWriter<DifficultyUnlockUsed>,
                Option<ResMut<crate::devotion::DevotionUndo>>,
            ),
            (
                MessageWriter<crate::points::ResetAttributes>,
                MessageWriter<crate::factions::BoosterUsed>,
                Option<Res<crate::factions::PlayerFactions>>,
                MessageWriter<crate::play_stats::PlayStat>,
            ),
        ),
        (
            MessageReader<DifficultyUnlockUsed>,
            Option<ResMut<gd_game_core::session::DifficultyUnlock>>,
            Option<NonSendMut<gd_game_core::story::StoryRuntime>>,
            Option<ResMut<crate::riftgates::TravelState>>,
            Option<Res<crate::riftgates::RiftgateGroup>>,
            MessageWriter<gd_game_core::story::StoryEffect>,
            MessageWriter<gd_game_core::story::CinematicText>,
            MessageWriter<gd_game_core::progress::PointsGained>,
        ),
    )>,
) {
    let (a0, a1, a2, a3, a4, a5) = s.p0();
    ask_use(a0, a1, a2, a3, a4, a5);
    let (p, a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12) = s.p1();
    use_items(p, a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12);
    let (a0, a1, a2, a3, a4, a5, a6, a7) = s.p2();
    apply_difficulty_unlocks(a0, a1, a2, a3, a4, a5, a6, a7);
}

/// A campaign difficulty unlock item was used (`ItemDifficultyUnlock::Use`): its difficulty and `statQuests`.
#[derive(Message, Clone, Debug)]
pub struct DifficultyUnlockUsed {
    pub unlocked: usize,
    pub quests: Vec<String>,
}

/// The classes whose secondary cursor handler may ask first.
pub fn asks(class: &str) -> bool {
    matches!(
        class,
        "ItemDevotionReset" | "ItemAttributeReset" | "ItemFactionBooster" | "ItemFactionWarrant"
    )
}

pub const DEVOTION_RESET_TAG: &str = "tagDevotionResetConfirmation";
pub const ATTRIBUTE_RESET_TAG: &str = "tagAttributeResetConfirmation";
/// A bounty replacing a writ.
pub const FACTION_WARRANT_TAG: &str = "tagFactionWarrantConfirmation";
/// A writ / bounty while the faction has a negative boost.
pub const FACTION_MANDATE_TAG: &str = "tagFactionMandateConfirmation";

/// The use question's tag while it is up.
pub fn use_question(inv: &Inventory) -> Option<&'static str> {
    inv.use_ask.as_ref().and_then(|a| a.question)
}

/// The answer to the use question (yes: use the item).
#[derive(Message, Clone, Copy, Debug)]
pub struct UseAnswer(pub bool);

/// The item's `AllowUse`.
fn allow_use(
    data: &GameData,
    a: &UseAsk,
    devotion: Option<&crate::devotion::DevotionState>,
    factions: Option<&crate::factions::PlayerFactions>,
    loadout: Option<&Loadout>,
) -> bool {
    match a.class.as_str() {
        "ItemDevotionReset" => devotion.is_some_and(|d| d.points < d.total),
        "ItemAttributeReset" => loadout.is_some_and(crate::points::attributes_spent),
        _ => booster(data, &a.record)
            .zip(factions)
            .is_some_and(|(b, f)| f.booster_allowed(data, &b)),
    }
}

fn booster(data: &GameData, record: &str) -> Option<gd_rules::faction::Booster> {
    data.db
        .get(record)
        .and_then(gd_rules::faction::Booster::from_record)
}

/// The secondary cursor handlers that ask first: `SecondaryInitialize` decides between the question and `UseItem`
/// at once; `UseItem` tests `AllowUse` (refused: the "cannot" sound, kept).
fn ask_use(
    data: Res<GameData>,
    mut inv: ResMut<Inventory>,
    devotion: Option<Res<crate::devotion::DevotionState>>,
    factions: Option<Res<crate::factions::PlayerFactions>>,
    players: Query<&Loadout, With<Player>>,
    mut answers: MessageReader<UseAnswer>,
) {
    let (devotion, factions, loadout) =
        (devotion.as_deref(), factions.as_deref(), players.single());
    let allowed = |a: &UseAsk| allow_use(&data, a, devotion, factions, loadout);
    let mut decided = Vec::new();
    // Read first: the inventory is marked changed only when the pending use moves on.
    let pending = inv
        .use_ask
        .as_ref()
        .filter(|a| a.question.is_none())
        .map(|a| {
            let ok = allowed(a);
            let question = match a.class.as_str() {
                "ItemDevotionReset" => ok.then_some(DEVOTION_RESET_TAG),
                "ItemAttributeReset" => ok.then_some(ATTRIBUTE_RESET_TAG),
                // `CursorHandlerFactionBooster::SecondaryInitialize`.
                _ => booster(&data, &a.record).and_then(|b| {
                    let f = factions?;
                    if b.negative && ok && f.boosted(b.faction, false) {
                        Some(FACTION_WARRANT_TAG)
                    } else if ok && f.boosted(b.faction, true) {
                        Some(FACTION_MANDATE_TAG)
                    } else {
                        None
                    }
                }),
            };
            (ok, question)
        });
    match pending {
        Some((ok, None)) => decided.extend(inv.use_ask.take().map(|a| (a, ok))),
        Some((_, question)) => {
            if let Some(a) = inv.use_ask.as_mut() {
                a.question = question;
            }
        }
        None => {}
    }
    for &UseAnswer(yes) in answers.read() {
        let Some(a) = inv.use_ask.take_if(|a| a.question.is_some()) else {
            continue;
        };
        if yes {
            let ok = allowed(&a);
            decided.push((a, ok));
        }
    }
    for (a, ok) in decided {
        if !ok {
            info!(
                "{} refused (AllowUse)",
                a.record.rsplit('/').next().unwrap_or("")
            );
            inv.sounds.extend(gd_game_core::stash::error_sound(&data));
            continue;
        }
        let Some(i) = inv.bags.get(a.bag).and_then(|b| {
            b.items
                .iter()
                .position(|q| q.x == a.x && q.y == a.y && q.item.base_name == a.record)
        }) else {
            continue;
        };
        let items = &mut inv.bags[a.bag].items;
        let mut one = items[i].item.clone();
        one.stack_count = 1;
        if items[i].item.stack_count > 1 {
            items[i].item.stack_count -= 1;
        } else {
            items.remove(i);
        }
        inv.used.push((one, Some((a.bag, a.x, a.y))));
        inv.changed();
    }
}

/// The inventory bags a difficulty unlock item gives.
const UNLOCK_BAG: &str = "records/items/misc/inventorybag.dbr";

/// The campaign's difficulty unlock item (`ItemDifficultyUnlock::Use` → `GameEngine::CompleteDifficulty`): above
/// the greatest difficulty, the cinematic text and the greatest becomes it; the skipped difficulties
/// ([`gd_story::story::Story::skip_difficulties`]) get every riftgate of the world's `Riftgates` groups and the
/// skill / attribute points of the `statQuests` tasks not done there; then five inventory bags.
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn apply_difficulty_unlocks(
    mut used: MessageReader<DifficultyUnlockUsed>,
    mut unlock: Option<ResMut<gd_game_core::session::DifficultyUnlock>>,
    mut rt: Option<NonSendMut<gd_game_core::story::StoryRuntime>>,
    mut travel: Option<ResMut<crate::riftgates::TravelState>>,
    group: Option<Res<crate::riftgates::RiftgateGroup>>,
    mut effects: MessageWriter<gd_game_core::story::StoryEffect>,
    mut cinematic: MessageWriter<gd_game_core::story::CinematicText>,
    mut gained: MessageWriter<gd_game_core::progress::PointsGained>,
) {
    for u in used.read() {
        if let Some(cur) = unlock.as_mut()
            && u.unlocked > cur.0
        {
            cur.0 = u.unlocked;
            cinematic.write(gd_game_core::story::CinematicText {
                head: "tagDifficultyUnlocked".into(),
                sub: "tagDifficultyLevelUnlocked".into(),
                sub_args: vec![gd_game_core::floating::TextArg::Tag(
                    format!("tagGameDifficultySetting0{}", u.unlocked + 1).into(),
                )],
                kind: 7,
                front: false,
            });
        }
        let Some(rt) = rt.as_mut() else { continue };
        let quests: Vec<&str> = u.quests.iter().map(String::as_str).collect();
        let (skipped, skill, attrib) = rt.story.skip_difficulties(u.unlocked, &quests);
        info!(
            "difficulty unlock: skipped {skipped:?}, {skill} skill and {attrib} attribute points"
        );
        if let (Some(t), Some(g)) = (travel.as_mut(), &group) {
            for &d in &skipped {
                for uid in &g.0 {
                    if d == t.difficulty {
                        if !t.teleports.contains(uid) {
                            t.teleports.push(*uid);
                        }
                    } else if !t.unlocked.contains(&(d, *uid)) {
                        t.unlocked.push((d, *uid));
                    }
                }
            }
        }
        use gd_story::story::Effect;
        if skill > 0 {
            effects.write(gd_game_core::story::StoryEffect(Effect::GiveSkillPoints(
                skill,
            )));
            // Event 49 (the effect sends none); event 50 comes with the attribute effect.
            gained.write(gd_game_core::progress::PointsGained {
                skill: true,
                ..default()
            });
        }
        if attrib > 0 {
            effects.write(gd_game_core::story::StoryEffect(
                Effect::GiveAttributePoints(attrib),
            ));
        }
        effects.write(gd_game_core::story::StoryEffect(Effect::GiveItem {
            record: UNLOCK_BAG.to_owned(),
            count: 5,
            complete_relic: false,
        }));
    }
}

/// Item classes a right click uses.
pub fn is_usable(class: &str) -> bool {
    matches!(
        class,
        "OneShot_Scroll"
            | "ItemUsableSkill"
            | "ItemDevotionReset"
            | "ItemAttributeReset"
            | "ItemFactionBooster"
            | "ItemFactionWarrant"
            | "OneShot_SkillUnlock"
            | "ItemDifficultyUnlock"
            | "ItemNote"
            | "ItemTransmuterSet"
    ) || is_potion(class)
        || class == "OneShot_Dye"
}

/// `OneShot_Potion` and its subclasses (`OneShot_Scroll` too, with its own `Use`): `UseItem` sends them through
/// `UsePotionOfType` (the cooldown). `OneShot_Dye` is not one.
pub fn is_potion(class: &str) -> bool {
    matches!(
        class,
        "OneShot_Potion" | "OneShot_PotionHealth" | "OneShot_PotionMana"
    )
}

/// The blueprint classes: all share `ItemArtifactFormula::Use` (learn into `formulas.gst`) and
/// `AllowUse` (refused when known) in their vtables.
pub fn is_formula(class: &str) -> bool {
    matches!(
        class,
        "ItemArtifactFormula"
            | "ItemSetFormula"
            | "ItemRandomSetFormula"
            | "ItemRerollFormula"
            | "ItemAscensionFormula"
            | "AscendantAltarFormula"
    )
}

/// Whether a right-click use is behind the item's requirements (`CreateSecondaryCursorHandler`: refused unless
/// `AreRequirementsMet`, the click then does nothing). Potions and dyes are not.
pub fn use_gated(class: &str) -> bool {
    is_formula(class)
        || matches!(
            class,
            "OneShot_Scroll"
                | "ItemUsableSkill"
                | "ItemDevotionReset"
                | "ItemAttributeReset"
                | "ItemFactionBooster"
                | "ItemFactionWarrant"
                | "OneShot_SkillUnlock"
                | "ItemNote"
                | "ItemDifficultyUnlock"
                | "ItemTransmuterSet"
        )
}

/// Whether using it (one of a stack of `stack`) takes it from the bags: all but a single `infiniteUse` item.
pub fn consumed(rec: &gd_formats::arz::Record, stack: u32) -> bool {
    // A note is taken by `lore::read_notes` only when it is new.
    rec.class != "ItemNote"
        && !(rec.class == "ItemUsableSkill" && rec.bool("infiniteUse") && stack <= 1)
}

/// `OneShot_Scroll::GetCooldownKey`: the three scroll types share one cooldown each; untyped scrolls are keyed by
/// their own record (item records never double as skill cooldown keys).
pub(crate) fn scroll_key(rec: &gd_formats::arz::Record, item: Sym) -> Sym {
    match rec.str("type") {
        Some("Elixir") => gd_game_core::fixed_sym!("scrolltype:Elixir"),
        Some("Oil") => gd_game_core::fixed_sym!("scrolltype:Oil"),
        Some("Tincture") => gd_game_core::fixed_sym!("scrolltype:Tincture"),
        _ => item,
    }
}

/// In the session's shared folder; hardcore: `potionunlocks_hardcore.txt`.
fn unlocks_file(
    choice: &gd_game_core::session::Choice,
    dir: &gd_game_core::session::SaveDir,
) -> String {
    anvil_platform::path::join(
        &choice.shared_save_dir(dir),
        if choice.hardcore {
            "potionunlocks_hardcore.txt"
        } else {
            "potionunlocks.txt"
        },
    )
}

/// The account's potion unlock items.
pub fn account_unlocks(
    choice: &gd_game_core::session::Choice,
    dir: &gd_game_core::session::SaveDir,
) -> Vec<String> {
    anvil_platform::fs::read_to_string(&unlocks_file(choice, dir))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Applies the account's unlocks to a new / loaded character.
pub fn apply_account_unlocks(
    choice: &gd_game_core::session::Choice,
    dir: &gd_game_core::session::SaveDir,
    db: &gd_formats::vfs::Database,
    book: &mut gd_sim::skills::SkillBook,
) {
    for u in account_unlocks(choice, dir) {
        if let Some(r) = db.get(&u) {
            gd_sim::potions::apply_unlock(db, book, r);
        }
    }
}

/// The `GD_POTION_SELECT` choices, made right after [`apply_account_unlocks`].
#[cfg(feature = "dev")]
pub fn potion_select_hook(
    db: &gd_formats::vfs::Database,
    book: &mut gd_sim::skills::SkillBook,
    hooks: &gd_game_core::hooks::Hooks,
) {
    for s in &hooks.gameplay.potion_select {
        match gd_sim::potions::select(db, book, Sym::new(s)) {
            Ok(()) => info!("potion: chose {}", s.rsplit('/').next().unwrap_or(s)),
            Err(e) => info!("potion: cannot choose {s}: {e}"),
        }
    }
}

fn add_account_unlock(
    choice: &gd_game_core::session::Choice,
    dir: &gd_game_core::session::SaveDir,
    record: &str,
) {
    let mut list = account_unlocks(choice, dir);
    if list.iter().any(|l| l.eq_ignore_ascii_case(record)) {
        return;
    }
    list.push(record.to_owned());
    let path = unlocks_file(choice, dir);
    if path.contains(gd_game_core::session::LIVE_SAVES) {
        return;
    }
    let _created =
        anvil_platform::fs::create_dir_all(anvil_platform::path::parent(&path).unwrap_or("."));
    if let Err(e) = anvil_platform::fs::write(&path, (list.join("\n") + "\n").as_bytes()) {
        warn!("potion unlocks: {path}: {e}");
    }
}

#[cfg(feature = "dev")]
fn test_use(
    hooks: Res<gd_game_core::hooks::Hooks>,
    time: Res<Time>,
    mut inv: ResMut<Inventory>,
    players: Query<(), With<Player>>,
    // Seconds to the uses (negative: done), per session.
    mut done: Local<Option<f32>>,
    mut fresh: gd_game_core::session::NewSession,
) {
    if fresh.begun() {
        *done = None;
    }
    if players.is_empty() || done.is_some_and(|t| t < 0.0) {
        return;
    }
    let t = done.get_or_insert(2.0);
    *t -= time.delta_secs();
    if *t > 0.0 {
        return;
    }
    *t = -1.0;
    for r in &hooks.gameplay.use_item {
        inv.used.push((
            gd_formats::save::item::Item {
                base_name: r.into(),
                stack_count: 1,
                ..Default::default()
            },
            None,
        ));
    }
}

#[allow(clippy::too_many_arguments)] // the engine system params
pub(crate) fn use_items(
    profiles: Res<Profiles>,
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    data: Res<GameData>,
    mut inv: ResMut<Inventory>,
    mut devotion: Option<ResMut<crate::devotion::DevotionState>>,
    mut players: Query<
        (
            Entity,
            &Transform,
            &mut Caster,
            &mut Loadout,
            &gd_game_core::inventory::Requirements,
        ),
        With<Player>,
    >,
    mut bodies: Query<
        (
            &mut gd_game_core::combat::Combatant,
            Option<&gd_game_core::casting::PotionOverTime>,
            Option<&mut Constitution>,
        ),
        With<Player>,
    >,
    mut procs: MessageWriter<ProcCast>,
    save_dir: Res<gd_game_core::session::SaveDir>,
    mut active: Local<SymMap<Sym>>,
    (mut notes, mut sets, mut sound, reclaim): (
        MessageWriter<crate::lore::UseNote>,
        MessageWriter<crate::illusion::UseTransmuteSet>,
        MessageWriter<gd_game_core::visuals::PlaySound>,
        Option<Res<crate::reclamation::SkillReclamation>>,
    ),
    (choice, mut rt, unlock, mut unlocks, mut devotion_undo): (
        Res<gd_game_core::session::Choice>,
        Option<NonSendMut<gd_game_core::story::StoryRuntime>>,
        Option<Res<gd_game_core::session::DifficultyUnlock>>,
        MessageWriter<DifficultyUnlockUsed>,
        Option<ResMut<crate::devotion::DevotionUndo>>,
    ),
    (mut resets, mut boosts, factions, mut stats): (
        MessageWriter<crate::points::ResetAttributes>,
        MessageWriter<crate::factions::BoosterUsed>,
        Option<Res<crate::factions::PlayerFactions>>,
        MessageWriter<crate::play_stats::PlayStat>,
    ),
) {
    if fresh.begun() {
        *active = Default::default();
    }
    if inv.used.is_empty() {
        return;
    }
    // No player yet: the uses stay queued.
    let Some((e, tf, mut caster, mut loadout, req)) = players.single_mut() else {
        return;
    };
    let used = core::mem::take(&mut inv.used);
    let at = crate::loot::Receiver {
        center: tf.translation,
        req,
    };
    for (item, from) in used {
        let Some(rec) = data.db.get(&item.base_name) else {
            give_back(&mut commands, &mut inv, &data, at, item, from);
            continue;
        };
        match rec.class {
            "OneShot_Scroll" | "ItemUsableSkill" => {
                let Some(skill) = rec.str("skillName").filter(|s| !s.is_empty()).map(Sym::new)
                else {
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                };
                let Some(srec) = data.db.get_sym(skill) else {
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                };
                let scroll = rec.class == "OneShot_Scroll";
                let key = scroll_key(rec, Sym::new(&item.base_name));
                if scroll && caster.cooldowns.contains_key(key) {
                    // Refused: back to its source cell.
                    info!(
                        "{} is cooling down",
                        item.base_name.rsplit('/').next().unwrap_or("")
                    );
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                }
                let kind = gd_game_core::casting::kind_of(srec);
                if kind == Kind::Unsupported {
                    warn!("consumable skill {skill} ({}) not supported", srec.class);
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                }
                // The skill object is cast; a buff wrapper's profile is resolved where it fires, so a radius buff
                // keeps its aura passes.
                let cast = skill;
                if scroll {
                    let cd = rec.f32("useDelayTime").unwrap_or(0.0);
                    if cd > 0.0 {
                        caster.cooldowns.insert(key, cd);
                    }
                    // The previous scroll of this type stops.
                    if key.as_str().starts_with("scrolltype:")
                        && let Some(prev) = active.insert(key, cast)
                        && prev != cast
                    {
                        loadout
                            .buffs
                            .list
                            .iter_mut()
                            .filter(|b| b.0 == prev)
                            .for_each(|b| b.2 = 0.0);
                    }
                }
                info!(
                    "used {} → {}",
                    item.base_name.rsplit('/').next().unwrap_or(""),
                    cast.as_str().rsplit('/').next().unwrap_or("")
                );
                // `OneShot_Scroll` / `ItemUsableSkill_Use`: the skill on the user at its own position;
                // `ItemUsableSkill` plays its `useSound`.
                if !scroll && let Some(pak) = rec.str("useSound").filter(|p| !p.is_empty()) {
                    sound.write(gd_game_core::visuals::PlaySound {
                        pak,
                        at: Some(tf.translation),
                    });
                }
                let point = tf.translation;
                procs.write(ProcCast {
                    left_hand: false,
                    caster: e,
                    cast: Casting {
                        skill: cast,
                        level_index: 0,
                        kind,
                        point,
                        target: None,
                        hostile: false,
                        parent: None,
                    },
                });
            }
            "ItemNote" => {
                notes.write(crate::lore::UseNote(item.base_name));
            }
            "ItemTransmuterSet" => {
                sets.write(crate::illusion::UseTransmuteSet(item.base_name));
            }
            "OneShot_SkillUnlock" => {
                if !gd_sim::potions::can_unlock(data.db, &loadout.skills, rec) {
                    info!(
                        "nothing to unlock with {}",
                        item.base_name.rsplit('/').next().unwrap_or("")
                    );
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                }
                gd_sim::potions::apply_unlock(data.db, &mut loadout.skills, rec);
                add_account_unlock(&choice, &save_dir, &item.base_name);
                let tag = if rec.i32("skillLevel").unwrap_or(0) <= 1 {
                    "potion modifier unlocked"
                } else {
                    "potion container upgraded"
                };
                info!("{tag}: {}", item.base_name.rsplit('/').next().unwrap_or(""));
            }
            // `ItemDifficultyUnlock::AllowUse` / `Use`: a Survival (Merit) item in the Crucible when its difficulty is
            // above the greatest survival difficulty (`CompleteSurvivalDifficulty`); a Campaign item outside the
            // Crucible when above the greatest campaign difficulty. A refused item stays.
            "ItemDifficultyUnlock" => {
                let unlocked = match rec.str("difficultyUnlocked") {
                    Some("Elite") => 1,
                    Some("Ultimate") => 2,
                    _ => 0,
                };
                let done = if rec.str("gameMode") == Some("Survival") {
                    choice.survival.is_some()
                        && rt
                            .as_mut()
                            .is_some_and(|rt| rt.story.game.survival.unlock_difficulty(unlocked))
                } else {
                    choice.survival.is_none()
                        && unlock.as_ref().is_some_and(|u| unlocked as usize > u.0)
                };
                if done {
                    info!("difficulty {unlocked} unlocked by an item");
                    if rec.str("gameMode") != Some("Survival") {
                        unlocks.write(DifficultyUnlockUsed {
                            unlocked: unlocked as usize,
                            quests: rec
                                .strs("statQuests")
                                .into_iter()
                                .map(str::to_owned)
                                .collect(),
                        });
                    }
                } else {
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                }
            }
            // `UseItem` → `UsePotionOfType` (the record's cooldown), then `OneShot_Potion::Use`:
            // `Character::TakeBonus` of its bonus fields.
            c if is_potion(c) => {
                let key = scroll_key(rec, Sym::new(&item.base_name));
                if caster.cooldowns.contains_key(key) {
                    info!(
                        "{} is cooling down",
                        item.base_name.rsplit('/').next().unwrap_or("")
                    );
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                }
                let Some((mut cb, pools, _)) = bodies.single_mut() else {
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                };
                let cd = rec.f32("useDelayTime").unwrap_or(0.0);
                if cd > 0.0 {
                    caster.cooldowns.insert(key, cd);
                }
                let f = |k: &str| rec.f32(k).unwrap_or(0.0);
                crate::casting::take_bonus(
                    &profiles,
                    &data,
                    &mut commands,
                    e,
                    &mut cb,
                    &mut caster,
                    pools,
                    (
                        f("bonusLifePoints"),
                        f("bonusLifePercent"),
                        f("bonusLifePercentSlow"),
                        f("bonusManaPercent"),
                    ),
                );
                info!("drank {}", item.base_name.rsplit('/').next().unwrap_or(""));
                stats.write(crate::play_stats::PlayStat::PotionUsed(c.to_owned()));
            }
            // `OneShot_Dye::Use`: a player's base texture becomes `maleTexture` or
            // `femaleTexture` by sex (nothing when that one is empty) and the player's texture-changed flag is
            // set. PORT: not swapped, the dye is used up: no stock record has the class, and the swap needs a
            // saved player texture (gdc `texture`, which the port rewrites from `playerTextures` and ignores on
            // load) the character render reads.
            "OneShot_Dye" => {
                info!(
                    "dyed with {}",
                    item.base_name.rsplit('/').next().unwrap_or("")
                );
            }
            "OneShot_Food" => {
                let Some((mut cb, pools, constitution)) = bodies.single_mut() else {
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                };
                let f = |k: &str| rec.f32(k).unwrap_or(0.0);
                crate::casting::take_bonus(
                    &profiles,
                    &data,
                    &mut commands,
                    e,
                    &mut cb,
                    &mut caster,
                    pools,
                    (
                        f("bonusLifePoints"),
                        f("bonusLifePercent"),
                        f("bonusLifePercentSlow"),
                        f("bonusManaPercent"),
                    ),
                );
                let limit = profiles[cb.profile].sheet.constitution;
                let (pct, pts) = (f("bonusConstitutionPercent"), f("bonusConstitutionPoints"));
                match constitution {
                    Some(mut c) => c.take_bonus(limit, pct, pts),
                    None => {
                        let mut c = Constitution::full(limit, cb.life);
                        c.current = 0.0;
                        c.take_bonus(limit, pct, pts);
                        commands.entity(e).try_put(c);
                    }
                }
                info!("ate {}", item.base_name.rsplit('/').next().unwrap_or(""));
            }
            "ItemDevotionReset" => {
                let Some(d) = devotion.as_mut() else {
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                };
                // `Use` re-tests some-spent.
                if d.points >= d.total {
                    info!("no devotion points to reset");
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                }
                // `DevotionWindow_ResetAll` does nothing in the reclaim mode; the tonic is used all the same.
                if reclaim.as_ref().is_some_and(|r| r.devotion_mode()) {
                    info!("devotion reset skipped: the devotion window is in its reclaim mode");
                } else {
                    reset_devotion(d, &mut loadout, devotion_undo.as_deref_mut());
                    commands.entity(e).try_put(ProfileDirty);
                }
                if let Some(pak) = rec.str("useSound").filter(|p| !p.is_empty()) {
                    sound.write(gd_game_core::visuals::PlaySound {
                        pak,
                        at: Some(tf.translation),
                    });
                }
            }
            // `ItemAttributeReset::Use` re-tests `HasModifierPointsInUse`.
            "ItemAttributeReset" => {
                if !crate::points::attributes_spent(&loadout) {
                    info!("no attribute points to reset");
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                }
                resets.write(crate::points::ResetAttributes);
                if let Some(pak) = rec.str("useSound").filter(|p| !p.is_empty()) {
                    sound.write(gd_game_core::visuals::PlaySound {
                        pak,
                        at: Some(tf.translation),
                    });
                }
            }
            "ItemFactionBooster" | "ItemFactionWarrant" => {
                let ok = gd_rules::faction::Booster::from_record(rec)
                    .zip(factions.as_deref())
                    .is_some_and(|(b, f)| f.booster_allowed(&data, &b));
                if !ok {
                    give_back(&mut commands, &mut inv, &data, at, item, from);
                    continue;
                }
                boosts.write(crate::factions::BoosterUsed(item.base_name));
            }
            _ => {}
        }
    }
    inv.changed();
}

/// A refused use goes back to its cell ([`Inventory::return_used`]), else is thrown down at the player.
fn give_back(
    commands: &mut Commands,
    inv: &mut Inventory,
    data: &GameData,
    at: crate::loot::Receiver,
    item: gd_formats::save::item::Item,
    from: Option<(usize, u32, u32)>,
) {
    if let Err(item) = inv.return_used(item, from) {
        crate::loot::give_item(commands, inv, data, at, item, false);
    }
}

/// `DevotionWindow_ResetAll`: every star skill removed, powers and bindings cleared, the spent points back. The
/// pending undo steps go too (undoing an earlier step would refund past the total).
fn reset_devotion(
    d: &mut crate::devotion::DevotionState,
    loadout: &mut Loadout,
    undo: Option<&mut crate::devotion::DevotionUndo>,
) {
    if let Some(u) = undo {
        u.0.clear();
    }
    let before = loadout.skills.skills.len();
    loadout
        .skills
        .skills
        .retain(|(s, _)| d.data.locate(*s).is_none());
    loadout.skills.touched();
    let removed = before - loadout.skills.skills.len();
    d.points = d.total;
    d.powers.clear();
    d.bindings.clear();
    d.version += 1;
    info!(
        "devotion reset: {removed} stars removed, {} points",
        d.points
    );
}

/// Items used: what reacts to a used item orders after `Use`.
#[derive(crate::prelude::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConsumableStage {
    Use,
}
