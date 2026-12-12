//! The inventor's and blacksmith's transactions: crafting a blueprint, dismantling equipment, salvaging a component
//! or augment, converting a set item. The windows pick what to do and call these.
use crate::prelude::*;
use gd_formats::name::Name;
use gd_formats::save::item::Item;
use gd_game_core::inventory::Inventory;
use gd_game_core::stash::{Stash, count, take};
use gd_sim::items::crafting::Blueprint;

pub const DISMANTLE: &str = "records/ui/inventor/dismantlepanel/dismantle_table.dbr";

/// How many times the player could craft `bp` now (`ItemArtifactFormula::GetMaximumCraftable`): the least of
/// held / needed over the reagents and, when it costs anything, money / cost; no reagents → 0.
pub fn max_craftable(bp: &Blueprint, gold: u64, level: u32, inv: &Inventory, stash: &Stash) -> u32 {
    let Some(by_reagents) = summed_reagents(blueprint_reagents(bp))
        .iter()
        .map(|(names, n)| count(names, inv, stash) / (*n).max(1))
        .min()
    else {
        return 0;
    };
    match bp.cost(level) {
        0 => by_reagents,
        c => by_reagents.min((gold / c).min(u32::MAX as u64) as u32),
    }
}

fn blueprint_reagents(bp: &Blueprint) -> impl Iterator<Item = (&[String], u32)> {
    bp.reagents.iter().map(|(names, n)| (names.as_slice(), *n))
}

/// A recipe's reagents with the counts of a reagent listed more than once summed.
pub(crate) fn summed_reagents<'a, K: PartialEq + ?Sized>(
    reagents: impl IntoIterator<Item = (&'a K, u32)>,
) -> Vec<(&'a K, u32)> {
    let mut need: Vec<(&K, u32)> = Vec::new();
    for (k, n) in reagents {
        match need.iter_mut().find(|(m, _)| *m == k) {
            Some((_, s)) => *s += n,
            None => need.push((k, n)),
        }
    }
    need
}

/// Whether the player can craft `bp` now (gold and every reagent).
pub fn can_craft(bp: &Blueprint, gold: u64, level: u32, inv: &Inventory, stash: &Stash) -> bool {
    gold >= bp.cost(level)
        && summed_reagents(blueprint_reagents(bp))
            .iter()
            .all(|(names, n)| count(names, inv, stash) >= *n)
}

/// Crafts `bp` at `params.player_level`: pays, takes the reagents and puts the made items in the bags.
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn craft(
    data: &gd_game_core::data::GameData,
    enhancement: Option<&str>,
    bp: &Blueprint,
    gold: &mut u64,
    params: &gd_sim::items::LootParams,
    inv: &mut Inventory,
    stash: &mut Stash,
    req: &gd_game_core::inventory::Requirements,
) -> Result<Vec<Item>, &'static str> {
    let level = params.player_level;
    // `BlacksmithWindow::UpdateCraftButton`: disabled unless the formula is valid.
    if !data
        .db
        .get(&bp.record)
        .is_some_and(|r| gd_sim::items::crafting::formula_valid(data.db, r))
    {
        return Err("invalid blueprint");
    }
    if !can_craft(bp, *gold, level, inv, stash) {
        return Err(if *gold < bp.cost(level) {
            "not enough iron bits"
        } else {
            "missing materials"
        });
    }
    let idb = data.db;
    let mut rng = gd_rules::Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
    let mut items = bp.craft(idb, params, enhancement, &mut rng);
    // `CreateArtifactConfigCmd::Execute`: `forcedRelicCompletion` completes a made component
    // (`ItemRelic::MakeComplete`: its `completedRelicLevel`).
    if data
        .db
        .get(&bp.record)
        .is_some_and(|r| r.bool("forcedRelicCompletion"))
    {
        for it in &mut items {
            if let Some(r) = data
                .db
                .get(&it.base_name)
                .filter(|r| r.class == "ItemRelic")
            {
                it.var1 = gd_sim::items::components::shards_needed(r);
            }
        }
    }
    if items.is_empty() {
        return Err("the blueprint made nothing");
    }
    // Room check on a copy of the bags (new cells only, so the real gives, which merge stacks first, fit).
    let mut bags = inv.bags.clone();
    for it in &items {
        let Some(size) = inv.info(it).map(|i| i.size) else {
            return Err("unknown item");
        };
        if !bags.iter_mut().any(|b| b.add(it.clone(), size).is_some()) {
            return Err("no room in the bags");
        }
    }
    *gold -= bp.cost(level);
    for (names, n) in &bp.reagents {
        take(names, *n, inv, stash);
    }
    for it in &items {
        if let Err(it) = inv.give(it.clone(), false, req) {
            if inv.held.is_none() {
                inv.held = Some(it);
            } else {
                error!("craft: no room for {} after the room check", it.base_name);
            }
        }
    }
    Ok(items)
}

