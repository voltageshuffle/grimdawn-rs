//! Inventory grids (`InventorySack`, Game.dll):
//! - a cell is 32×32 px (`InventorySack` ctor: cell w/h = 32.0f);
//! - an item's footprint is its bitmap's pixel size, at least one cell
//!   (`FindNextPosition`); positions are cell-aligned so the item
//!   covers `ceil(px / 32)` cells;
//! - grid size = sack pixel dims / 32 (`SetDims`); player sacks come from
//!   `UICharWindowInventorySack0Dims{X,Y}` (main bag) and `...Sack1Dims` (extra
//!   bags) read by `GameEngine::LoadFromDatabase`; at most 6 sacks
//!   (`PlayerInventoryCtrl::MaxSacks`);
//! - auto placement scans column-major for player sacks (`SearchVertical`,
//!   `AddSack` sets the vertical flag) and row-major otherwise
//!   (`SearchHorizantal`), first non-conflicting position wins;
//! - a held item goes down with its footprint centred on the cursor ([`drop_cell`]), swapping out the one
//!   item it overlaps ([`place_held`]); [`shard_target`] picks the partial component a picked-up one joins.
//!
//! Auto-sort ([`sort_sack`], `InventorySack::Sort(flags)`, Game.dll): the items go into a packer
//! (`InventoryPacker::Init` / `InventoryPacker::Place`) as (cell width, height, item-type rank `Item::GetSortRank`
//! = [`sort_rank`], display name); `InventoryPacker::Solve` sorts them (`InventorySack::SortCompare`) and places
//! each at the first free cell (`InventoryPacker::PlaceOne`), ANDing the results. Four layouts, flag bits:
//! - bit 0 (scan): 0 column-major (x outer, y inner), 1 row-major (y outer, x inner), whatever the sack's own
//!   auto-placement direction;
//! - bit 1 (order): 0 largest first (height, then width, then rank, all descending), 1 smallest first (the same
//!   keys ascending); the name ascends in both (UTF-16 ordinal compare).
//!
//! So layout 0 = tall items first down the columns, 1 = the same order along the rows, 2 / 3 = smallest first
//! down the columns / along the rows. `Sort` writes the positions only when the solve fits every item, and
//! returns true only when an item moved; the item order (the sack's id map) never changes. Its callers retry
//! a layout that moved nothing or did not fit with the next one, at most four more times
//! (`PlayerInventoryCtrl::SortPrimarySack` / `SortSecondarySack`, the caravan's `StashTab::SortSelectedSack`).
use crate::arc::{Archive, Entry};
use crate::save::item::Item;
use crate::tex::Tex;
use crate::vfs::Vfs;
use anvil_platform::slice::SliceExt;
use anvil_platform::sync::atomic::Ordering;
use anvil_platform::{string::String, vec, vec::Vec};

pub const CELL_PX: u32 = 32;
pub const MAX_SACKS: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Footprint {
    pub w: u32,
    pub h: u32,
}

impl Footprint {
    pub fn from_pixels(px_w: u32, px_h: u32) -> Self {
        Self {
            w: px_w.max(CELL_PX).div_ceil(CELL_PX),
            h: px_h.max(CELL_PX).div_ceil(CELL_PX),
        }
    }
}

/// The footprint of the bitmap at `bitmap`, cached in the file's [`Vfs::entry_slot`] (0 unknown, 1 missing
/// or broken: stays 1×1, else `w << 32 | h`); `None` for a path no mounted archive has.
pub fn bitmap_footprint(vfs: &Vfs, bitmap: &str) -> Option<Footprint> {
    let (arc, e, slot) = vfs.entry_slot(bitmap)?;
    match slot.load(Ordering::Relaxed) {
        0 => {
            let fp = read_footprint(arc, e);
            slot.store(
                fp.map_or(1, |f| u64::from(f.w) << 32 | u64::from(f.h)),
                Ordering::Relaxed,
            );
            fp
        }
        1 => None,
        v => Some(Footprint {
            w: (v >> 32) as u32,
            h: v as u32,
        }),
    }
}

