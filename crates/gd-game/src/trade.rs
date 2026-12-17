//! Merchants as gameplay: their stock and buyback per market, prices, and buying / selling. The game shows
//! the windows and picks what to trade.
//!
//! Service NPCs ([`service_of`]): a click is the player's interact order (`player_orders::InteractTarget`);
//! in reach (`conversation::in_talk_range`: player radius + NPC radius + 3 m, or the walk's end) the
//! service opens ([`ServiceAnswer::Opened`]). A merchant's market is its `marketFileName` for the
//! difficulty, stocked on opening ([`stock_market`]) at the merchant's resolved `charLevel`
//! ([`crate::monsters::placed_char_level`]). Faction merchants (`factionmarket.tpl`): one tab of fixed items
//! per reputation tier, sold by rank ([`FactionView`]; a locked tier is browsed, its purchases refused). The
//! service closes with the window ([`ServiceRequest::Close`]) or when the player is more than 6 m away
//! ([`ServiceAnswer::Closed`]); closing a market starts its refresh countdown ([`close_market`]).
//!
//! Prices (`Market::GetBuyPrice`, `Market::GetSellPrice`; [`gd_sim::items::market::prices`]): a merchant's discount is
//! the player's standing with the merchant's own faction (`Market::GetFactionDiscount`: the NPC's `factions` pack,
//! for any merchant and not only a faction market, unless the NPC is invisible (`Character::SetInvisible`);
//! `GameEngine::GetFactionDiscountMultiplier` of the standing truncated to an int): [`ServiceVisit::discount`].
//! Buying (`MarketMiniMart::Purchase`): an item no longer in stock is refused with `tagMarketError03`, a price above
//! the gold with `tagMarketError01`, no bag room with the inventory-full sound and `tagMarketError02`, each an Ok box
//! ([`TradeRefused`]). Selling (`MarketManager::Sell`): a price of 0 is refused with `tagMarketError04` and the item
//! stays where it was (a held one goes back, `CursorHandlerItemMove::PrimaryMarketActivate` →
//! `CursorHandlerItemMove::Cancel`). A purchase sold back whole to the merchant before its stock rolls again
//! ([`Bought`]; `ClientMarket::ConfirmPurchase`, `Market::PurchaseStaticItem`, forgotten by `ClientMarket::Refresh`)
//! is refunded its stored price at the current discount instead (`Market::GetSellPrice`; the tooltip's
//! `MarketValuePreviousTransaction`, `Market::GetSellValueText`): no buyback entry, and the item goes back to its cell
//! in the stock (an endless faction item never left). PORT: the game finds the purchase by the item's object, the
//! port by an equal item.
//!
//! Voices (the NPC record's `dialogPak`, [`DialogPak`]): opening a service makes its NPC say hello
//! (`Npc::SayHello`), every service window's hide says goodbye (`Npc::SayGoodbye`), and `Npc::Converse`
//! greets when the NPC has no speech to give. Both `Say*` do nothing for an NPC with a `conversation`. These
//! send [`NpcSay`]; [`say_lines`] picks the line ([`DialogPak::pick`]) and sends [`NpcVoice`], played in 3D at
//! the NPC. `DialogPak::Say`: nothing is said while the previous line still plays (PORT: the game's audio
//! drops the new line, after the pick, so a dropped line still restarts the `Chat` animation and the
//! long-greeting countdown). `DialogPak.cooldown` never blocks. After the line the NPC plays the pak's
//! `animation` slot.
use crate::prelude::*;
use anvil_platform::collections::HashMap;
use gd_formats::inventory::{Footprint, Sack};
use gd_formats::save::item::Item;
use gd_formats::sym::SymMap;
use gd_game_core::inventory::Inventory;
use gd_sim::items::market::{
    BUYBACK_TAB, VENDOR_TABS, prices, refresh_minutes, stock_price, vendor_tab,
};

/// Each merchant's stock this session, by merchant key: one page per tab; the buyback price of each item on the
/// buyback tab, by grid cell (`MarketManager::Sell` stores the gold paid out with the item,
/// `Market::StoreBuybackItem`, and `Market::GetBuyPrice` returns it as is, without discount or markup); and the
/// items bought from the stock that a sale refunds ([`Bought`]).
#[derive(Default)]
pub struct Markets(
    pub SymMap<[Sack<Item>; VENDOR_TABS]>,
    pub SymMap<HashMap<(u32, u32), u64>>,
    pub SymMap<Vec<Bought>>,
);
anvil_ecs::resources!(Markets);

/// An item bought from a merchant's stock since the stock last rolled, which sold back whole is refunded what it
/// cost ([`sell_item`]).
#[derive(Clone)]
pub struct Bought {
    pub item: Item,
    /// The stock's stored price (`MarketMiniMart::GetBuyPrice`: the cost and the market's markup), before the
    /// faction multiplier.
    pub price: u32,
    /// The tab and cell of the stock it left, where a sale puts it back; `None`: an endless faction item, which
    /// stays in stock.
    pub from: Option<(usize, u32, u32)>,
}

/// When each merchant's stock is rolled again (app seconds): `marketRefreshTimeMin..Max` minutes.
/// `ServerMarket::Update` re-rolls the countdown while the merchant chats, so it runs from when the window
/// closes; a refresh also empties the buyback tab (`ClientMarket::ClearBuyback`). PORT: the new stock is
/// rolled when the window next opens.
#[derive(Default)]
pub struct MarketTimers(pub SymMap<f64>);
anvil_ecs::resources!(MarketTimers);

