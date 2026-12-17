//! The account's stash, blacksmith materials and learned blueprints. A hardcore character uses the
//! `.gsh` shared files ([`shared_path`], `GameEngine::GetSharedSavePath`); a new transfer file gets
//! [`LOADED_EXPANSIONS`].
//!
//! Move reagents ([`DepositReagents`]): `PlayerInventoryCtrl::DepositReagents` (Game.dll) runs
//! `InventorySack::DepositSackIntoReagents` on every bag (not worn items): each `craftingMaterial`
//! item goes into the material storage (`GameEngine::AddItemToReagents`: keyed by record, no
//! capacity) and leaves the sack, and `reagents.gst` is written at once (`gd_game::save`).
//!
//! PORT: a shared store the save will not write ([`SharedFiles::accepts`]) refuses deposits like a
//! refused transfer ([`QuickActionError`]), so nothing goes where it would be lost; taking out stays
//! allowed. The per-character map files (`quests.gdd`, `conversations.gdd`, `map.fow`) get the same
//! guard ([`read_guarded`]): an unreadable one is set aside to `.bak` and never rewritten from empty.
use crate::inventory::Inventory;
use crate::prelude::*;
use gd_formats::inventory::{Footprint, Sack};
use gd_formats::save::Shared;
use gd_formats::save::item::Item;

pub struct Stash {
    pub pages: Vec<Sack<Item>>,
    pub transfer: Vec<Sack<Item>>,
    /// The loaded `transfer.gst` (header kept when saving).
    pub transfer_file: gd_formats::save::gst::Transfer,
    pub materials: gd_formats::save::gst::Reagents,
    pub formulas: gd_formats::save::tagged::Tagged,
    /// Stash items that found no cell on load, `true` = transfer stash: written back at their saved
    /// page and cell.
    pub unplaced: Vec<(bool, crate::inventory::Unplaced)>,
    /// Per page, the layout its sort button starts with, `[personal, transfer]` (`StashTab.sortCounts`).
    /// Never saved.
    pub sort_layouts: [Vec<u32>; 2],
}
anvil_ecs::resources!(Stash);

impl Stash {
    pub fn learn(&mut self, record: &str) -> bool {
        self.formulas.learn_formula(record)
    }

    pub fn view_mut(&mut self, transfer: bool) -> &mut Vec<Sack<Item>> {
        if transfer {
            &mut self.transfer
        } else {
            &mut self.pages
        }
    }

    pub fn view(&self, transfer: bool) -> &[Sack<Item>] {
        if transfer {
            &self.transfer
        } else {
            &self.pages
        }
    }
}

pub fn matches(names: &[impl AsRef<str>], item: &Item) -> bool {
    names
        .iter()
        .any(|n| n.as_ref().eq_ignore_ascii_case(&item.base_name))
}

/// How many of a reagent the player has, everywhere it can be taken from.
pub fn count(names: &[impl AsRef<str>], inv: &Inventory, stash: &Stash) -> u32 {
    let sacks = inv.bags.iter().chain(&stash.pages).chain(&stash.transfer);
    let items: u32 = sacks
        .flat_map(|s| &s.items)
        .filter(|p| matches(names, &p.item))
        .map(|p| p.item.stack_count.max(1))
        .sum();
    let stored: u32 = stash
        .materials
        .entries
        .iter()
        .filter(|e| {
            names
                .iter()
                .any(|n| n.as_ref().eq_ignore_ascii_case(&e.record))
        })
        .map(|e| e.count)
        .sum();
    items + stored
}

/// [`count`] of one reagent record; without a loaded stash (headless sessions) the bags alone.
pub fn held(record: &String, inv: &Inventory, stash: Option<&Stash>) -> u32 {
    stash.map_or_else(
        || inv.count_by_record(record),
        |s| count(core::slice::from_ref(record), inv, s),
    )
}