/// The footprint from the bitmap's header alone when provable ([`Tex::header_dims`]),
/// else from the whole file — identical results either way.
fn read_footprint(arc: &Archive, e: &Entry) -> Option<Footprint> {
    if let Some(fp) = header_footprint(arc, e) {
        return Some(fp);
    }
    let tex = Tex::parse_owned(arc.read(e).ok()?).ok()?;
    let f = tex.frames.first()?;
    Some(Footprint::from_pixels(f.width, f.height))
}

/// TEX header (12) + frame 0's DDS header (128); the dims sit at DDS + 12..20.
fn header_footprint(arc: &Archive, e: &Entry) -> Option<Footprint> {
    let mut r = arc.open_entry(e).ok()?;
    let mut hdr = [0u8; 140];
    r.read_exact_at(0, &mut hdr).ok()?;
    let len = r.len();
    let (w, h) = Tex::header_dims(&hdr, len)?;
    Some(Footprint::from_pixels(w, h))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Placed<T> {
    pub item: T,
    pub x: u32,
    pub y: u32,
    pub size: Footprint,
}

#[derive(Clone)]
pub struct Sack<T> {
    pub width: u32,
    pub height: u32,
    pub vertical: bool,
    pub items: Vec<Placed<T>>,
}

impl<T: Clone> Sack<T> {
    pub fn new(width: u32, height: u32, vertical: bool) -> Self {
        Self {
            width,
            height,
            vertical,
            items: Vec::new(),
        }
    }

    /// `InventorySack::IsConflict` (rect overlap against every item). `x` / `y` may be any value (save
    /// coordinates are not trusted): a rect that is not wholly inside the grid is never free.
    pub fn is_free(&self, x: u32, y: u32, size: Footprint) -> bool {
        if size.w > self.width
            || x > self.width - size.w
            || size.h > self.height
            || y > self.height - size.h
        {
            return false;
        }
        // In the grid, so `x + size.w` / `y + size.h` cannot overflow; `items` is public, so a placed
        // item's own edge saturates.
        !self.items.iter().any(|p| {
            x < p.x.saturating_add(p.size.w)
                && p.x < x + size.w
                && y < p.y.saturating_add(p.size.h)
                && p.y < y + size.h
        })
    }

    pub fn find_position(&self, size: Footprint) -> Option<(u32, u32)> {
        self.first_fit(size, self.vertical)
    }

    fn first_fit(&self, size: Footprint, vertical: bool) -> Option<(u32, u32)> {
        if vertical {
            for x in 0..self.width {
                if x + size.w > self.width {
                    return None;
                }
                for y in 0..self.height {
                    if y + size.h > self.height {
                        break;
                    }
                    if self.is_free(x, y, size) {
                        return Some((x, y));
                    }
                }
            }
        } else {
            for y in 0..self.height {
                if y + size.h > self.height {
                    return None;
                }
                for x in 0..self.width {
                    if x + size.w > self.width {
                        break;
                    }
                    if self.is_free(x, y, size) {
                        return Some((x, y));
                    }
                }
            }
        }
        None
    }

    pub fn add(&mut self, item: T, size: Footprint) -> Option<(u32, u32)> {
        let (x, y) = self.find_position(size)?;
        self.items.push(Placed { item, x, y, size });
        Some((x, y))
    }

    pub fn add_at(&mut self, item: T, x: u32, y: u32, size: Footprint) -> bool {
        if !self.is_free(x, y, size) {
            return false;
        }
        self.items.push(Placed { item, x, y, size });
        true
    }

    pub fn item_at(&self, x: u32, y: u32) -> Option<&Placed<T>> {
        self.items
            .iter()
            .find(|p| x >= p.x && x - p.x < p.size.w && y >= p.y && y - p.y < p.size.h)
    }
}

/// Top-left cell of the footprint of a held item of `size` over a `grid` with the cursor at
/// `cursor` (cells from the grid's top-left). `InventorySack::GetConflicts` + `AlignRect`
/// (Game.dll): the item's size centred on the cursor (half-cell offset), clamped into the grid,
/// truncated to whole cells.
pub fn drop_cell(cursor: [f32; 2], grid: (u32, u32), size: Footprint) -> (u32, u32) {
    let f = |v: f32, s: u32, n: u32| {
        (v - s as f32 * 0.5 + 0.5)
            .max(0.0)
            .min(n.saturating_sub(s) as f32) as u32
    };
    (f(cursor[0], size.w, grid.0), f(cursor[1], size.h, grid.1))
}

pub fn overlaps<T>(q: &Placed<T>, x: u32, y: u32, size: Footprint) -> bool {
    x < q.x.saturating_add(q.size.w)
        && q.x < x.saturating_add(size.w)
        && y < q.y.saturating_add(q.size.h)
        && q.y < y.saturating_add(size.h)
}

/// Puts `held` (footprint `size`) on `sack` centred on `cursor` ([`drop_cell`]), swapping out the
/// one item it overlaps: `Ok` holds that item (None: the place was free). Two or more overlapped,
/// or no fit: `Err` hands `held` back (sack unchanged).
pub fn place_held<T: Clone>(
    sack: &mut Sack<T>,
    held: T,
    size: Footprint,
    cursor: [f32; 2],
) -> Result<Option<T>, T> {
    let (x, y) = drop_cell(cursor, (sack.width, sack.height), size);
    let mut under = (0..sack.items.len()).filter(|&i| overlaps(&sack.items[i], x, y, size));
    match (under.next(), under.next()) {
        (None, _) => {
            if !sack.is_free(x, y, size) {
                return Err(held);
            }
            sack.add_at(held, x, y, size);
            Ok(None)
        }
        (Some(i), None) => {
            let under = sack.items.remove(i);
            if !sack.is_free(x, y, size) {
                sack.items.insert(i, under);
                return Err(held);
            }
            sack.add_at(held, x, y, size);
            Ok(Some(under.item))
        }
        _ => Err(held),
    }
}

/// The stash sort's item-type rank of an item class (the value
/// each item class returns from `Item::GetSortRank`).
pub fn sort_rank(class: &str) -> u32 {
    match class {
        "ArmorProtective_Head" => 1,
        "ArmorJewelry_Amulet" => 2,
        "ArmorProtective_Chest" | "ArmorMisc_Clothing" | "ArmorMisc_Vestment" => 3,
        "ArmorProtective_Legs" => 4,
        "ArmorProtective_Feet" => 5,
        "ArmorJewelry_Ring" => 6,
        "ArmorProtective_Hands" | "ArmorJewelry_Bracelet" => 7,
        c if c.starts_with("WeaponArmor") => 8,
        c if c.starts_with("WeaponMelee")
            || c.starts_with("WeaponHunting")
            || c.starts_with("WeaponMagical") =>
        {
            9
        }
        "ItemArtifact" => 11,
        c if c.ends_with("Formula") => 12,
        "ArmorProtective_Waist" => 13,
        "ArmorProtective_Shoulders" => 14,
        "ArmorJewelry_Medal" => 15,
        "ItemRelic" | "ItemCharm" => 16,
        "OneShot_Sack" => 18,
        c if c.starts_with("OneShot") => 17,
        "ItemNote" => 20,
        "ItemEnchantment" => 21,
        "ItemTransmuter" | "ItemTransmuterSet" => 22,
        "ItemFactionWarrant" | "ItemFactionBooster" => 23,
        "ItemDevotionReset" => 24,
        "ItemDifficultyUnlock" => 25,
        "ItemAttributeReset" => 26,
        _ => 0,
    }
}

/// Auto-sort of one grid (module doc), the callers' retry included: layout `first` (its low two
/// bits are the layout's flags), else the next ones, at most four more. `key` gives an item's
/// (rank, name), asked once per item. `Some(n)`: the `n`-th retry (0 = `first`) moved items, now
/// at their new cells; `None`: nothing moved or fitted, the sack is unchanged.
pub fn sort_sack<T>(
    sack: &mut Sack<T>,
    first: u32,
    mut key: impl FnMut(&T) -> (u32, String),
) -> Option<u32> {
    let keys: Vec<_> = sack
        .items
        .iter()
        .map(|q| {
            let (rank, name) = key(&q.item);
            ((q.size.h, q.size.w, rank), name)
        })
        .collect();
    let mut order: Vec<usize> = (0..keys.len()).collect();
    let mut cells = vec![(0, 0); keys.len()];
    let mut packed = Sack::<()>::new(sack.width, sack.height, true);
    packed.items.reserve(keys.len());
    for n in 0..=4 {
        let flags = first.wrapping_add(n);
        let smallest_first = flags & 2 != 0;
        order.sort_by(|&a, &b| {
            let ((ka, na), (kb, nb)) = (&keys[a], &keys[b]);
            let size = if smallest_first {
                ka.cmp(kb)
            } else {
                kb.cmp(ka)
            };
            size.then_with(|| na.cmp(nb))
        });
        packed.items.clear();
        let fits = order.iter().all(|&i| {
            let size = sack.items[i].size;
            packed
                .first_fit(size, flags & 1 == 0)
                .is_some_and(|(x, y)| {
                    packed.items.push(Placed {
                        item: (),
                        x,
                        y,
                        size,
                    });
                    cells[i] = (x, y);
                    true
                })
        });
        if fits && sack.items.iter().zip(&cells).any(|(q, &c)| (q.x, q.y) != c) {
            for (q, &(x, y)) in sack.items.iter_mut().zip(&cells) {
                (q.x, q.y) = (x, y);
            }
            return Some(n);
        }
    }
    None
}

/// The bag component an incomplete component (`item`, `need` shards complete it, `completedRelicLevel`)
/// joins, as (sack, item index). `InventorySack::GetNotFullRelic`, sack by sack: the
/// first one of the same record (case-insensitive, `/` = `\`), itself not complete, whose shards plus the
/// item's are at most `need` (one that would overflow is passed over: a pickup never splits). None when
/// `item` is complete. PORT: a sack's items in the port's order (the engine's is its id map's).
pub fn shard_target(sacks: &[Sack<Item>], item: &Item, need: u32) -> Option<(usize, usize)> {
    let shards = item.var1.max(1);
    if shards >= need {
        return None;
    }
    let same = |a: &str, b: &str| {
        a.len() == b.len()
            && a.bytes().zip(b.bytes()).all(|(x, y)| {
                let n = |c: u8| {
                    if c == b'\\' {
                        b'/'
                    } else {
                        c.to_ascii_lowercase()
                    }
                };
                n(x) == n(y)
            })
    };
    sacks.iter().enumerate().find_map(|(b, s)| {
        s.items
            .iter()
            .position(|q| {
                let have = q.item.var1.max(1);
                same(&q.item.base_name, &item.base_name) && have < need && have + shards <= need
            })
            .map(|i| (b, i))
    })
}

/// Equipment slots in save order (`EquipmentCtrl`),
/// plus the two weapon sets.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum EquipSlot {
    Head,
    Amulet,
    Chest,
    Legs,
    Feet,
    Hands,
    Ring1,
    Ring2,
    Waist,
    Shoulders,
    Medal,
    Relic,
    MainHand,
    OffHand,
}

