//! Merchants, the personal stash and the crafter windows' UI state ([`Trade`]).
//!
//! * Clicking an `NpcMerchant` walks to it and opens its market window
//!   (`records/ui/vendors/vendor_mastertable.dbr`) next to the inventory. Reach, the market, its stock and
//!   faction tiers are `gd_game::trade`'s, the tabs and prices `gd_sim::items::market`'s. Left click buys
//!   into the bags; right click on a bag item sells it into the buyback tab; a held item clicked on the
//!   window is sold. Ctrl + left click on a stash stack opens the stack window. The window opens on the
//!   first stocked tab unless the tab picked last ([`Trade::vendor_tab`], any merchant) is stocked; empty
//!   tabs cannot be picked.
//! * The search boxes of the vendor, caravan and crafting windows: [`search`].
//! * Clicking an `NpcCaravan` opens the personal stash (`records/ui/caravan/caravan_window.dbr`): its pages
//!   come from and go back to the character file; the toggle button (`ToggleStashButton`) switches to the
//!   shared transfer stash (`transfer.gst`). Pages can be bought and sorted.
//! * Clicking an `NpcCrafter` opens the crafting window (`crafting.rs`); an `NpcTransmuter` the
//!   Illusionist's (`illusion.rs`); the Inventor / Runekeeper item-slot panels: [`panel`].
//!
//! The windows close with Esc or the inventory toggle (`ServiceRequest::Close`, whoever sends it), or when
//! gd-game closes the service (walking away, `ServiceAnswer::Closed`); [`service_answers`] owns the reset.
//!
//! [`Trade`] is marked changed only when a field's value changes: the input helpers take the `ResMut` itself,
//! read through `Deref` and assign a field only after comparing it ([`set_hover`] for the hovered item), so its
//! change flag (`doll.rs` looks, [`search_hits`], [`boxed_items`]) means a real change.
mod panel;
mod search;
mod vendor;

use crate::prelude::*;
use gd_formats::save::item::Item;
pub use gd_game::stash::init_stash;
pub use gd_game::trade::{Markets, TradeOpen};
use gd_game::trade::{ServiceAnswer, ServiceRequest};
use gd_game_core::inventory::Inventory;
use gd_game_core::player::Player;
use gd_game_core::progress::PlayerProgress;
pub use gd_game_core::stash::Stash;
use gd_ui::state::inventory::UiCapture;
use gd_ui::state::trade::{
    Clipboard, DismissPrompt, Panel, Trade, TradeInputSet, TradeLayout, TradeSearch,
};
use search::{search_hits, search_input};

pub struct TradePlugin;

impl Plugin for TradePlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<Trade>()
            .init_default::<TradeLayout>()
            .init_default::<Clipboard>()
            .add_message::<DismissPrompt>()
            .add_systems(
                PreUpdate,
                search_input
                    .run_if(in_state(gd_ui::state::session::AppState::InGame))
                    .after(anvil_app::input::InputSystems)
                    .before(gd_ui::gamemenu::GameMenuInputSet)
                    .before(gd_ui::state::options::OptionsInputSet),
            )
            .add_systems(
                Update,
                (
                    search_hits.after(trade_inputs),
                    gd_ui::trade::animate_search,
                )
                    .in_set(gd_ui_kit::UiPlaySet),
            )
            .add_systems(
                Update,
                (service_answers, trade_inputs)
                    .chain()
                    .in_set(TradeInputSet)
                    .in_set(gd_ui_kit::UiInputSet)
                    .after(gd_game_core::inventory::InventorySet)
                    .after(init_stash)
                    .after(gd_game::trade::run_services)
                    .before(gd_game_core::player::PlayerSet),
            )
            .add_systems(
                Update,
                boxed_items
                    .after(TradeInputSet)
                    .before(gd_game::save::SaveStage::Save),
            );
    }
}

/// [`Trade::hover`] is not `hover` (the item under the cursor and its price).
#[inline]
pub(crate) fn hover_differs(trade: &Trade, hover: Option<(&Item, Option<u64>)>) -> bool {
    trade.hover.as_ref().map(|(it, price)| (it, *price)) != hover
}

/// Sets [`Trade::hover`] to `hover`, cloning and writing only when it differs. An item borrowed from `trade`
/// itself goes through [`hover_differs`] and a plain assignment instead.
#[inline]
pub(crate) fn set_hover(trade: &mut ResMut<Trade>, hover: Option<(&Item, Option<u64>)>) {
    if hover_differs(trade, hover) {
        trade.hover = hover.map(|(it, price)| (it.clone(), price));
    }
}