pub const VENDOR_W: u32 = 10;
pub const VENDOR_H: u32 = 18;

/// `faction_vendor_inventorygridconfiguration` (480 px).
pub const FACTION_VENDOR_H: u32 = 15;

/// Stocks merchant `key` (market record `mrec`) on opening at app time `now` (s). Faction markets
/// (`friendlyNormalTable`): one tab per reputation tier ([`gd_sim::items::market::TIER_CATEGORIES`]),
/// stocked once. Others: rolled ([`gd_sim::items::market::roll_market`]) when there is no stock or the
/// refresh time has passed; a refresh empties the buyback tab and restarts the countdown.
pub fn stock_market(
    markets: &mut Markets,
    timers: &mut MarketTimers,
    now: f64,
    key: Sym,
    mrec: &gd_formats::arz::Record,
    data: &gd_game_core::data::GameData,
    inv: &mut Inventory,
    params: &gd_sim::items::LootParams,
) {
    if mrec.str("friendlyNormalTable").is_some() {
        if markets.0.contains_key(&key) {
            return;
        }
        let mut pages: [Sack<Item>; VENDOR_TABS] =
            core::array::from_fn(|_| Sack::new(VENDOR_W, FACTION_VENDOR_H, false));
        let idb = data.db;
        let mut rng = gd_rules::Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
        use gd_sim::items::market::{FACTION_STATIC, TIER_CATEGORIES, roll_categories};
        let mut stock: Vec<(usize, Vec<gd_sim::items::LootRoll>)> = gd_rules::faction::TIERS
            .iter()
            .enumerate()
            .filter_map(|(t, (field, _))| {
                let tier = mrec.str(field).and_then(|f| data.db.get(f))?;
                Some((
                    t,
                    roll_categories(idb, tier, &TIER_CATEGORIES, params, &mut rng),
                ))
            })
            .collect();
        stock.push((
            0,
            roll_categories(idb, mrec, &[FACTION_STATIC], params, &mut rng),
        ));
        for (t, rolls) in stock {
            for r in rolls {
                let item = r.to_item();
                let Some(info) = inv.info(&item) else {
                    continue;
                };
                pages[t].add(item, info.size);
            }
        }
        markets.0.insert(key, pages);
        return;
    }
    if markets.0.contains_key(&key) && timers.0.get(&key).is_none_or(|t| now < *t) {
        return;
    }
    timers.0.insert(
        key,
        now + refresh_minutes(mrec, gd_game_core::rng::f32()) as f64 * 60.0,
    );
    markets.0.remove(&key);
    markets.2.remove(&key);
    markets.1.remove(&key);
    let idb = data.db;
    let mut rng = gd_rules::Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF));
    let mut pages: [Sack<Item>; VENDOR_TABS] =
        core::array::from_fn(|_| Sack::new(VENDOR_W, VENDOR_H, false));
    let stock = gd_sim::items::market::roll_market(idb, mrec, params, &mut rng);
    let n = stock.len();
    for r in stock {
        let item = r.to_item();
        let Some(info) = inv.info(&item) else {
            continue;
        };
        let tab = vendor_tab(info.resolved.class);
        pages[tab].add(item, info.size);
    }
    let kept: usize = pages.iter().map(|p| p.items.len()).sum();
    info!(
        "trade: ",
        key, " stocks ", kept, " of ", n, " items (level ", params.parent_level, ")"
    );
    markets.0.insert(key, pages);
}

/// The chat with merchant `key` ended at `now`: its refresh countdown starts over. Faction markets do not
/// refresh.
pub fn close_market(timers: &mut MarketTimers, now: f64, key: Sym, mrec: &gd_formats::arz::Record) {
    if mrec.str("friendlyNormalTable").is_none() {
        timers.0.insert(
            key,
            now + refresh_minutes(mrec, gd_game_core::rng::f32()) as f64 * 60.0,
        );
    }
}

/// What selling `item` to merchant `key` pays (`Market::GetSellPrice`), and the index of the [`Bought`] it refunds.
/// A purchase sold back whole (an endless faction item also needs a stack of 1) pays its stored price at the
/// current `discount`; anything else the market's sale price.
fn sale(
    markets: &Markets,
    idb: &gd_formats::vfs::Database,
    key: Sym,
    market: Sym,
    item: &Item,
    difficulty: usize,
    discount: i32,
) -> (u64, Option<usize>) {
    let bought = markets.2.get(&key).and_then(|list| {
        list.iter()
            .position(|b| b.item == *item && (b.from.is_some() || item.stack_count <= 1))
            .map(|i| (i, list[i].price))
    });
    match bought {
        Some((i, price)) => (gd_sim::items::market::discounted(price, discount), Some(i)),
        None => (
            prices(idb, market.as_str(), item, difficulty, discount).map_or(0, |p| p.1),
            None,
        ),
    }
}

/// What selling `item` to merchant `key` pays, and whether that is the refund of a purchase
/// (`Market::GetSellValueText`).
pub fn sell_value(
    markets: &Markets,
    idb: &gd_formats::vfs::Database,
    key: Sym,
    market: Sym,
    item: &Item,
    difficulty: usize,
    discount: i32,
) -> (u64, bool) {
    let (price, bought) = sale(markets, idb, key, market, item, difficulty, discount);
    (price, bought.is_some())
}