pub fn take_from_sack(
    names: &[impl AsRef<str>],
    left: &mut u32,
    sack: &mut gd_formats::inventory::Sack<Item>,
) {
    sack.items.retain_mut(|p| {
        if *left == 0 || !matches(names, &p.item) {
            return true;
        }
        let n = p.item.stack_count.max(1).min(*left);
        *left -= n;
        p.item.stack_count = p.item.stack_count.max(1) - n;
        p.item.stack_count > 0
    });
}

pub fn store_material(m: &mut gd_formats::save::gst::Reagents, record: &str, n: u32) {
    match m
        .entries
        .iter_mut()
        .find(|e| e.record.eq_ignore_ascii_case(record))
    {
        Some(e) => e.count += n,
        None => m.entries.push(gd_formats::save::gst::Reagent {
            block_id: 0,
            record: record.to_owned(),
            count: n,
        }),
    }
}

/// Takes `n` of a reagent (`CreateArtifactConfigCmd::TakeReagents` order).
pub fn take(names: &[impl AsRef<str>], n: u32, inv: &mut Inventory, stash: &mut Stash) {
    let mut left = n;
    for b in &mut inv.bags {
        take_from_sack(names, &mut left, b);
    }
    for e in &mut stash.materials.entries {
        if left > 0
            && names
                .iter()
                .any(|m| m.as_ref().eq_ignore_ascii_case(&e.record))
        {
            let k = e.count.min(left);
            e.count -= k;
            left -= k;
        }
    }
    stash.materials.entries.retain(|e| e.count > 0);
    for p in stash.pages.iter_mut().chain(stash.transfer.iter_mut()) {
        take_from_sack(names, &mut left, p);
    }
    inv.changed();
}

pub const STASH_W: u32 = 10;

pub const STASH_H: u32 = 19;

/// The expansion flags a shared file is written with (`GameEngine::WritePlayerTransfer`: 1 / 2 / 4
/// for `IsExpansion1/2/3Loaded`). PORT: the port always mounts all three.
pub const LOADED_EXPANSIONS: u8 = 7;

/// Where an account-wide file ([`Shared`]) is read from: the shared folder (`Choice::shared_save_dir`)
/// of the loaded character's save tree, else the port's. Always written to the port's.
pub fn shared_path(
    choice: &crate::session::Choice,
    save_dir: &crate::session::SaveDir,
    file: Shared,
) -> String {
    let in_tree = |root: &crate::session::SaveDir| choice.shared_file(root, file);
    choice
        .save
        .as_ref()
        .and_then(|p| anvil_platform::path::parent(p))
        .and_then(anvil_platform::path::parent)
        .and_then(anvil_platform::path::parent)
        .map(|d| in_tree(&crate::session::SaveDir(d.to_owned())))
        .filter(|p| anvil_platform::fs::exists(p))
        .unwrap_or_else(|| in_tree(save_dir))
}

/// Save files this process must not write: a shared store or per-character map file that could not
/// be read and could not be moved aside either. Keyed by the write target and refreshed by every
/// read, so it needs no session reset.
#[derive(Default)]
pub struct SharedFiles {
    blocked: Vec<String>,
}
anvil_ecs::resources!(SharedFiles);

impl SharedFiles {
    pub fn writable(&self, target: &str) -> bool {
        !self.blocked.iter().any(|p| p == target)
    }

    /// The store of `file` takes deposits: only while the save writes it.
    pub fn accepts(
        &self,
        choice: &crate::session::Choice,
        save_dir: &crate::session::SaveDir,
        file: Shared,
    ) -> bool {
        self.writable(&choice.shared_file(save_dir, file))
    }
}

pub fn read_shared<T>(
    shared: &mut SharedFiles,
    choice: &crate::session::Choice,
    save_dir: &crate::session::SaveDir,
    file: Shared,
    parse: impl FnOnce(&[u8]) -> anvil_platform::error::Result<T>,
) -> Option<T> {
    let path = shared_path(choice, save_dir, file);
    let target = choice.shared_file(save_dir, file);
    read_guarded(shared, &path, &target, parse)
}