pub fn dismantle_cost(table: &gd_formats::arz::Record, item_level: u32) -> u64 {
    table
        .str("dismantleCost")
        .and_then(|e| gd_sim::stats::record_expr(table, "dismantleCost", e))
        .map_or(0.0, |e| {
            e.eval(&|n| {
                n.eq_ignore_ascii_case("itemLevel")
                    .then_some(item_level as f32)
            })
        })
        .max(0.0) as u64
}

/// The salvage cost of an item (`EnchanterRecoveryConfigCmd::Execute`): `gameengine.dbr` `enchanterRecoveryFactor`
/// × `Item::GetItemCost` (with its component and augment), truncated.
pub fn salvage_cost(
    data: &gd_game_core::data::GameData,
    idb: &gd_formats::vfs::Database,
    item: &Item,
) -> u64 {
    let factor = data
        .db
        .get("records/game/gameengine.dbr")
        .and_then(|e| e.f32("enchanterRecoveryFactor"))
        .unwrap_or(0.05);
    (factor * gd_sim::items::resolve::item_cost(idb, item) as f32) as u64
}

/// Why the Inventor's dismantle or convert did nothing (logged only): the engine sends no UI notification either, a
/// refused action's button is not enabled there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    Locked,
    NotEquipment,
    NotSet,
    UnknownItem,
    NoTable,
    /// `blacklistedSets`.
    Blacklisted,
    NoRecipe,
    Cost(u64),
    /// Too few of a reagent (record, count needed); Dynamite for dismantling.
    Missing(String, u32),
    /// The formula made nothing (the game logs "Item Set Formula (%s) failed").
    NoResult,
}