/// Sells `item` to the merchant `key` for [`sell_value`]: `None`, and nothing changes, when that is 0
/// (`MarketManager::Sell`). A refunded purchase goes back to its stock cell; anything else is put on the buyback
/// tab at the gold it paid (`Market::StoreBuybackItem`: while the sack has no room for it the oldest sale goes).
/// The caller takes the item from where it was.
pub fn sell_item(
    markets: &mut Markets,
    idb: &gd_formats::vfs::Database,
    key: Sym,
    market: Sym,
    item: &Item,
    difficulty: usize,
    discount: i32,
    gold: &mut u64,
    inv: &mut Inventory,
) -> Option<u64> {
    let (sell, bought) = sale(markets, idb, key, market, item, difficulty, discount);
    if sell == 0 {
        return None;
    }
    crate::loot::add_gold(gold, sell as i64);
    let size = inv
        .info(item)
        .map(|i| i.size)
        .unwrap_or(Footprint { w: 1, h: 1 });
    if let Some(i) = bought {
        let b = markets.2.get_mut(&key).map(|list| list.remove(i));
        if let Some((tab, x, y)) = b.and_then(|b| b.from)
            && let Some(page) = markets.0.get_mut(&key).and_then(|m| m.get_mut(tab))
            && page.is_free(x, y, size)
        {
            page.add_at(item.clone(), x, y, size);
        }
    } else if let Some(page) = markets.0.get_mut(&key).and_then(|m| m.get_mut(BUYBACK_TAB)) {
        let cell = loop {
            if let Some(cell) = page.add(item.clone(), size) {
                break Some(cell);
            }
            if page.items.is_empty() {
                break None;
            }
            let old = page.items.remove(0);
            if let Some(prices) = markets.1.get_mut(&key) {
                prices.remove(&(old.x, old.y));
            }
        };
        if let Some(cell) = cell {
            markets.1.entry(key).or_default().insert(cell, sell);
        }
    }
    info!(
        "trade: sold ",
        item.base_name.rsplit('/').next().unwrap_or(""),
        " for ",
        sell
    );
    Some(sell)
}

pub const NO_ROOM: &str = "no room in the bags";
pub const CANNOT_AFFORD: &str = "cannot afford";
pub const NOTHING_THERE: &str = "nothing there";

/// Buys the item at `cell` of tab `tab` into the bags. `endless`: a faction tier tab, whose stock never runs
/// out (`MarketManager::PurchaseTierItem` hands out a copy). A purchase from the stock is remembered
/// ([`Bought`]). `Ok`: the price paid.
pub fn buy_item(
    markets: &mut Markets,
    idb: &gd_formats::vfs::Database,
    key: Sym,
    market: Sym,
    tab: usize,
    cell: (u32, u32),
    endless: bool,
    difficulty: usize,
    discount: i32,
    gold: &mut u64,
    inv: &mut Inventory,
) -> Result<u64, &'static str> {
    let (item, buy) = stock_price(
        markets.0.get(&key).map_or(&[][..], |p| p.as_slice()),
        markets.1.get(&key),
        idb,
        market.as_str(),
        tab,
        cell,
        difficulty,
        discount,
    )
    .ok_or(NOTHING_THERE)?;
    if *gold < buy {
        info!(
            "trade: cannot afford ",
            item.base_name.rsplit('/').next().unwrap_or(""),
            " (",
            buy,
            ")"
        );
        return Err(CANNOT_AFFORD);
    }
    // Owned: the stock page is changed below while the item is still logged and recorded.
    let item = item.clone();
    if !inv.add_to_bags(item.clone()) {
        info!("trade: no room in the bags");
        return Err(NO_ROOM);
    }
    *gold -= buy;
    let stored = idb.get_sym(market).map_or(0, |m| {
        gd_sim::items::market::buy_price(m, gd_sim::items::resolve::item_cost(idb, &item)) as u32
    });
    let Markets(stock, buyback, bought) = markets;
    if let Some(page) = stock
        .get_mut(&key)
        .and_then(|m| m.get_mut(tab.min(VENDOR_TABS - 1)))
        && let Some((x, y)) = page.item_at(cell.0, cell.1).map(|q| (q.x, q.y))
    {
        if !endless || tab == BUYBACK_TAB {
            page.items.retain(|q| !(q.x == x && q.y == y));
        }
        if tab == BUYBACK_TAB {
            if let Some(b) = buyback.get_mut(&key) {
                b.remove(&(x, y));
            }
        } else {
            bought.entry(key).or_default().push(Bought {
                item: item.clone(),
                price: stored,
                from: (!endless).then_some((tab, x, y)),
            });
        }
    }
    info!(
        "trade: bought ",
        item.base_name.rsplit('/').next().unwrap_or(""),
        " for ",
        buy
    );
    Ok(buy)
}

/// The open merchant a request is for. The faction discount is the open service's
/// ([`ServiceVisit::discount`]).
#[derive(Clone)]
pub struct Shop {
    pub key: Sym,
    pub market: Sym,
    pub difficulty: usize,
}

/// Buys the item at `cell` of tab `tab` ([`buy_item`]). A faction tier the player's rank has not unlocked is
/// refused with `tagMarketError05` ([`TradeRefused`]; `MarketFaction::Purchase` → `Market::CanPurchase`),
/// before the price and bag-room checks.
#[derive(Clone)]
pub struct BuyRequest {
    pub shop: Shop,
    pub tab: usize,
    pub cell: (u32, u32),
}
anvil_ecs::messages!(BuyRequest);