/// Which slots an item record class may go into (`EquipmentCtrl::ValidateItemType`: each armour
/// slot accepts one item type, the class's virtual type constant; `CanItemBePlaced` tests the
/// hands against the class's right/left hand type masks: two-handers, staves and the hunting
/// spear have no left-hand type, shields/off-hands no right-hand type, other one-handers both,
/// the left gated by dual wielding). The chest piece also fits the unused "Clothing" location,
/// which the port has no slot for.
pub fn slots_for_class(class: &str) -> &'static [EquipSlot] {
    use EquipSlot::*;
    match class {
        "ArmorProtective_Head" => &[Head],
        "ArmorJewelry_Amulet" => &[Amulet],
        "ArmorProtective_Chest" => &[Chest],
        "ArmorProtective_Legs" => &[Legs],
        "ArmorProtective_Feet" => &[Feet],
        "ArmorProtective_Hands" => &[Hands],
        "ArmorJewelry_Ring" => &[Ring1, Ring2],
        "ArmorProtective_Waist" => &[Waist],
        "ArmorProtective_Shoulders" => &[Shoulders],
        "ArmorJewelry_Medal" => &[Medal],
        "ItemArtifact" => &[Relic],
        "WeaponArmor_Shield" | "WeaponArmor_Offhand" => &[OffHand],
        c if c.starts_with("Weapon")
            && (c.ends_with("2h") || c == "WeaponMagical_Staff" || c == "WeaponHunting_Spear") =>
        {
            &[MainHand]
        }
        c if c.starts_with("Weapon") => &[MainHand, OffHand],
        _ => &[],
    }
}