/// Dismantles `item`: equipment only, `unlocked` (the story's token), its cost in iron bits and one Dynamite; gives
/// the scrap (`itemWeights` picks its count, `UIEnchanterDismantleTab::RollBonus`) and the item's component back,
/// else a bonus roll of its `ascendantItemBonus` (an ascendant item) or of its rarity's entry
/// (`EnchanterDismantleConfigCmd::Execute` hands the items out). `Ok`: the cost and the results; `Err`: why not and
/// the item back.
#[allow(clippy::too_many_arguments)] // the engine system params
#[allow(clippy::result_large_err)] // cold crafting path; the error carries the item
pub fn dismantle_item(
    data: &gd_game_core::data::GameData,
    item: Item,
    unlocked: bool,
    params: &gd_sim::items::LootParams,
    gold: &mut u64,
    inv: &mut Inventory,
    stash: &mut Stash,
) -> Result<(u64, Dismantled), (Refusal, Item)> {
    let Some(table) = data.db.get(DISMANTLE) else {
        return Err((Refusal::NoTable, item));
    };
    let dynamite = data
        .db
        .get("records/game/gameengine.dbr")
        .and_then(|e| e.str("dynamite").map(str::to_owned))
        .unwrap_or_default();
    let idb = data.db;
    let resolved = gd_sim::items::resolve(idb, &item);
    let cost = dismantle_cost(table, resolved.as_ref().map_or(1, |r| r.item_level));
    let names = vec![dynamite.clone()];
    let why = if !unlocked {
        Some(Refusal::Locked)
    } else if resolved
        .as_ref()
        .is_none_or(|r| !gd_sim::items::resolve::is_equipment_class(r.class))
    {
        Some(Refusal::NotEquipment)
    } else if *gold < cost {
        Some(Refusal::Cost(cost))
    } else if count(&names, inv, stash) == 0 {
        Some(Refusal::Missing(dynamite, 1))
    } else {
        None
    };
    if let Some(w) = why {
        return Err((w, item));
    }
    *gold -= cost;
    take(&names, 1, inv, stash);
    let mut rng = gd_rules::Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
    let mut out = Dismantled::default();
    let weights: Vec<u32> = table
        .f32s("itemWeights")
        .iter()
        .map(|w| *w as u32)
        .collect();
    let sum: u32 = weights.iter().sum();
    // `UIEnchanterDismantleTab::RollBonus`: the scrap count is one more than the index of the weight the roll
    // (0..=sum) falls in, 0 when it is past them all; `EnchanterDismantleConfigCmd::Execute` gives the first scrap
    // whatever the count.
    let roll = rng.next() % (sum + 1);
    let mut acc = 0;
    let count = weights
        .iter()
        .position(|w| {
            acc += w;
            roll < acc
        })
        .map_or(0, |i| i as u32 + 1);
    if let Some(scrap) = table.str("itemGenerated") {
        out.scrap = Some(Item {
            base_name: scrap.into(),
            seed: gd_game_core::rng::u32(1..0x7FFF_FFFF),
            stack_count: count.max(1),
            ..Default::default()
        });
    }
    if !item.relic_name.is_empty() {
        out.bonus = Some(Item {
            base_name: item.relic_name,
            relic_bonus: item.relic_bonus,
            seed: item.relic_seed,
            stack_count: 1,
            ..Default::default()
        });
    } else if let Some(r) = &resolved {
        // An ascendant item (`ItemEquipment::HasAscendantBonus`) uses `ascendantItemBonus`, any other the entry of
        // its rarity; other classes get no bonus.
        let key = if !item.ascendant_name.is_empty() {
            Some("ascendant")
        } else {
            match gd_sim::items::loot::rarity(r) {
                gd_sim::items::Classification::Common => Some("common"),
                gd_sim::items::Classification::Magical => Some("magic"),
                gd_sim::items::Classification::Rare => Some("rare"),
                gd_sim::items::Classification::Epic => Some("epic"),
                gd_sim::items::Classification::Legendary => Some("legendary"),
                _ => None,
            }
        };
        let chance = key
            .and_then(|key| table.f32(&format!("{key}ItemBonusWeight")))
            .unwrap_or(0.0);
        if chance > 0.0
            && rng.unit() * 100.0 <= chance
            && let Some(t) = key.and_then(|key| table.str(&format!("{key}ItemBonus")))
        {
            out.bonus =
                gd_sim::items::loot::roll_table(idb, t, params, &mut rng).map(|r| r.to_item());
        }
    }
    for o in out.scrap.iter().chain(&out.bonus) {
        info!(
            "dismantle: got {} x{}",
            o.base_name.rsplit('/').next().unwrap_or(""),
            o.stack_count
        );
    }
    Ok((cost, out))
}

/// What a dismantle gives: the scrap (result box 1) and the bonus roll or the returned component (box 2).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dismantled {
    pub scrap: Option<Item>,
    pub bonus: Option<Item>,
}

/// A dismantle's results for the dismantle tab's take-only result boxes (`GameUIInterface::SetDismantleResult1` /
/// `2`); the window keeps them and, when the tab is not shown, gives them back with `InvRequest::Stow`.
#[derive(Message, Clone, Debug)]
pub struct DismantleResult(pub Dismantled);