/// A refused trade's Ok box: its text tag and the `{%d0}` argument.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TradeRefused {
    pub tag: &'static str,
    pub arg: Option<u64>,
}
anvil_ecs::messages!(TradeRefused);

#[derive(Clone)]
pub struct SellRequest {
    pub shop: Shop,
    pub bag: usize,
    pub cell: (u32, u32),
}
anvil_ecs::messages!(SellRequest);

/// The held item clicked on the merchant window: sold whole (`CursorHandlerItemMove::PrimaryMarketActivate`).
#[derive(Clone)]
pub struct SellHeld {
    pub shop: Shop,
}
anvil_ecs::messages!(SellHeld);

/// Sells the item worn in equipment slot `slot` (index into `gd_game_core::inventory::SLOTS`): a right press
/// while a merchant is open with `quickBuy` (`EquipSlotWidget::HandleMouseEvent`).
#[derive(Clone)]
pub struct SellEquipped {
    pub shop: Shop,
    pub slot: usize,
}
anvil_ecs::messages!(SellEquipped);

/// A request changed the merchant's or the stash's state; `page`: the stash page to show.
#[derive(Clone, Copy, Default)]
pub struct TradeDone {
    pub page: Option<usize>,
}
anvil_ecs::messages!(TradeDone);

/// `MarketManager::Sell` of a price of 0: the merchant takes nothing.
const SELL_REFUSED: TradeRefused = TradeRefused {
    tag: "tagMarketError04",
    arg: None,
};

#[inline(never)]
fn apply_trade(
    mut buys: MessageReader<BuyRequest>,
    mut sells: MessageReader<SellRequest>,
    mut held: MessageReader<SellHeld>,
    mut worn: MessageReader<SellEquipped>,
    mut done: MessageWriter<TradeDone>,
    (mut vox, mut refused): (
        MessageWriter<gd_game_actors::error_vox::ErrorVox>,
        MessageWriter<TradeRefused>,
    ),
    mut sound: MessageWriter<gd_game_core::visuals::PlaySound>,
    visit: Res<ServiceVisit>,
    mut markets: ResMut<Markets>,
    data: Res<gd_game_core::data::GameData>,
    mut inv: ResMut<Inventory>,
    mut stash: Option<ResMut<gd_game_core::stash::Stash>>,
    mut progress: ResMut<gd_game_core::progress::PlayerProgress>,
) {
    if buys.is_empty() && sells.is_empty() && held.is_empty() && worn.is_empty() {
        return;
    }
    let idb = data.db;
    let discount = visit.discount;
    let endless = visit.faction.is_some();
    let sale_sound = gd_game_core::stash::market_sale_sound(&data);
    let buy_sound = gd_game_core::stash::market_purchase_sound(&data);
    for r in held.read() {
        let Some(item) = inv.held.clone() else {
            continue;
        };
        let sold = sell_item(
            &mut markets,
            idb,
            r.shop.key,
            r.shop.market,
            &item,
            r.shop.difficulty,
            discount,
            &mut progress.gold,
            &mut inv,
        );
        if sold.is_none() {
            refused.write(SELL_REFUSED);
            // `CursorHandlerItemMove::Cancel`; an item that cannot go back stays held.
            if let Err(back) = inv.cancel_held(stash.as_deref_mut(), None) {
                inv.held = Some(back);
            }
            continue;
        }
        inv.held = None;
        inv.changed();
        if let Some(pak) = sale_sound {
            sound.write(gd_game_core::visuals::PlaySound { pak, at: None });
        }
        done.write(TradeDone::default());
    }
    for r in worn.read() {
        let Some(item) = inv.equipped.get(r.slot).and_then(Option::clone) else {
            continue;
        };
        let sold = sell_item(
            &mut markets,
            idb,
            r.shop.key,
            r.shop.market,
            &item,
            r.shop.difficulty,
            discount,
            &mut progress.gold,
            &mut inv,
        );
        if sold.is_none() {
            refused.write(SELL_REFUSED);
            continue;
        }
        inv.equipped[r.slot] = None;
        inv.mark_equipment_dirty();
        inv.changed();
        if let Some(pak) = sale_sound {
            sound.write(gd_game_core::visuals::PlaySound { pak, at: None });
        }
        done.write(TradeDone::default());
    }
    for r in sells.read() {
        let Some(placed) = inv
            .bags
            .get(r.bag)
            .and_then(|b| b.item_at(r.cell.0, r.cell.1))
            .cloned()
        else {
            continue;
        };
        let sold = sell_item(
            &mut markets,
            idb,
            r.shop.key,
            r.shop.market,
            &placed.item,
            r.shop.difficulty,
            discount,
            &mut progress.gold,
            &mut inv,
        );
        if sold.is_none() {
            refused.write(SELL_REFUSED);
            continue;
        }
        inv.bags[r.bag]
            .items
            .retain(|q| !(q.x == placed.x && q.y == placed.y));
        inv.changed();
        if let Some(pak) = sale_sound {
            sound.write(gd_game_core::visuals::PlaySound { pak, at: None });
        }
        done.write(TradeDone::default());
    }
    for r in buys.read() {
        if visit
            .faction
            .as_ref()
            .is_some_and(|f| r.tab < f.open.len() && !f.open[r.tab])
        {
            info!(
                "trade: tier ",
                r.tab + 1,
                " is locked: faction standing too low"
            );
            refused.write(TradeRefused {
                tag: "tagMarketError05",
                arg: None,
            });
            continue;
        }
        let s = &r.shop;
        let bought = buy_item(
            &mut markets,
            idb,
            s.key,
            s.market,
            r.tab,
            r.cell,
            endless,
            s.difficulty,
            discount,
            &mut progress.gold,
            &mut inv,
        );
        let tag = match bought {
            Ok(_) => {
                if let Some(pak) = buy_sound {
                    sound.write(gd_game_core::visuals::PlaySound { pak, at: None });
                }
                done.write(TradeDone::default());
                continue;
            }
            // `MarketMiniMart::Purchase`, `MarketFaction::Purchase`: the inventory-full sound before its box.
            Err(NO_ROOM) => {
                vox.write(gd_game_actors::error_vox::ErrorVox::new(
                    gd_game_actors::error_vox::VoxKind::InventoryFull,
                    "",
                ));
                "tagMarketError02"
            }
            Err(CANNOT_AFFORD) => "tagMarketError01",
            Err(_) => "tagMarketError03",
        };
        refused.write(TradeRefused { tag, arg: None });
    }
}