/// Reads `path` under the save guard. `None` = start from a new empty file. An existing file that
/// cannot be read or parsed has its write `target` renamed to `<file>.bak` (`.bak1`, ...) first; if
/// that fails the target is blocked ([`SharedFiles`]). Deliberate deviation: `GameEngine::LoadPlayerTransfer` treats
/// an unreadable file (`SaveManager::DirectRead` failing, a bad header or `GameEngine::ReadPlayerTransfer` failing) like a
/// missing one, sets the save-enabled flag and overwrites it with an empty store at the next save; no backup.
pub fn read_guarded<T>(
    files: &mut SharedFiles,
    path: &str,
    target: &str,
    parse: impl FnOnce(&[u8]) -> anvil_platform::error::Result<T>,
) -> Option<T> {
    files.blocked.retain(|p| p != target);
    let error = match anvil_platform::fs::read(path) {
        Ok(bytes) => match parse(&bytes) {
            Ok(v) => return Some(v),
            Err(e) => e,
        },
        Err(e) if e.kind() == anvil_platform::fs::ErrorKind::NotFound => return None,
        Err(e) => e.into(),
    };
    error!(path, ": unreadable (", error, ")");
    match set_aside(target) {
        Ok(Some(bak)) => error!(
            target,
            " kept as ", bak, "; this session starts a new empty file"
        ),
        Ok(None) => {}
        Err(e) => {
            error!(
                target,
                " could not be set aside (", e, "): it will not be written this session"
            );
            files.blocked.push(target.to_owned());
        }
    }
    None
}

/// Renames an existing `target` to the first free `<name>.bak`, `.bak1`, ...; `None` when there is none.
fn set_aside(target: &str) -> anvil_platform::fs::Result<Option<String>> {
    if !anvil_platform::fs::exists(target) {
        return Ok(None);
    }
    let mut bak = format!(target, ".bak");
    let mut n = 0u32;
    while anvil_platform::fs::exists(&bak) {
        n += 1;
        bak = format!(target, ".bak", n);
    }
    anvil_platform::fs::rename(target, &bak)?;
    Ok(Some(bak))
}

/// File sacks to stash pages; items no page holds go to `unplaced` flagged `transfer`.
pub fn to_pages(
    sacks: &[gd_formats::save::item::StashSack],
    inv: &mut Inventory,
    transfer: bool,
    unplaced: &mut Vec<(bool, crate::inventory::Unplaced)>,
) -> Vec<Sack<Item>> {
    let mut pages: Vec<Sack<Item>> = sacks
        .iter()
        .map(|s| {
            let (w, h) = page_size(s.width, s.height, transfer);
            Sack::new(w, h, true)
        })
        .collect();
    let saved = sacks.iter().enumerate().flat_map(|(sack, s)| {
        s.items.iter().map(move |it| crate::inventory::Unplaced {
            sack,
            // Saturating: a negative or NaN coordinate is 0, a huge one is outside the grid.
            x: it.x as u32,
            y: it.y as u32,
            item: it.item.clone(),
        })
    });
    let what = if transfer { "transfer stash" } else { "stash" };
    let left = crate::inventory::place_saved(inv, what, &mut pages, saved);
    unplaced.extend(left.into_iter().map(|u| (transfer, u)));
    pages
}

/// The page size of a file sack: a zero dimension is the default page (the engine writes a fresh
/// character's empty stash sack as 0×0). A 1×1 personal page is healed to the default too; a transfer
/// page keeps its saved size. PORT: the engine's reading of a 0 / 1×1 sack is not traced.
fn page_size(width: u32, height: u32, transfer: bool) -> (u32, u32) {
    let w = if width == 0 { STASH_W } else { width };
    let h = if height == 0 { STASH_H } else { height };
    if !transfer && w == 1 && h == 1 {
        (STASH_W, STASH_H)
    } else {
        (w, h)
    }
}