/// Puts a dismantle's results into the tab's result boxes `[dismantleBox1, dismantleBox2]`, returning what has to go
/// back to the player. `DismantleTab_SetResult1`: box 1 empty takes the scrap, else its item grows by it (scrap
/// stacks across dismantles). Box 2 is set, no merge. PORT: box 1 holding another record, or box 2 holding an item,
/// gives the old item back (the base box's set is not traced).
pub fn receive_dismantled(boxes: &mut [Option<Item>; 2], d: Dismantled) -> Vec<Item> {
    let mut back = Vec::new();
    if let Some(scrap) = d.scrap {
        match &mut boxes[0] {
            Some(old) if old.base_name.eq_ignore_ascii_case(&scrap.base_name) => {
                old.stack_count += scrap.stack_count.max(1);
            }
            slot => back.extend(slot.replace(scrap)),
        }
    }
    if let Some(bonus) = d.bonus {
        back.extend(boxes[1].replace(bonus));
    }
    back
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SalvageKind {
    /// Keep the item, destroy its component.
    KeepItem,
    /// Keep the component, destroy the item.
    KeepAddon,
    /// Remove the augment.
    RemoveAugment,
}

/// Salvages `item` for its cost; `Ok`: the cost and the items that did not fit the bags (they stay in the slot);
/// `Err`: the item back.
#[allow(clippy::result_large_err)] // cold crafting path; the error carries the item
pub fn salvage_item(
    data: &gd_game_core::data::GameData,
    mut item: Item,
    which: SalvageKind,
    gold: &mut u64,
    inv: &mut Inventory,
    req: &gd_game_core::inventory::Requirements,
) -> Result<(u64, Vec<Item>), Item> {
    let idb = data.db;
    let cost = salvage_cost(data, idb, &item);
    let has_relic = !item.relic_name.is_empty();
    let has_augment = !item.augment_name.is_empty();
    let ok = *gold >= cost
        && match which {
            SalvageKind::RemoveAugment => has_augment,
            _ => has_relic,
        };
    if !ok {
        return Err(item);
    }
    *gold -= cost;
    let mut out = Vec::new();
    match which {
        SalvageKind::KeepAddon => {
            out.push(Item {
                base_name: item.relic_name,
                relic_bonus: item.relic_bonus,
                seed: item.relic_seed,
                var1: item.var1,
                stack_count: 1,
                ..Default::default()
            });
        }
        _ => {
            if which == SalvageKind::KeepItem || !has_augment {
                item.relic_name = Name::EMPTY;
                item.relic_bonus = Name::EMPTY;
                item.relic_seed = 0;
            }
            item.augment_name = Name::EMPTY;
            item.augment_seed = 0;
            item.unk_augment = 0;
            out.push(item);
        }
    }
    let mut left = Vec::new();
    for o in out {
        info!(
            "salvage: gave back {}",
            o.base_name.rsplit('/').next().unwrap_or("")
        );
        if inv.give(o.clone(), false, req).is_err() {
            left.push(o);
        }
    }
    inv.changed();
    Ok((cost, left))
}

fn has_token(rt: &gd_game_core::story::StoryRuntime, token: &str) -> bool {
    rt.story
        .player
        .tokens
        .iter()
        .any(|t| t.eq_ignore_ascii_case(token))
}

/// `MainPlayerCanUseDismantle`: the table's `dismantleToken` story token (unlocked without a story).
pub fn dismantle_unlocked(
    data: &gd_game_core::data::GameData,
    rt: Option<&gd_game_core::story::StoryRuntime>,
) -> bool {
    let token = data
        .db
        .get(DISMANTLE)
        .and_then(|t| t.str("dismantleToken").map(str::to_owned))
        .unwrap_or_else(|| "DISMANTLING_UNLOCKED".to_owned());
    rt.is_none_or(|r| has_token(r, &token))
}

/// `MainPlayerCanUseConvert`: the `gameengine.dbr` `convertToken` story token (unlocked without a story).
pub fn convert_unlocked(
    data: &gd_game_core::data::GameData,
    rt: Option<&gd_game_core::story::StoryRuntime>,
) -> bool {
    let token = data
        .db
        .get("records/game/gameengine.dbr")
        .and_then(|t| t.str("convertToken").map(str::to_owned))
        .unwrap_or_else(|| "CONVERTING_UNLOCKED".to_owned());
    rt.is_none_or(|r| has_token(r, &token))
}

/// `UIEnchanterConvertTab::CanAcceptItem`: equipment whose record has an `itemSetName`.
pub fn convert_accepts(idb: &gd_formats::vfs::Database, item: &Item) -> Result<(), String> {
    match gd_sim::items::resolve(idb, item) {
        Some(r)
            if gd_sim::items::resolve::is_equipment_class(r.class)
                && r.item_set.is_some_and(|s| !s.is_empty()) =>
        {
            Ok(())
        }
        _ => Err("Only set items can be converted".to_owned()),
    }
}

/// The item slot of the Inventor's tabs and the Runekeeper's window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotBox {
    Ascension,
    Recover,
    Reroll,
    Convert,
    Dismantle,
}