pub struct TradePlugin;

impl Plugin for TradePlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<Markets>()
            .init_default::<MarketTimers>()
            .init_default::<ServiceVisit>()
            .add_message::<BuyRequest>()
            .add_message::<TradeRefused>()
            .add_message::<SellRequest>()
            .add_message::<SellHeld>()
            .add_message::<SellEquipped>()
            .add_message::<TradeDone>()
            .add_message::<ServiceRequest>()
            .add_message::<ServiceAnswer>()
            .add_message::<NpcSay>()
            .add_message::<NpcVoice>()
            .add_systems(
                Update,
                apply_trade
                    .run_if(resource_exists::<Inventory>)
                    .run_if(resource_exists::<gd_game_core::progress::PlayerProgress>)
                    .run_if(resource_exists::<gd_game_core::data::GameData>)
                    .after(gd_game_core::inventory::InventorySet)
                    .before(gd_game_core::player::PlayerSet),
            )
            .add_systems(
                Update,
                run_services
                    .run_if(services_ready)
                    .after(gd_game_core::inventory::InventorySet)
                    .before(gd_game_core::player::PlayerSet),
            )
            .add_systems(
                Update,
                say_lines
                    .run_if(resource_exists::<gd_game_core::data::GameData>)
                    .after(run_services),
            )
            .add_plugins((
                crate::illusion::IllusionPlugin,
                crate::loot_filter::LootFilterPlugin,
            ));
    }
}

fn services_ready(
    inv: Option<Res<Inventory>>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    data: Option<Res<gd_game_core::data::GameData>>,
    mode: Option<Res<gd_game_core::session::GameMode>>,
    altar: Option<Res<gd_game_core::ascendant::AltarState>>,
) -> bool {
    inv.is_some() && progress.is_some() && data.is_some() && mode.is_some() && altar.is_some()
}

pub fn service_of(db: &gd_formats::vfs::Database, record: &str) -> Option<&'static str> {
    service_of_class(db.get(record)?.class)
}

/// [`service_of`] of a record class.
fn service_of_class(class: &str) -> Option<&'static str> {
    match class {
        "NpcMerchant" => Some("merchant"),
        "NpcCaravan" => Some("caravan"),
        "NpcCrafter" => Some("crafter"),
        "NpcEnchanter" => Some("enchanter"),
        "NpcItemAscension" => Some("ascension"),
        "NpcTransmuter" => Some("illusionist"),
        _ => None,
    }
}

#[derive(Clone, PartialEq)]
pub enum TradeOpen {
    /// Market key ([`gd_sim::items::market::market_key`]) and market record.
    Vendor { key: Sym, market: Sym, npc: Entity },
    /// `NpcCaravan`: the personal / transfer stash.
    Stash { npc: Entity },
    /// `NpcCrafter`.
    Crafter { npc: Entity },
    /// `NpcEnchanter`: the salvage / dismantle / convert / reroll tabs (`InventorWindow::Load`).
    Inventor { npc: Entity },
    /// `NpcItemAscension`.
    Ascension { npc: Entity },
    /// `NpcTransmuter`.
    Illusionist { npc: Entity },
}

impl TradeOpen {
    pub fn npc(&self) -> Entity {
        match self {
            TradeOpen::Vendor { npc, .. }
            | TradeOpen::Stash { npc }
            | TradeOpen::Crafter { npc }
            | TradeOpen::Inventor { npc }
            | TradeOpen::Ascension { npc }
            | TradeOpen::Illusionist { npc } => *npc,
        }
    }
}

/// A faction merchant's faction and the player's standing with it.
#[derive(Clone)]
pub struct FactionView {
    pub name_tag: String,
    pub value: f32,
    pub levels: gd_rules::faction::Levels,
    pub open: [bool; 4],
}

#[derive(Default)]
pub struct ServiceVisit {
    pub open: Option<TradeOpen>,
    pub faction: Option<FactionView>,
    /// The open merchant's price discount (%, [`gd_sim::items::market::discounted`]): the standing with its own
    /// faction, whether it is a faction market or not; 0 for another service.
    pub discount: i32,
}
anvil_ecs::resources!(ServiceVisit);

/// The player's requests to a service NPC (opening goes through `player_orders::InteractTarget`).
#[derive(Clone, Copy, PartialEq)]
pub enum ServiceRequest {
    Close,
}
anvil_ecs::messages!(ServiceRequest);