/// Move every crafting material from the bags into the material storage.
#[derive(Clone, Copy)]
pub struct DepositReagents;
anvil_ecs::messages!(DepositReagents);

pub fn deposit_reagents_now(
    db: &gd_formats::vfs::Database,
    inv: &mut Inventory,
    stash: &mut Stash,
) -> usize {
    let mut moved = 0;
    for bag in &mut inv.bags {
        bag.items.retain(|p| {
            let material = db
                .get(&p.item.base_name)
                .is_some_and(|r| r.i32("craftingMaterial").unwrap_or(0) != 0);
            if material {
                store_material(
                    &mut stash.materials,
                    &p.item.base_name,
                    p.item.stack_count.max(1),
                );
                moved += 1;
            }
            !material
        });
    }
    if moved > 0 {
        inv.changed();
    }
    moved
}

/// Stash pages back to file sacks, keeping each old sack's id, flags and name; `unplaced` items go
/// back to their saved cell.
pub fn to_sacks<'a>(
    old: &[gd_formats::save::item::StashSack],
    pages: &[Sack<Item>],
    unplaced: impl Iterator<Item = &'a crate::inventory::Unplaced>,
) -> Vec<gd_formats::save::item::StashSack> {
    use gd_formats::save::item::{StashItem, StashSack};
    let mut sacks: Vec<StashSack> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut sack = old.get(i).cloned().unwrap_or(StashSack {
                block_id: 0,
                width: p.width,
                height: p.height,
                items: Vec::new(),
                unk: [0; 4],
                name: String::new(),
            });
            sack.width = p.width;
            sack.height = p.height;
            sack.items = p
                .items
                .iter()
                .map(|q| StashItem {
                    item: q.item.clone(),
                    x: q.x as f32,
                    y: q.y as f32,
                })
                .collect();
            sack
        })
        .collect();
    for u in unplaced {
        let last = sacks.len().saturating_sub(1);
        if let Some(sack) = sacks.get_mut(u.sack.min(last)) {
            sack.items.push(StashItem {
                item: u.item.clone(),
                x: u.x as f32,
                y: u.y as f32,
            });
        }
    }
    sacks
}

/// What the next stash page (`pages` owned) costs: `InventoryCostArray` /
/// `TransferPageCostArray` of the stash / transfer window record, by page
/// index; `None` when no more can be bought.
pub fn page_cost(window: &gd_formats::arz::Record, pages: usize) -> Option<u64> {
    let costs = if window.get("TransferPageCostArray").is_some() {
        window.f32s("TransferPageCostArray")
    } else {
        window.f32s("InventoryCostArray")
    };
    costs.get(pages).map(|c| *c as u64)
}

/// [`page_cost`] of the caravan window's `StashWindow` / `TransferWindow`.
pub fn next_page_cost(
    db: &gd_formats::vfs::Database,
    stash: &Stash,
    transfer: bool,
) -> Option<u64> {
    let window = db
        .get("records/ui/caravan/caravan_window.dbr")?
        .str(if transfer {
            "TransferWindow"
        } else {
            "StashWindow"
        })
        .and_then(|k| db.get(k))?;
    page_cost(window, stash.view(transfer).len())
}

