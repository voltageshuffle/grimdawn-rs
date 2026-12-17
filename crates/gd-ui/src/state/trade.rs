//! The NPC windows' UI state: the open merchant / stash / crafter ([`Trade`]), its screen layout
//! ([`TradeLayout`]), the search box, the dialog prompts and the item-slot panels. The binary's
//! `trade` / `crafting` / `illusion` input systems read and change it; `gd_ui::trade` draws it.
use crate::prelude::*;
use gd_formats::save::item::Item;
use gd_formats::ui::Rect as URect;
use gd_game::trade::{FactionView, TradeOpen};

/// The edit boxes' clipboard (vendor search, stack window, devotion search). PORT: process-local; the engine uses
/// the OS one.
#[derive(Default)]
pub struct Clipboard(pub String);
anvil_ecs::resources!(Clipboard);

/// The NPC windows' input (merchant, stash, crafting panels): the systems that
/// take only the clicks no window took order after it (`ui/apply.rs` `world_click`).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct TradeInputSet;
anvil_ecs::system_sets!(TradeInputSet);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Craft,
    /// The Inventor's component salvage tab (`enchanterRecoverTab`,
    /// `dividing_table.dbr`).
    Recover,
    Dismantle,
    Convert,
    Reroll,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Button {
    Tab(Panel),
    Kind(gd_game::reroll::Kind),
    Go,
    KeepItem,
    KeepAddon,
    RemoveAugment,
    ConvertMode(bool),
    IllusionSlot(usize),
    IllusionPick(usize),
    IllusionPage(bool),
    IllusionSwap,
    Close,
}

#[derive(Default)]
pub struct Trade {
    pub open: Option<TradeOpen>,
    pub version: u64,
    pub tab: usize,
    /// The tab the vendor window showed last (kept across merchants and
    /// openings; the window object persists in the engine).
    pub vendor_tab: usize,
    pub transfer: bool,
    /// In the transfer view: the Materials (0) or Components (1) tab instead
    /// of a page (`MaterialWindow` / `RelicWindow`, the `reagents.gst` store).
    pub reagents: Option<usize>,
    pub recipe: Option<usize>,
    pub scroll: usize,
    /// Crafting: the collapsed recipe groups ([`crate::state::crafting::GROUPS`] indices); their headers
    /// show `listboxcollapsedicon` and list no recipes until clicked again.
    pub collapsed: Vec<usize>,
    pub npc_record: String,
    pub faction: Option<FactionView>,
    /// The open merchant's price discount (%, `gd_game::trade::ServiceVisit::discount`).
    pub discount: i32,
    pub panel: Panel,
    pub slot: Option<Item>,
    /// The dismantle tab's take-only result boxes `dismantleBox1` (scrap) / `dismantleBox2` (bonus or the
    /// returned component), filled by `gd_game::crafting::receive_dismantled` (`crafting::dismantle_results`).
    pub results: [Option<Item>; 2],
    pub kind: Option<gd_game::reroll::Kind>,
    /// The dismantle warning prompt is showing (`ui/confirm.rs`'s box) and what it shows of the mouse (the
    /// look of [`Trade::prompt`]'s box too).
    pub confirm: bool,
    pub confirm_look: gd_ui_kit::confirm::Look,
    pub prompt: Option<Prompt>,
    pub go: bool,
    /// Which of the dismantle / reroll tabs the player's story tokens unlock
    /// (dismantle / convert / reroll: `MainPlayerCanUseDismantle` / `Convert` / `Reroll`).
    pub tabs_unlocked: [bool; 3],
    pub salvage: Option<Button>,
    /// The convert tab's mode: `randomSetButton` (else `sameSetButton`, the
    /// default).
    pub random_set: bool,
    pub hover: Option<(Item, Option<u64>)>,
    pub illusion: crate::state::illusion::IllusionView,
    pub search: TradeSearch,
}
anvil_ecs::resources!(Trade);

/// Whose stock a search ran over.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SearchSource {
    Vendor(gd_formats::sym::Sym),
    Stash { transfer: bool },
    Crafter,
}

/// The trade windows' search box: its text, focus, and what the
/// text finds in the open market or stash; the crafting panel filters its recipe list with the query instead.
#[derive(Default)]
pub struct TradeSearch {
    pub text: String,
    pub focused: bool,
    pub edit: gd_sim::edit::EditState,
    pub hits: Vec<Vec<(u32, u32)>>,
    pub searched: Option<(String, SearchSource)>,
}

impl TradeSearch {
    pub fn query(&self) -> String {
        gd_sim::items::market::search_query(&self.text)
    }
}

pub struct DismissPrompt;
anvil_ecs::messages!(DismissPrompt);