#[derive(Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "one message per service open; the inline level table beats a Box"
)]
pub enum ServiceAnswer {
    /// The window to show, the NPC's record, a faction merchant's standing and a merchant's price discount.
    Opened {
        open: TradeOpen,
        record: String,
        faction: Option<FactionView>,
        discount: i32,
    },
    /// The player walked away (or the NPC is gone).
    Closed,
}
anvil_ecs::messages!(ServiceAnswer);

/// `Actor::GetUICloseDistance` stand-in.
const CLOSE_DISTANCE: f32 = 6.0;

/// The player's standing with a merchant's own faction (`Market::GetFactionDiscount`: the reputation the player has
/// with the NPC's `factions` pack, `FactionPack.myFaction`).
struct Standing {
    idx: usize,
    key: &'static str,
    value: f32,
    levels: gd_rules::faction::Levels,
}

impl Standing {
    /// The market discount (%): `GameEngine::GetFactionDiscountMultiplier` gets the value truncated to an int.
    fn discount(&self) -> i32 {
        self.levels.discount(self.value as i32 as f32)
    }
}

fn standing(
    db: &gd_formats::vfs::Database,
    npc: &gd_formats::arz::Record,
    factions: Option<&gd_game_core::factions::PlayerFactions>,
    loaded: Option<&gd_game_core::session::LoadedCharacter>,
) -> Option<Standing> {
    let gf = db.get(gd_rules::faction::GAME_FACTIONS)?;
    let (idx, key) = gd_rules::faction::index_of(gf, npc.str("factions")?)?;
    let value = factions
        .map(|f| f.value(idx))
        .or_else(|| loaded.and_then(|c| c.0.factions.factions.get(idx).map(|f| f.value)))
        .unwrap_or(0.0);
    Some(Standing {
        idx,
        key,
        value,
        levels: gd_rules::faction::Levels::from_record(gf),
    })
}

/// For a faction market (`friendlyNormalTable`).
fn faction_view(
    db: &gd_formats::vfs::Database,
    npc: &gd_formats::arz::Record,
    mrec: &gd_formats::arz::Record,
    factions: Option<&gd_game_core::factions::PlayerFactions>,
    loaded: Option<&gd_game_core::session::LoadedCharacter>,
) -> Option<FactionView> {
    mrec.str("friendlyNormalTable")?;
    let s = standing(db, npc, factions, loaded)?;
    let level = s.levels.level_of(s.value).map_or(0, |i| i as u32 + 1);
    let open = gd_rules::faction::TIERS.map(|(_, need)| level >= need);
    info!(
        "trade: faction ",
        s.key,
        " = ",
        s.value,
        " (",
        s.levels.tag(s.value),
        ")"
    );
    Some(FactionView {
        name_tag: gd_rules::faction::tag(s.idx).unwrap_or_default().to_owned(),
        value: s.value,
        levels: s.levels,
        open,
    })
}

/// Closes the open service; a market's refresh countdown starts and the NPC says goodbye.
fn close_service(
    visit: &mut ServiceVisit,
    timers: &mut MarketTimers,
    now: f64,
    db: &gd_formats::vfs::Database,
    says: &mut MessageWriter<NpcSay>,
) {
    visit.faction = None;
    visit.discount = 0;
    let Some(open) = visit.open.take() else {
        return;
    };
    says.write(NpcSay::Goodbye(open.npc()));
    if let TradeOpen::Vendor { key, market, .. } = open
        && let Some(mrec) = db.get_sym(market)
    {
        close_market(timers, now, key, mrec);
    }
}