/// The caravan window's clicks, resolved by the UI; answered with a `gd_game::trade::TradeDone`.
/// `page` is the shown page (clamped).
#[derive(Clone)]
pub enum StashRequest {
    /// Left click on cell `cell` of the page: pick up / place / swap with the held item (`cursor`: in
    /// cells from the grid's top-left).
    Click {
        transfer: bool,
        page: usize,
        cell: (u32, u32),
        cursor: Vec2,
    },
    /// The page's sort button (`StashTab::SortSelectedSack` → `InventorySack::Sort`). Starts with the
    /// page's [`Stash::sort_layouts`] and adds the retries that moved nothing, not the press: a messy
    /// page sorts in its current layout, a sorted one goes on to the next layout that moves anything.
    Sort { transfer: bool, page: usize },
    /// The buy-a-page tab, sent after Yes (`CaravanWindow::PromptBuy` → `CaravanWindow::BuyPage`):
    /// pays and appends a page; still short of gold, it refuses with `tagTransferError01`.
    BuyPage { transfer: bool },
    /// Left click on the material box of `record` (`CaravanWindow::OnMaterialClick`): stores the held
    /// stack, or takes one to the cursor; `shift`: a stack of up to `itemMaxStackSize` straight into
    /// the bags. Right click (use on an item) is not ported.
    Material { record: String, shift: bool },
    /// Test hook `GD_TRANSFER`: the first personal stash item to the transfer stash.
    #[cfg(feature = "dev")]
    TestTransfer,
    /// Shift + left click on the bag item at `cell` of `bag` with the caravan open ([`quick_move`]).
    QuickMove {
        transfer: bool,
        page: usize,
        bag: usize,
        cell: (u32, u32),
    },
    /// Shift + left click on the worn item of slot `slot` (index into `crate::inventory::SLOTS`)
    /// ([`quick_move_worn`]).
    QuickMoveWorn {
        transfer: bool,
        page: usize,
        slot: usize,
    },
}
anvil_ecs::messages!(StashRequest);

/// A refused bag quick action: `GameEngine::PlayErrorSound`, with `notify` first the
/// `tagTransferStashError` notification (`BagWidget_HandleMouseEvent`).
#[derive(Clone, Copy)]
pub struct QuickActionError {
    pub notify: bool,
}
anvil_ecs::messages!(QuickActionError);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QuickMove {
    Moved,
    Full,
    Refused,
}

/// Shift + left click on a bag item with the caravan open (`BagWidget_HandleMouseEvent`, Game.dll):
/// * personal view: `Player::AddItemToPrivateStash(GetSelectedStashSackNumber)`;
/// * transfer view: `GameEngine::AddItemToReagents` for a `craftingMaterial`, else when
///   `Item::CanBePlacedInTransferStash` (not soulbound, not a material) `AddItemToTransfer`, else
///   [`QuickMove::Refused`].
///
/// An add first fills the record's not-full stacks on that page ([`crate::stack::merge_into`]), then
/// places the rest as a new item or fails. None: no item there.
pub fn quick_move(
    db: &gd_formats::vfs::Database,
    inv: &mut Inventory,
    stash: &mut Stash,
    transfer: bool,
    page: usize,
    bag: usize,
    cell: (u32, u32),
) -> Option<QuickMove> {
    let placed = inv.bags.get(bag)?.item_at(cell.0, cell.1)?.clone();
    let rec = db.get(&placed.item.base_name);
    let material = rec
        .as_ref()
        .is_some_and(|r| r.i32("craftingMaterial").unwrap_or(0) != 0);
    let remove = |inv: &mut Inventory| {
        inv.bags[bag]
            .items
            .retain(|q| !(q.x == placed.x && q.y == placed.y));
        inv.changed();
    };
    if transfer && material {
        store_material(
            &mut stash.materials,
            &placed.item.base_name,
            placed.item.stack_count.max(1),
        );
        remove(inv);
        return Some(QuickMove::Moved);
    }
    if transfer && rec.as_ref().is_some_and(|r| r.bool("soulbound")) {
        return Some(QuickMove::Refused);
    }
    let max = crate::stack::max_of(inv, &placed.item, crate::stack::engine_max(db));
    let pages = stash.view_mut(transfer);
    let tab = page.min(pages.len().saturating_sub(1));
    let Some(sack) = pages.get_mut(tab) else {
        return Some(QuickMove::Full);
    };
    let added =
        match crate::stack::merge_into(core::slice::from_mut(sack), placed.item.clone(), max) {
            None => true,
            Some(rest) => {
                let n = rest.stack_count;
                let ok = sack.add(rest, placed.size).is_some();
                if !ok && n != placed.item.stack_count {
                    if let Some(q) = inv.bags[bag]
                        .items
                        .iter_mut()
                        .find(|q| q.x == placed.x && q.y == placed.y)
                    {
                        q.item.stack_count = n;
                    }
                    inv.changed();
                }
                ok
            }
        };
    if !added {
        return Some(QuickMove::Full);
    }
    remove(inv);
    Some(QuickMove::Moved)
}