/// Whether the slot takes the item (`UIEnchanterRerollTab::AcceptsItem`; the dismantle slot only needs equipment,
/// PORT: the game's hint says "greater than common quality" but its bonus table has a common row). `Err`: the
/// refusal text.
pub fn slot_accepts(
    idb: &gd_formats::vfs::Database,
    slot: SlotBox,
    item: &Item,
) -> Result<(), String> {
    let equipment = |what: &str| match gd_sim::items::resolve(idb, item) {
        Some(r) if gd_sim::items::resolve::is_equipment_class(r.class) => Ok(()),
        _ => Err(format!("Only equipment can be {what}")),
    };
    match slot {
        SlotBox::Ascension => crate::reroll::accepts(idb, item, true),
        SlotBox::Recover => equipment("salvaged"),
        SlotBox::Reroll => crate::reroll::accepts(idb, item, false),
        SlotBox::Convert => convert_accepts(idb, item),
        SlotBox::Dismantle => equipment("dismantled"),
    }
}

/// The dismantle prompt applies (`DismantleTab::OnButton`): the item has a component or is Epic / Legendary.
pub fn dismantle_warns(idb: &gd_formats::vfs::Database, item: &Item) -> bool {
    use gd_sim::items::resolve::Classification;
    !item.relic_name.is_empty()
        || gd_sim::items::resolve(idb, item).is_some_and(|r| {
            matches!(
                r.classification,
                Classification::Epic | Classification::Legendary
            )
        })
}

/// The convert formula for the item (`random`: the random-set mode; a Legendary item then uses the legendary
/// formula).
pub fn convert_formula(
    data: &gd_game_core::data::GameData,
    idb: &gd_formats::vfs::Database,
    item: &Item,
    random: bool,
) -> Option<gd_sim::items::convert::SetFormula> {
    let table = data.db.get(gd_sim::items::convert::TABLE)?;
    let legendary = gd_sim::items::resolve(idb, item)
        .is_some_and(|r| r.classification == gd_sim::items::Classification::Legendary);
    let name = gd_sim::items::convert::formula_record(table, random, legendary)?;
    data.db
        .get(name)
        .map(|r| gd_sim::items::convert::SetFormula::load(name, r))
}

/// The cost and reagents of converting the item at `level`.
pub fn convert_plan(
    data: &gd_game_core::data::GameData,
    idb: &gd_formats::vfs::Database,
    item: &Item,
    random: bool,
    level: u32,
) -> Option<crate::reroll::Plan> {
    let f = convert_formula(data, idb, item, random)?;
    Some(crate::reroll::Plan {
        cost: f.cost(level),
        reagents: f.reagents,
    })
}

/// Converts `item` into another set piece: `unlocked` (the story's token), not a `blacklistedSets` set, the
/// formula's money and reagents. `Ok`: the cost and the new item, which goes into the tab's slot
/// (`UIEnchanterConvertTab::SetResultItem`), so full bags never matter. `Err`: why not and the item back.
#[allow(clippy::too_many_arguments)] // the engine system params
#[allow(clippy::result_large_err)] // cold crafting path; the error carries the item
pub fn convert_item(
    data: &gd_game_core::data::GameData,
    item: Item,
    random: bool,
    unlocked: bool,
    level: u32,
    gold: &mut u64,
    inv: &mut Inventory,
    stash: &mut Stash,
) -> Result<(u64, Item), (Refusal, Item)> {
    let idb = data.db;
    if !unlocked {
        return Err((Refusal::Locked, item));
    }
    if convert_accepts(idb, &item).is_err() {
        return Err((Refusal::NotSet, item));
    }
    let Some(r) = gd_sim::items::resolve(idb, &item) else {
        return Err((Refusal::UnknownItem, item));
    };
    let set = r.item_set.unwrap_or_default();
    let Some(table) = data.db.get(gd_sim::items::convert::TABLE) else {
        return Err((Refusal::NoTable, item));
    };
    if gd_sim::items::convert::blacklisted(table, set) {
        // The game's `tagConvertBlacklist` dialog.
        return Err((Refusal::Blacklisted, item));
    }
    let Some(f) = convert_formula(data, idb, &item, random) else {
        return Err((Refusal::NoRecipe, item));
    };
    let cost = f.cost(level);
    if *gold < cost {
        return Err((Refusal::Cost(cost), item));
    }
    if let Some((n, q)) = summed_reagents(f.reagents.iter().map(|(n, q)| (n, *q)))
        .into_iter()
        .find(|(n, q)| count(core::slice::from_ref(*n), inv, stash) < *q)
    {
        return Err((Refusal::Missing(n.clone(), q), item));
    }
    let mut rng = gd_rules::Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
    let Some(name) =
        gd_sim::items::convert::convert(idb, &f, &item.base_name, set, r.item_level, &mut rng)
    else {
        return Err((Refusal::NoResult, item));
    };
    *gold -= cost;
    for (n, q) in &f.reagents {
        take(core::slice::from_ref(n), *q, inv, stash);
    }
    let made = Item {
        base_name: name.into(),
        seed: gd_game_core::rng::u32(1..0x7FFF_FFFF),
        stack_count: 1,
        ..Default::default()
    };
    info!(
        "convert: {} -> {}",
        item.base_name.rsplit('/').next().unwrap_or(""),
        made.base_name.rsplit('/').next().unwrap_or("")
    );
    inv.changed();
    Ok((cost, made))
}