/// Applies the [`ServiceRequest`]s, opens the service in reach and closes it when the player walks away.
#[inline(never)]
pub fn run_services(
    mut requests: MessageReader<ServiceRequest>,
    #[cfg(feature = "dev")] mut scratch: Local<gd_sim::nav::PathScratch>,
    mut answers: MessageWriter<ServiceAnswer>,
    mut visit: ResMut<ServiceVisit>,
    (mut markets, mut timers, time, session, rt, actors): (
        ResMut<Markets>,
        ResMut<MarketTimers>,
        Res<Time>,
        crate::session::Session,
        Option<NonSend<gd_game_core::story::StoryRuntime>>,
        Query<&gd_game_core::story::StoryActor>,
    ),
    data: Res<gd_game_core::data::GameData>,
    mut inv: ResMut<Inventory>,
    progress: Res<gd_game_core::progress::PlayerProgress>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    factions: Option<Res<gd_game_core::factions::PlayerFactions>>,
    // Plain NPCs have no `Combatant`: their radius is the record's.
    npcs: Query<(
        Entity,
        &GlobalTransform,
        &gd_game_core::character::Character,
    )>,
    mut players: Query<
        (
            &Transform,
            &mut gd_game_actors::movement::MovePath,
            &mut gd_game_core::player_orders::InteractTarget,
            &gd_game_core::combat::Combatant,
        ),
        With<gd_game_core::player::Player>,
    >,
    mut says: MessageWriter<NpcSay>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    #[cfg(feature = "dev")] nav: Res<gd_game_actors::nav::Nav>,
    // (opened, seconds the player has been in the world).
    #[cfg(feature = "dev")] (mut hook, mut fresh): (
        Local<(bool, f32)>,
        gd_game_core::session::NewSession,
    ),
) {
    #[cfg(feature = "dev")]
    if fresh.begun() {
        *hook = Default::default();
    }
    let now = time.elapsed_secs_f64();
    for r in requests.read() {
        match r {
            ServiceRequest::Close => {
                close_service(&mut visit, &mut timers, now, data.db, &mut says)
            }
        }
    }
    let Some((ptf, mut path, mut interact, pcb)) = players.single_mut() else {
        return;
    };
    // 3 s in: an answer sent before the UI is built after the loading screen is lost.
    #[cfg(feature = "dev")]
    if hooks.items.trade.is_some() {
        hook.1 += time.delta_secs();
    }
    #[cfg(feature = "dev")]
    if let Some(kind) = &hooks.items.trade
        && !hook.0
        && hook.1 >= 3.0
        && visit.open.is_none()
        && interact.0.is_none()
    {
        let nearest = npcs
            .iter()
            .filter(|(_, _, ch)| {
                service_of(data.db, ch.record.as_str())
                    .is_some_and(|k| k == kind || ch.record.as_str().contains(kind.as_str()))
            })
            .map(|(e, gt, _)| (e, gt.translation()))
            .min_by(|a, b| {
                a.1.distance(ptf.translation)
                    .total_cmp(&b.1.distance(ptf.translation))
            });
        match nearest {
            Some((e, at)) if at.distance(ptf.translation) < 40.0 => {
                hook.0 = true;
                interact.0 = Some(e);
                if let Some(p) =
                    crate::chests::path_near(&nav.0, &mut scratch, ptf.translation, at, 0.6)
                {
                    path.points = p;
                }
            }
            Some((_, at)) => info!(
                "trade test: nearest ",
                kind, " is at ", at.x, ",", at.z, ", too far"
            ),
            None => {}
        }
    }
    if let Some(open) = &visit.open {
        let far = npcs.get(open.npc()).map_or(true, |(_, gt, _)| {
            gt.translation().distance(ptf.translation) > CLOSE_DISTANCE
        });
        if far {
            close_service(&mut visit, &mut timers, now, data.db, &mut says);
            answers.write(ServiceAnswer::Closed);
        }
        return;
    }
    let Some(e) = interact.0 else { return };
    let Ok((_, gt, ch)) = npcs.get(e) else {
        return;
    };
    let Some(rec) = data.db.get_sym(ch.record) else {
        return;
    };
    // A plain NPC is `talk_input`'s.
    if service_of_class(rec.class).is_none() {
        return;
    }
    // A service NPC with a speech talks (`NpcMerchant::Converse` → `Npc::Converse`, which does nothing while the
    // NPC is unavailable, its talk cooldown included): `talk_input` takes it, in range or at the walk's end, so the
    // service does not depend on the click distance.
    if let (Some(rt), Ok(actor)) = (&rt, actors.get(e))
        && rt.story.npc_has_speech(actor.0)
    {
        return;
    }
    // `DefaultRequestNpcAction`: open at once within reach (3D), else at the walk's end
    // (`ControllerPlayerStateMoveToNpc::EndOfPathReached`).
    let d = gt.translation().distance(ptf.translation);
    let npc_radius =
        gd_game_core::combat::get_radius(Some(rec), gd_game_core::combat::ACTOR_RADIUS);
    if !crate::conversation::in_talk_range(d, pcb.radius, npc_radius) && !path.points.is_empty() {
        return;
    }
    interact.0 = None;
    path.points.clear();
    let mut faction = None;
    let mut discount = 0;
    let open = match rec.class {
        "NpcCaravan" => TradeOpen::Stash { npc: e },
        "NpcItemAscension" => TradeOpen::Ascension { npc: e },
        "NpcTransmuter" => TradeOpen::Illusionist { npc: e },
        "NpcEnchanter" => TradeOpen::Inventor { npc: e },
        "NpcCrafter" => TradeOpen::Crafter { npc: e },
        _ => {
            let difficulty = session.mode().difficulty;
            let Some(market) = gd_sim::items::market::market_file(rec, difficulty).map(Sym::new)
            else {
                return;
            };
            let at = gt.translation();
            let key = Sym::new(&gd_sim::items::market::market_key(
                ch.record.as_str(),
                at.x,
                at.z,
            ));
            discount = standing(data.db, rec, factions.as_deref(), loaded.as_deref())
                .map_or(0, |s| s.discount());
            match data.db.get_sym(market) {
                Some(mrec) => {
                    faction =
                        faction_view(data.db, rec, mrec, factions.as_deref(), loaded.as_deref());
                    let level = crate::monsters::placed_char_level(
                        data.db,
                        ch.record.as_str(),
                        progress.progress.level.max(1),
                    )
                    .max(1) as u32;
                    stock_market(
                        &mut markets,
                        &mut timers,
                        now,
                        key,
                        mrec,
                        &data,
                        &mut inv,
                        &session.loot(level, level),
                    );
                }
                None if !markets.0.contains_key(&key) => return,
                None => {}
            }
            TradeOpen::Vendor {
                key,
                market,
                npc: e,
            }
        }
    };
    info!("trade: open");
    says.write(NpcSay::Hello(e));
    visit.open = Some(open.clone());
    visit.faction.clone_from(&faction);
    visit.discount = discount;
    answers.write(ServiceAnswer::Opened {
        open,
        record: ch.record.as_str().to_owned(),
        faction,
        discount,
    });
}