/// Shift + left click on a worn item with the caravan open (`EquipSlotWidget::HandleMouseEvent`): as
/// [`quick_move`] but no material storage branch and no sound of its own; not added (page full) →
/// nothing at all. None: the slot is empty.
pub fn quick_move_worn(
    db: &gd_formats::vfs::Database,
    inv: &mut Inventory,
    stash: &mut Stash,
    transfer: bool,
    page: usize,
    slot: usize,
) -> Option<QuickMove> {
    let item = inv.equipped.get(slot)?.clone()?;
    if transfer
        && db
            .get(&item.base_name)
            .is_some_and(|r| r.bool("soulbound") || r.i32("craftingMaterial").unwrap_or(0) != 0)
    {
        return Some(QuickMove::Refused);
    }
    let size = inv
        .info(&item)
        .map(|i| i.size)
        .unwrap_or(Footprint { w: 1, h: 1 });
    let max = crate::stack::max_of(inv, &item, crate::stack::engine_max(db));
    let pages = stash.view_mut(transfer);
    let tab = page.min(pages.len().saturating_sub(1));
    let sack = pages.get_mut(tab)?;
    let added = match crate::stack::merge_into(core::slice::from_mut(sack), item, max) {
        None => true,
        Some(rest) => sack.add(rest, size).is_some(),
    };
    if !added {
        return Some(QuickMove::Full);
    }
    inv.equipped[slot] = None;
    inv.mark_equipment_dirty();
    inv.changed();
    Some(QuickMove::Moved)
}

/// `Item::PlayDropSound`: the record's `brokenDropSound` (default
/// `records/sounds/ui/spak_itemdropbrokendefault.dbr`) for a Broken item, else its `dropSound`.
pub fn ui_drop_sound(db: &gd_formats::vfs::Database, item: &Item) -> Option<&'static str> {
    let rec = db.get(&item.base_name)?;
    let broken = gd_sim::items::Classification::parse(rec.str("itemClassification").unwrap_or(""))
        == gd_sim::items::Classification::Broken;
    if broken {
        return Some(
            rec.str("brokenDropSound")
                .unwrap_or("records/sounds/ui/spak_itemdropbrokendefault.dbr"),
        );
    }
    rec.str("dropSound")
}

fn engine_sound(data: &crate::data::GameData, field: &str) -> Option<&'static str> {
    data.db.get(crate::rules::GAME_ENGINE)?.str(field)
}

/// `GameEngine::PlayErrorSound`: `genericErrorSound`.
pub fn error_sound(data: &crate::data::GameData) -> Option<&'static str> {
    engine_sound(data, "genericErrorSound")
}

/// `GameEngine::PlayMarketPurchaseSound`: `marketPurchaseSound`.
pub fn market_purchase_sound(data: &crate::data::GameData) -> Option<&'static str> {
    engine_sound(data, "marketPurchaseSound")
}

/// `GameEngine::PlayMarketSaleSound`: `marketSaleSound`.
pub fn market_sale_sound(data: &crate::data::GameData) -> Option<&'static str> {
    engine_sound(data, "marketSaleSound")
}

/// The blueprint learn sound: `learnFormulaSoundName` (`ItemArtifactFormula::Use`).
pub fn learn_formula_sound(data: &crate::data::GameData) -> Option<&'static str> {
    engine_sound(data, "learnFormulaSoundName")
}