/// Keeps `gd_game::save::BoxedItems` equal to the items in the window boxes ([`Trade::slot`],
/// [`Trade::results`]), so every save writes them (they are in no bag while they sit there).
fn boxed_items(trade: Res<Trade>, mut boxed: ResMut<gd_game::save::BoxedItems>) {
    if !trade.is_changed() {
        return;
    }
    let now = || trade.slot.iter().chain(trade.results.iter().flatten());
    if !now().eq(boxed.0.iter()) {
        boxed.0 = now().cloned().collect();
    }
}

/// Closes the window (the inventory window closed, the Illusionist's close button) with `ServiceRequest::Close`,
/// resets it on any `ServiceRequest::Close`, and shows what a `ServiceAnswer` says.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn service_answers(
    mut commands: Commands,
    fonts: Res<gd_ui_kit::text::FontCache>,
    stash: Option<Res<Stash>>,
    mut trade: ResMut<Trade>,
    markets: Res<Markets>,
    mut panels: ResMut<gd_ui::UiPanels>,
    data: Res<gd_game_core::data::GameData>,
    mut answers: MessageReader<ServiceAnswer>,
    (mut requests, mut seen): (
        ResMut<anvil_ecs::message::Messages<ServiceRequest>>,
        Local<anvil_ecs::message::MessageCursor<ServiceRequest>>,
    ),
) {
    let closed = seen
        .read(&requests)
        .filter(|r| matches!(r, ServiceRequest::Close))
        .count()
        > 0;
    if closed && trade.open.is_some() {
        trade.illusion = Default::default();
        trade.open = None;
        trade.version += 1;
    }
    if let Some(open) = &trade.open {
        let alone = matches!(open, TradeOpen::Illusionist { .. });
        if (!panels.character && !alone) || trade.illusion.close {
            trade.illusion = Default::default();
            trade.open = None;
            trade.version += 1;
            requests.write(ServiceRequest::Close);
        }
    }
    for answer in answers.read() {
        let (open, record, faction, discount) = match answer {
            ServiceAnswer::Closed => {
                if trade.open.take().is_some() {
                    trade.illusion = Default::default();
                    trade.version += 1;
                }
                continue;
            }
            ServiceAnswer::Opened {
                open,
                record,
                faction,
                discount,
            } => (open, record, faction, discount),
        };
        match open {
            TradeOpen::Illusionist { .. } => trade.illusion = Default::default(),
            TradeOpen::Inventor { .. } => {
                trade.slot = None;
                trade.panel = Panel::Recover;
                trade.recipe = None;
                trade.scroll = 0;
            }
            TradeOpen::Crafter { .. } => {
                let Some(rec) = data.db.get(record) else {
                    continue;
                };
                let learned = stash
                    .as_ref()
                    .map(|s| s.formulas.formula_records())
                    .unwrap_or_default();
                let list =
                    gd_ui::state::crafting::CraftList::build(&data, rec, &learned, |t: &str| {
                        fonts.tag(t).to_string()
                    });
                info!("crafting: ", list.recipes.len(), " recipes");
                commands.insert_resource(list);
                trade.recipe = None;
                trade.scroll = 0;
                trade.panel = Panel::Craft;
            }
            TradeOpen::Vendor { .. } | TradeOpen::Stash { .. } | TradeOpen::Ascension { .. } => {}
        }
        trade.open = Some(open.clone());
        trade.faction = faction.clone();
        trade.discount = *discount;
        trade.npc_record = record.clone();
        trade.tab = 0;
        trade.search = TradeSearch::default();
        if let Some(f) = &trade.faction {
            trade.tab = f
                .open
                .iter()
                .position(|o| *o)
                .unwrap_or(gd_sim::items::market::BUYBACK_TAB);
        } else if let TradeOpen::Vendor { key, .. } = open {
            // `MarketWindow::SetVisible` (window show): starts from the tab shown last time.
            trade.tab = markets.0.get(key).map_or(0, |pages| {
                gd_sim::items::market::opening_tab(pages, trade.vendor_tab)
            });
        }
        trade.version += 1;
        if matches!(open, TradeOpen::Illusionist { .. }) {
            panels.character = false;
            continue;
        }
        panels.character = true;
        panels.skills = false;
        if panels.tab == 0 {
            panels.tab = 1;
        }
    }
}
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
#[inline(never)]
pub(super) fn trade_inputs(
    mut trade: ResMut<gd_ui::state::trade::Trade>,
    mut capture: ResMut<gd_ui::state::inventory::UiCapture>,
    mut sound: MessageWriter<gd_game_core::visuals::PlaySound>,
    mut stack: ResMut<gd_ui::stack::StackWindow>,
    mut inv_requests: MessageWriter<gd_game_core::inventory::InvRequest>,
    a: (
        Res<ButtonInput<MouseButton>>,
        Res<ButtonInput<KeyCode>>,
        Res<Window>,
        Res<gd_ui::state::trade::TradeLayout>,
        Res<Markets>,
        Option<Res<Stash>>,
        Option<Res<Inventory>>,
        Option<Res<PlayerProgress>>,
        Option<Res<gd_game_core::session::LoadedCharacter>>,
        Res<gd_game_core::data::GameData>,
        (
            MessageReader<gd_ui::state::trade::DismissPrompt>,
            MessageWriter<ServiceRequest>,
        ),
        (
            MessageWriter<gd_game::trade::BuyRequest>,
            MessageWriter<gd_game_core::stash::StashRequest>,
            MessageWriter<gd_game_core::inventory::ApplyRequest>,
            MessageWriter<gd_game::trade::SellHeld>,
        ),
        Res<gd_ui::apply::InvConfirm>,
    ),
    b: (
        MessageReader<gd_game::trade::TradeDone>,
        MessageReader<gd_game::trade::TradeRefused>,
    ),
    c: (
        Res<ButtonInput<MouseButton>>,
        Res<anvil_app::input::AccumulatedMouseScroll>,
        Res<Window>,
        Res<gd_ui::state::trade::TradeLayout>,
        Option<Res<gd_ui::state::crafting::CraftList>>,
        Option<Res<crate::trade::Stash>>,
        Option<Res<gd_game_core::inventory::Inventory>>,
        Option<Res<gd_game_core::progress::PlayerProgress>>,
        MessageWriter<gd_game::crafting::CraftRequest>,
        (
            Local<Option<(u64, bool, usize)>>,
            Local<(String, String)>,
            gd_game_core::session::NewSession,
        ),
        (
            Res<gd_game_core::pause::GamePause>,
            Res<gd_ui::apply::InvConfirm>,
        ),
    ),
    d: (
        Res<ButtonInput<MouseButton>>,
        Res<ButtonInput<KeyCode>>,
        Res<Window>,
        Res<gd_ui::state::trade::TradeLayout>,
        Option<Res<Inventory>>,
        Res<gd_game_core::data::GameData>,
        Option<NonSend<gd_game_core::story::StoryRuntime>>,
        MessageWriter<gd_game_core::story::Notify>,
        Res<gd_ui::apply::InvConfirm>,
    ),
    e: MessageWriter<gd_game::crafting::DismantleRequest>,
    f: MessageWriter<gd_game::crafting::SalvageRequest>,
    g: MessageWriter<gd_game::crafting::ConvertRequest>,
    h: MessageWriter<gd_game::reroll::RerollRequest>,
    rest: (
        MessageReader<gd_game::crafting::SlotReturn>,
        (
            MessageReader<gd_game::crafting::DismantleResult>,
            Res<gd_game_core::data::GameData>,
        ),
        (
            Res<ButtonInput<MouseButton>>,
            Res<Window>,
            Res<gd_ui::state::trade::TradeLayout>,
            Option<Res<gd_game_core::inventory::Inventory>>,
            Option<Res<gd_game::illusion::Illusions>>,
            Res<gd_game_core::session::Choice>,
            Res<gd_game_core::data::GameData>,
            Res<gd_ui_kit::text::FontCache>,
            MessageWriter<gd_game::illusion::ApplyIllusions>,
            MessageWriter<gd_game_actors::weapon_sets::SwapWeapons>,
            Local<Option<bool>>,
        ),
    ),
    #[cfg(feature = "dev")] mut stage: MessageWriter<gd_game::crafting::StageItem>,
    #[cfg(feature = "dev")] dev: (
        (
            Res<gd_game_core::hooks::Hooks>,
            Local<bool>,
            Local<Option<Vec<gd_game_core::hooks::Click>>>,
            Res<Time>,
            MessageWriter<gd_game::trade::SellRequest>,
        ),
        Res<gd_game_core::hooks::Hooks>,
        Local<bool>,
        Res<gd_game_core::hooks::Hooks>,
        Res<gd_game_core::hooks::Hooks>,
        Local<bool>,
        Res<gd_game_core::hooks::Hooks>,
        Local<bool>,
        Res<gd_game_core::hooks::Hooks>,
        Local<bool>,
        Res<gd_game_core::hooks::Hooks>,
        Local<bool>,
        Res<gd_game_core::hooks::Hooks>,
        Local<bool>,
    ),
) {
    #[cfg(feature = "dev")]
    vendor::trade_clicks(
        dev.0,
        a.0,
        a.1,
        a.2,
        a.3,
        &mut trade,
        a.4,
        a.5,
        a.6,
        a.7,
        a.8,
        &mut capture,
        a.9,
        &mut sound,
        a.10,
        a.11,
        a.12,
        &mut stack,
    );
    #[cfg(not(feature = "dev"))]
    vendor::trade_clicks(
        a.0,
        a.1,
        a.2,
        a.3,
        &mut trade,
        a.4,
        a.5,
        a.6,
        a.7,
        a.8,
        &mut capture,
        a.9,
        &mut sound,
        a.10,
        a.11,
        a.12,
        &mut stack,
    );
    vendor::trade_done(b.0, b.1, &mut trade);
    #[cfg(feature = "dev")]
    crate::crafting::craft_clicks(
        dev.1,
        c.0,
        c.1,
        c.2,
        c.3,
        &mut trade,
        c.4,
        c.5,
        c.6,
        c.7,
        &mut capture,
        c.8,
        c.9,
        dev.2,
        c.10,
        &stack,
    );
    #[cfg(not(feature = "dev"))]
    crate::crafting::craft_clicks(
        c.0,
        c.1,
        c.2,
        c.3,
        &mut trade,
        c.4,
        c.5,
        c.6,
        c.7,
        &mut capture,
        c.8,
        c.9,
        c.10,
        &stack,
    );
    #[cfg(feature = "dev")]
    panel::panel_clicks(
        dev.3,
        d.0,
        d.1,
        d.2,
        d.3,
        &mut trade,
        d.4,
        d.5,
        d.6,
        d.7,
        &mut capture,
        &mut sound,
        &mut inv_requests,
        d.8,
        &stack,
    );
    #[cfg(not(feature = "dev"))]
    panel::panel_clicks(
        d.0,
        d.1,
        d.2,
        d.3,
        &mut trade,
        d.4,
        d.5,
        d.6,
        d.7,
        &mut capture,
        &mut sound,
        &mut inv_requests,
        d.8,
        &stack,
    );
    #[cfg(feature = "dev")]
    crate::crafting::dismantle(dev.4, &mut trade, e, &mut stage, dev.5);
    #[cfg(not(feature = "dev"))]
    crate::crafting::dismantle(&mut trade, e);
    #[cfg(feature = "dev")]
    crate::crafting::salvage(dev.6, &mut trade, f, &mut stage, dev.7);
    #[cfg(not(feature = "dev"))]
    crate::crafting::salvage(&mut trade, f);
    #[cfg(feature = "dev")]
    crate::crafting::convert(dev.8, &mut trade, g, &mut stage, dev.9);
    #[cfg(not(feature = "dev"))]
    crate::crafting::convert(&mut trade, g);
    #[cfg(feature = "dev")]
    crate::reroll::reroll(&mut trade, h, dev.10, &mut stage, dev.11);
    #[cfg(not(feature = "dev"))]
    crate::reroll::reroll(&mut trade, h);
    crate::crafting::slot_returns(rest.0, &mut trade);
    crate::crafting::dismantle_results(
        rest.1.0,
        &mut trade,
        rest.1.1,
        &mut inv_requests,
        &mut sound,
    );
    #[cfg(feature = "dev")]
    crate::illusion::illusion_clicks(
        dev.12,
        rest.2.0,
        rest.2.1,
        rest.2.2,
        &mut trade,
        rest.2.3,
        rest.2.4,
        rest.2.5,
        rest.2.6,
        rest.2.7,
        &mut capture,
        rest.2.8,
        rest.2.9,
        rest.2.10,
        dev.13,
    );
    #[cfg(not(feature = "dev"))]
    crate::illusion::illusion_clicks(
        rest.2.0,
        rest.2.1,
        rest.2.2,
        &mut trade,
        rest.2.3,
        rest.2.4,
        rest.2.5,
        rest.2.6,
        rest.2.7,
        &mut capture,
        rest.2.8,
        rest.2.9,
        rest.2.10,
    );
}