/// `MainPlayerCanUseReroll`: the `gameengine.dbr` `rerollToken` story token (exact match; unlocked when the record
/// names none, locked without a story).
pub fn reroll_unlocked(
    data: &gd_game_core::data::GameData,
    rt: Option<&gd_game_core::story::StoryRuntime>,
) -> bool {
    let token = data
        .db
        .get("records/game/gameengine.dbr")
        .and_then(|r| r.str("rerollToken").map(str::to_owned))
        .unwrap_or_default();
    token.is_empty() || rt.is_some_and(|r| r.story.player.tokens.contains(&token))
}

/// The inventor's, blacksmith's and enchanter's requests; [`apply_inventor`] applies them and answers with a
/// [`SlotReturn`].
pub struct CraftingPlugin;

impl Plugin for CraftingPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<CraftRequest>()
            .add_message::<DismantleRequest>()
            .add_message::<DismantleResult>()
            .add_message::<SalvageRequest>()
            .add_message::<ConvertRequest>()
            .add_message::<SlotReturn>()
            .add_systems(
                Update,
                apply_inventor
                    .run_if(resource_exists::<Inventory>)
                    .run_if(resource_exists::<Stash>)
                    .run_if(resource_exists::<gd_game_core::progress::PlayerProgress>)
                    .run_if(resource_exists::<gd_game_core::data::GameData>)
                    .after(gd_game_core::inventory::InventorySet)
                    .before(gd_game_core::player::PlayerSet),
            );
        #[cfg(feature = "dev")]
        app.add_message::<StageItem>();
    }
}

/// Craft `bp` (`enhancement`: the crafter's).
#[derive(Message, Clone, Debug)]
pub struct CraftRequest {
    pub bp: Blueprint,
    pub enhancement: Option<String>,
}

#[derive(Message, Clone, Debug)]
pub struct DismantleRequest(pub Item);

#[derive(Message, Clone, Debug)]
pub struct SalvageRequest {
    pub item: Item,
    pub kind: SalvageKind,
}

/// `random`: another set (else the same); `test`: the `GD_CONVERT` hook (the token is not needed).
#[derive(Message, Clone, Debug)]
pub struct ConvertRequest {
    pub item: Item,
    pub random: bool,
    #[cfg(feature = "dev")]
    pub test: bool,
}

/// Which bag item a test hook wants in the window's slot.
#[cfg(feature = "dev")]
#[derive(Clone, Debug)]
pub enum Stage {
    /// The first bag item whose record name contains this (empty: the first).
    Contains(String),
    /// The first item the convert tab takes; its formula's money and reagents are added to the player.
    Convertible { random: bool },
}

/// Test hooks: takes a bag item out for the window's slot; the answer is a [`SlotReturn`] with `go` as given.
#[cfg(feature = "dev")]
#[derive(Message, Clone, Debug)]
pub struct StageItem {
    pub which: Stage,
    pub go: bool,
}

/// The item that goes back into the slot (None: the slot stays empty) and `go` for a staged item.
#[derive(Message, Clone, Debug, Default)]
pub struct SlotReturn {
    pub item: Option<Item>,
    pub go: bool,
}