/// The dialog manager's box over the vendor / caravan window (`ui/confirm.rs`); it takes every click while up,
/// Esc and its close button answer No (the binary's `trade_clicks`). `BuyPage`: the caravan's buy tab question
/// `tagTransferPurchase01` with the cost (`gd_game_core::stash::StashRequest::BuyPage`, sent on Yes); `Message`: an
/// Ok box, a refusal of gd-game ([`gd_game::trade::TradeRefused`]) or the buy tab's short-of-gold box.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Prompt {
    BuyPage { transfer: bool, cost: u64 },
    Message(gd_game::trade::TradeRefused),
}

impl Prompt {
    pub fn text(&self) -> (&'static str, Option<u64>) {
        match *self {
            Prompt::BuyPage { cost, .. } => ("tagTransferPurchase01", Some(cost)),
            Prompt::Message(r) => (r.tag, r.arg),
        }
    }
}

/// The open window's search box record (its `Style` and `Width` size the text, the binary's
/// `search_input`): the vendor's `marketSearchBox`, the caravan window's `searchBox`, the
/// crafting panel's `searchBox`; `None` for a window without one.
pub fn search_box_record(open: &TradeOpen) -> Option<&'static str> {
    match open {
        TradeOpen::Vendor { .. } => Some("records/ui/vendors/vendor_searchbox.dbr"),
        TradeOpen::Stash { .. } => Some("records/ui/caravan/caravan_searchbox.dbr"),
        TradeOpen::Crafter { .. } => {
            Some("records/ui/inventor/craftingpanel/crafting_searchbox.dbr")
        }
        _ => None,
    }
}

impl Trade {
    pub fn shop(
        &self,
        loaded: Option<&gd_game_core::session::LoadedCharacter>,
    ) -> Option<gd_game::trade::Shop> {
        let Some(TradeOpen::Vendor { key, market, .. }) = &self.open else {
            return None;
        };
        Some(gd_game::trade::Shop {
            key: *key,
            market: *market,
            difficulty: loaded.map_or(0, |c| c.0.info.difficulty()),
        })
    }

    /// Empties the item slot and the dismantle result boxes (window closed, tab switched: each box's
    /// show(false), `DismantleItemBox::Show` / `ResultItemBox::Show` for the dismantle tab's three boxes).
    pub fn take_boxes(&mut self) -> Vec<Item> {
        let [a, b] = core::mem::take(&mut self.results);
        self.slot.take().into_iter().chain(a).chain(b).collect()
    }

    pub fn slot_panel(&self) -> bool {
        matches!(
            self.open,
            Some(TradeOpen::Ascension { .. } | TradeOpen::Inventor { .. })
        )
    }

    pub fn slot_box(&self) -> gd_game::crafting::SlotBox {
        use gd_game::crafting::SlotBox;
        match (&self.open, self.panel) {
            (Some(TradeOpen::Ascension { .. }), _) => SlotBox::Ascension,
            (_, Panel::Recover) => SlotBox::Recover,
            (_, Panel::Reroll) => SlotBox::Reroll,
            (_, Panel::Convert) => SlotBox::Convert,
            (_, Panel::Craft | Panel::Dismantle) => SlotBox::Dismantle,
        }
    }

    pub fn accepts(&self, item: &Item, data: &gd_game_core::data::GameData) -> Result<(), String> {
        let idb = data.db;
        gd_game::crafting::slot_accepts(idb, self.slot_box(), item)
    }
}

#[derive(Default, Clone)]
pub struct TradeLayout {
    pub window: Option<URect>,
    pub grid: Option<(URect, f32)>,
    pub tabs: Vec<(usize, URect)>,
    pub toggle: Option<URect>,
    pub rows: Vec<(usize, URect)>,
    /// Crafting: the group headers' rows ([`crate::state::crafting::GROUPS`] index); a click collapses /
    /// expands the group (`crafting::craft_clicks`).
    pub headers: Vec<(usize, URect)>,
    pub craft: Option<URect>,
    pub boxes: Vec<(Item, URect)>,
    pub list: Option<URect>,
    /// The recipe list's scroll bar (its arrows and track take clicks, `crafting::craft_clicks`).
    pub list_bar: Option<crate::window::Bar>,
    pub reagent_tabs: Vec<(usize, URect)>,
    pub reagent_boxes: Vec<(String, URect)>,
    pub buy: Option<URect>,
    pub sort: Option<URect>,
    pub slot: Option<URect>,
    pub results: Vec<(usize, URect)>,
    pub buttons: Vec<(Button, URect)>,
    pub swap_button: Option<URect>,
    pub confirm: Option<gd_ui_kit::confirm::ConfirmRects>,
    pub ok: Option<(URect, Option<URect>)>,
    pub search: Option<URect>,
    pub clear_search: Option<URect>,
}
anvil_ecs::resources!(TradeLayout);