/// An NPC's spoken line request: `Npc::SayHello` / `Npc::SayGoodbye`, or `Npc::Converse`'s greeting.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NpcSay {
    /// `SayHello` (only an NPC without a `conversation`).
    Hello(Entity),
    /// `SayGoodbye` (only an NPC without a `conversation`).
    Goodbye(Entity),
    /// `Npc::Converse`'s greeting, whatever the NPC's `conversation`.
    Greet(Entity),
}
anvil_ecs::messages!(NpcSay);

/// One `dialogPak` line: a `.wav` path played once in 3D at `at` (volume 0.8, fall-off 5.5, 44 100 Hz) in
/// the Dialog volume set.
#[derive(Clone, PartialEq)]
pub struct NpcVoice {
    pub npc: Entity,
    pub file: String,
    pub at: Vec3,
}
anvil_ecs::messages!(NpcVoice);

/// `DialogPak.longGreetingCountdown` (app seconds), reset to `longGreetingPeriod` by each greeting that found
/// it run out.
#[derive(Clone, Copy)]
pub struct LongGreeting(pub f64);
anvil_ecs::components!(LongGreeting);

#[derive(Clone, PartialEq)]
pub struct DialogPak {
    pub short: Vec<String>,
    pub long: Vec<String>,
    pub goodbye: Vec<String>,
    /// `longGreetingPeriod` (s): `(int)(value × 1000)` ms, 30 000 when that is 0.
    pub period: f64,
    /// The animation set slot of that name (case-insensitive), `None` when no slot has it.
    pub animation: gd_sim::anim::AnimType,
}

impl DialogPak {
    /// `DialogPak::Load`: `shortGreeting1..5`, `longGreeting1..5`, `goodbye1..5`, each non-empty one in order.
    pub fn load(rec: &gd_formats::arz::Record) -> Self {
        let list = |key: &str| {
            (1..=5)
                .filter_map(|i| rec.str(&text!(key, i)).map(str::to_owned))
                .collect()
        };
        let ms = (rec.f32("longGreetingPeriod").unwrap_or(0.0) * 1000.0) as i32;
        DialogPak {
            short: list("shortGreeting"),
            long: list("longGreeting"),
            goodbye: list("goodbye"),
            period: if ms == 0 { 30.0 } else { ms as f64 / 1000.0 },
            animation: rec
                .str("animation")
                .and_then(|a| {
                    gd_sim::anim::ANIM_TYPE_NAMES
                        .iter()
                        .position(|n| n.eq_ignore_ascii_case(a))
                })
                .and_then(gd_sim::anim::AnimType::from_index)
                .unwrap_or(gd_sim::anim::AnimType::None),
        }
    }

    /// `DialogPak::PickSound`: a goodbye picks from `goodbye`; a greeting picks a short one while the
    /// countdown runs, else restarts it and picks a long one (else a short one). `rand() % n`; a `.ogg`
    /// stream is refused (`SoundManager::Load`).
    pub fn pick(&self, goodbye: bool, now: f64, long_until: &mut f64) -> Option<&str> {
        fn one(list: &[String]) -> Option<&str> {
            (!list.is_empty()).then(|| list[gd_game_core::rng::usize(..list.len())].as_str())
        }
        let line = if goodbye {
            one(&self.goodbye)
        } else if now < *long_until {
            one(&self.short)
        } else {
            *long_until = now + self.period;
            one(&self.long).or_else(|| one(&self.short))
        }?;
        let b = line.as_bytes();
        let ogg = b.len() >= 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".ogg");
        (!ogg).then_some(line)
    }
}

/// Answers the [`NpcSay`]s with [`NpcVoice`]s; `DialogPak::Play` then plays the pak's `animation` slot
/// whether or not a line played (`AnimationSet::PlayAnimationIfAvailable`).
#[inline(never)]
fn say_lines(
    mut commands: Commands,
    mut says: MessageReader<NpcSay>,
    mut voices: MessageWriter<NpcVoice>,
    data: Res<gd_game_core::data::GameData>,
    time: Res<Time>,
    mut npcs: Query<(
        &GlobalTransform,
        &mut gd_game_core::character::Character,
        Option<&mut LongGreeting>,
    )>,
) {
    let now = time.elapsed_secs_f64();
    for say in says.read() {
        let (npc, goodbye, checked) = match *say {
            NpcSay::Hello(e) => (e, false, true),
            NpcSay::Goodbye(e) => (e, true, true),
            NpcSay::Greet(e) => (e, false, false),
        };
        let Ok((gt, mut ch, long)) = npcs.get_mut(npc) else {
            continue;
        };
        let Some(rec) = data.db.get_sym(ch.record) else {
            continue;
        };
        // Only an NPC without a `conversation`.
        if checked && rec.str("conversation").is_some() {
            continue;
        }
        let Some(pak) = rec.str("dialogPak").and_then(|p| data.db.get(p)) else {
            continue;
        };
        let mut until = long.as_deref().map_or(0.0, |l| l.0);
        let pak = DialogPak::load(pak);
        let line = pak.pick(goodbye, now, &mut until).map(str::to_owned);
        ch.play_scripted(pak.animation);
        match long {
            Some(mut l) => l.0 = until,
            None => {
                commands.entity(npc).try_put(LongGreeting(until));
            }
        }
        if let Some(file) = line {
            debug!("trade: ", ch.record, " says ", file);
            voices.write(NpcVoice {
                npc,
                file,
                at: gt.translation(),
            });
        }
    }
}