/// A weapon class's hand types (right, left; `Item::GetRightHandType` / `GetLeftHandType`, Game.dll).
/// 0 = never fits that hand; [`HANDS_TWO`] types are two-handed (stored in both hands). PORT:
/// `WeaponHunting_Spear` (right 0x8, one-handed, pairs only with a shield or focus) has no stock
/// record, so it is untested.
pub fn hand_types(class: &str) -> (u32, u32) {
    match class {
        "WeaponHunting_Ranged1h" => (0x80, 0x40),
        "WeaponHunting_Ranged2h" => (0x4, 0),
        "WeaponHunting_Spear" => (0x8, 0),
        "WeaponMagical_Staff" => (0x10, 0),
        "WeaponArmor_Shield" => (0, 0x20),
        "WeaponArmor_Offhand" => (0, 0x100),
        c if c.starts_with("WeaponMelee") && c.ends_with("2h") => (0x200, 0),
        c if c.starts_with("WeaponMelee") => (0x2, 0x1),
        _ => (0, 0),
    }
}

pub const HANDS_TWO: u32 = 0x4 | 0x10 | 0x200;

pub fn is_two_handed_type(t: u32) -> bool {
    t & HANDS_TWO != 0
}

/// `WeaponSet__OtherHandMask`: the hand types the other hand may hold next to a hand
/// holding type `held` (0 = empty: anything).
pub fn other_hand_mask(held: u32) -> u32 {
    match held {
        0x2 => 0x121,
        0x1 => 0x2,
        0x80 => 0x160,
        0x40 => 0x80,
        0x8 => 0x120,
        0x20 | 0x100 => 0x8A,
        0x4 | 0x10 | 0x200 => 0,
        _ => u32::MAX,
    }
}