#[allow(clippy::too_many_arguments)] // the engine system params
#[inline(never)]
fn apply_inventor(
    mut craft_msgs: MessageReader<CraftRequest>,
    mut dismantle_msgs: MessageReader<DismantleRequest>,
    mut salvage_msgs: MessageReader<SalvageRequest>,
    mut convert_msgs: MessageReader<ConvertRequest>,
    #[cfg(feature = "dev")] mut stage_msgs: MessageReader<StageItem>,
    (mut back, mut results, mut stats): (
        MessageWriter<SlotReturn>,
        MessageWriter<DismantleResult>,
        MessageWriter<crate::play_stats::PlayStat>,
    ),
    data: Res<gd_game_core::data::GameData>,
    mut inv: ResMut<Inventory>,
    mut stash: ResMut<Stash>,
    mut progress: ResMut<gd_game_core::progress::PlayerProgress>,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    session: crate::session::Session,
    players: Query<&gd_game_core::inventory::Requirements, With<gd_game_core::player::Player>>,
) {
    let Some(req) = players.single() else {
        return;
    };
    let level = progress.progress.level.max(1) as u32;
    #[cfg(feature = "dev")]
    for m in stage_msgs.read() {
        let idb = data.db;
        let found = inv.bags.iter_mut().find_map(|b| {
            let i = b.items.iter().position(|p| match &m.which {
                Stage::Contains(s) => p.item.base_name.contains(s.as_str()),
                Stage::Convertible { .. } => convert_accepts(idb, &p.item).is_ok(),
            })?;
            Some(b.items.remove(i))
        });
        let Some(p) = found else { continue };
        if let Stage::Convertible { random } = m.which
            && let Some(plan) = convert_plan(&data, idb, &p.item, random, level)
        {
            crate::loot::add_gold(&mut progress.gold, plan.cost as i64);
            for (r, q) in &plan.reagents {
                for _ in 0..*q {
                    inv.add_to_bags(Item {
                        base_name: r.as_str().into(),
                        stack_count: 1,
                        seed: 1,
                        ..Default::default()
                    });
                }
            }
        }
        inv.changed();
        back.write(SlotReturn {
            item: Some(p.item),
            go: m.go,
        });
    }
    for m in craft_msgs.read() {
        let r = &m.bp;
        let mut gold = progress.gold;
        match craft(
            &data,
            m.enhancement.as_deref(),
            r,
            &mut gold,
            &session.loot(level, level),
            &mut inv,
            &mut stash,
            req,
        ) {
            Ok(items) => {
                progress.gold = gold;
                stats.write(crate::play_stats::PlayStat::Crafted(items[0].base_name));
                let names: Vec<String> = items
                    .iter()
                    .map(|i| {
                        format!(
                            "{} [{}]",
                            i.base_name.rsplit('/').next().unwrap_or(""),
                            i.modifier_name.rsplit('/').next().unwrap_or("")
                        )
                    })
                    .collect();
                info!("crafting: made {names:?} for {}", r.cost(level));
            }
            Err(e) => info!(
                "crafting: cannot craft {}: {e}",
                r.record.rsplit('/').next().unwrap_or("")
            ),
        }
        back.write(SlotReturn::default());
    }
    for DismantleRequest(item) in dismantle_msgs.read() {
        let unlocked = dismantle_unlocked(&data, rt.as_deref());
        let mut ret = SlotReturn::default();
        match dismantle_item(
            &data,
            item.clone(),
            unlocked,
            &session.loot(level, level),
            &mut progress.gold,
            &mut inv,
            &mut stash,
        ) {
            Ok((cost, out)) => {
                info!("dismantle: for {cost} iron bits");
                results.write(DismantleResult(out));
            }
            Err((why, item)) => {
                info!("dismantle: refused, {why:?}");
                ret.item = Some(item);
            }
        }
        back.write(ret);
    }
    for m in salvage_msgs.read() {
        let mut ret = SlotReturn::default();
        match salvage_item(
            &data,
            m.item.clone(),
            m.kind,
            &mut progress.gold,
            &mut inv,
            req,
        ) {
            Ok((cost, left)) => {
                info!("salvage: for {cost} iron bits");
                ret.item = left.into_iter().next();
            }
            Err(item) => ret.item = Some(item),
        }
        back.write(ret);
    }
    for m in convert_msgs.read() {
        let unlocked = convert_unlocked(&data, rt.as_deref());
        #[cfg(feature = "dev")]
        let unlocked = m.test || unlocked;
        let mut ret = SlotReturn::default();
        match convert_item(
            &data,
            m.item.clone(),
            m.random,
            unlocked,
            level,
            &mut progress.gold,
            &mut inv,
            &mut stash,
        ) {
            Ok((cost, made)) => {
                info!("convert: for {cost} iron bits");
                ret.item = Some(made);
            }
            Err((why, item)) => {
                info!("convert: refused, {why:?}");
                ret.item = Some(item);
            }
        }
        back.write(ret);
    }
}