/// `WeaponSet__PlaceRight` / `PlaceLeft` (`CanItemBePlaced` non-strict, `AutoInsertItem`'s
/// `CanPlaceRightHandEmpty` / `…LeftHandEmpty` strict): whether an item of hand type `t` fits the
/// target hand, with `here` its held type, `other` the other hand's (0 = empty), `dual` the
/// dual-wield mask (`SetAllowDualWeapons`: 0x1 melee, 0x40 pistols). Strict: the target hand is
/// empty, the other holds no two-hander, a two-hander needs the other empty too. Then the allowed
/// types are `~gate & 0x3ff` (gate: 0x1 without dual melee, 0x40 without dual pistols), ANDed with
/// [`other_hand_mask`] unless either is two-handed. The requirements test is the caller's.
/// Non-strict, an occupied target swaps and a displaced two-hander / other hand goes to the bags.
pub fn hand_fits(t: u32, here: u32, other: u32, dual: u32, strict: bool) -> bool {
    let two = is_two_handed_type(t);
    if strict && (here != 0 || is_two_handed_type(other) || (two && other != 0)) {
        return false;
    }
    let gate = if dual & 0x1 != 0 { 0 } else { 0x1 } | if dual & 0x40 != 0 { 0 } else { 0x40 };
    let mut allowed = !gate & 0x3ff;
    if !two && !is_two_handed_type(other) {
        allowed &= other_hand_mask(other);
    }
    allowed & t != 0
}
