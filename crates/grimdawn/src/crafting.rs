//! The blacksmith (`NpcCrafter`): its crafting window lists blueprints
//! (`gd_sim::items::crafting`), sorted into the window's five category tabs
//! (relics, melee, ranged, armour, other; by the made item's
//! type, [`gd_ui::state::crafting::GROUPS`]). Reagents are counted and taken from the bags, the material storage
//! (`reagents.gst`), the personal stash and the transfer stash, in that order.
//! Crafting costs the blueprint's creation cost and puts the items in the bags.
//! The crafting panel's search box ([`gd_ui::state::trade::TradeSearch`])
//! filters the list: a recipe shows when any of its search lines contains the
//! query, and a group whose recipes all filtered out hides its header
//! (`CraftList::FilterRows`, `CraftList::CacheQuery`). The lines are the product
//! item's `Item::GenerateSearchText`, format-stripped and lowercased
//! (`CraftList::BuildSearchLines`; port [`CraftList::fill_search_lines`]).
//! The Inventor's tabs: dismantling ([`dismantle`]), salvage ([`salvage`]),
//! set conversion ([`convert`]); reroll in `reroll.rs`.
use crate::prelude::*;
use crate::trade::{Stash, set_hover};
pub use gd_game::crafting::{convert_unlocked, dismantle_unlocked};
use gd_game_core::inventory::Inventory;
use gd_ui::state::crafting::CraftList;
use gd_ui::trade::CraftScrolled;
use gd_ui::window::{BarHold, ScrollOwner, ScrollThumb, bar_held};

/// Clicks in the crafting window: category tabs, group headers (collapse / expand), recipe rows,
/// the craft button; the wheel scrolls the list.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
pub fn craft_clicks(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    buttons: Res<ButtonInput<MouseButton>>,
    scroll: Res<anvil_app::input::AccumulatedMouseScroll>,
    window: Res<Window>,
    layout: Res<gd_ui::state::trade::TradeLayout>,
    trade: &mut ResMut<gd_ui::state::trade::Trade>,
    list: Option<Res<CraftList>>,
    stash: Option<Res<Stash>>,
    inv: Option<Res<Inventory>>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    capture: &mut gd_ui::state::inventory::UiCapture,
    mut requests: MessageWriter<gd_game::crafting::CraftRequest>,
    // Keyed by `Trade::version`, which restarts with each session; the search text last seen and its query.
    (mut rows, mut last, mut fresh): (
        Local<Option<(u64, bool, usize)>>,
        Local<(String, String)>,
        gd_game_core::session::NewSession,
    ),
    #[cfg(feature = "dev")] mut tested: Local<bool>,
    (pause, confirm): (
        Res<gd_game_core::pause::GamePause>,
        Res<gd_ui::apply::InvConfirm>,
    ),
    stack: &gd_ui::stack::StackWindow,
) {
    use gd_ui_kit::contains;
    if fresh.begun() {
        *rows = None;
        last.0.clear();
        last.1.clear();
    }
    if !matches!(trade.open, Some(crate::trade::TradeOpen::Crafter { .. })) {
        return;
    }
    let (Some(list), Some(inv)) = (list, inv) else {
        return;
    };
    if stash.is_none() || progress.is_none() {
        return;
    }
    let mut do_craft = false;
    #[cfg(feature = "dev")]
    if let Some(want) = hooks.items.craft.as_deref()
        && !*tested
        && let (Some(stash), Some(progress)) = (&stash, &progress)
    {
        *tested = true;
        let level = progress.progress.level.max(1) as u32;
        trade.recipe = list.recipes.iter().position(|r| r.bp.record.contains(want));
        if let Some(i) = trade.recipe {
            trade.tab = list.recipes[i].tab;
            let have: Vec<String> = list.recipes[i]
                .bp
                .reagents
                .iter()
                .map(|(n, q)| format!(gd_game_core::stash::count(n, &inv, stash), "/", q))
                .collect();
            info!(
                "craft test: ",
                list.recipes[i].bp.record,
                " cost ",
                list.recipes[i].bp.cost(level),
                " reagents ",
                Join(&have, ", ")
            );
        }
        do_craft = true;
        trade.version += 1;
    }
    let p = gd_ui_kit::cursor_px(&window);
    // The game menu, a modal question or the stack window takes every click and the wheel.
    if pause.menu
        || gd_ui::apply::question_up(&inv, trade, &confirm)
        || p.is_some_and(|p| stack.covers(p))
    {
        set_hover(trade, None);
        return;
    }
    if let Some(p) = p
        && buttons.just_pressed(MouseButton::Left)
        && trade.panel == gd_ui::state::trade::Panel::Craft
    {
        if layout.search.is_some_and(|r| contains(&r, p)) {
            set_hover(trade, None);
            trade.search.text.clear();
            trade.search.edit = Default::default();
            trade.search.focused = true;
            trade.version += 1;
            capture.0 = true;
            return;
        }
        if layout.clear_search.is_some_and(|r| contains(&r, p)) {
            set_hover(trade, None);
            trade.search.text.clear();
            trade.search.edit = Default::default();
            trade.version += 1;
            capture.0 = true;
            return;
        }
        if trade.search.focused {
            trade.search.focused = false;
            trade.version += 1;
        }
    }
    // The query is a function of the text: recomputed only when the text changes.
    let last = &mut *last;
    if last.0 != trade.search.text {
        last.0.clone_from(&trade.search.text);
        let query = trade.search.query();
        if last.1 != query {
            last.1 = query;
            if trade.scroll != 0 {
                trade.scroll = 0;
                trade.version += 1;
            }
        }
    }
    let key = (trade.version, list.search_lines_ready);
    let n = match *rows {
        Some((v, ready, n)) if (v, ready) == key => n,
        _ => {
            let n = list.row_count(trade.tab, &last.1, &trade.collapsed);
            *rows = Some((key.0, key.1, n));
            n
        }
    };
    let visible = match (layout.list, layout.rows.first()) {
        (Some(l), Some((_, r))) if r.h > 0.0 => (l.h / r.h) as usize,
        _ => 1,
    }
    .max(1);
    let max_scroll = n.saturating_sub(visible);
    if trade.scroll > max_scroll {
        trade.scroll = max_scroll;
    }
    let over = p.filter(|&p| layout.window.is_some_and(|wr| contains(&wr, p)));
    set_hover(
        trade,
        over.and_then(|p| layout.boxes.iter().find(|(_, r)| contains(r, p)))
            .map(|(it, _)| (it, None)),
    );
    if let Some(p) = over {
        capture.0 = true;
        if let Some(lr) = layout.list
            && contains(&lr, p)
            && scroll.line_delta.y + scroll.pixel_delta.y != 0.0
        {
            let s = (trade.scroll as i32
                - (scroll.line_delta.y + scroll.pixel_delta.y).signum() as i32 * 2)
                .clamp(0, max_scroll as i32) as usize;
            if s != trade.scroll {
                trade.scroll = s;
            }
        }
        if buttons.just_pressed(MouseButton::Left) {
            if let Some((t, _)) = layout.tabs.iter().find(|(_, r)| contains(r, p)) {
                trade.tab = *t;
                trade.recipe = None;
                trade.scroll = 0;
                trade.version += 1;
            } else if layout.list.is_some_and(|lr| contains(&lr, p)) {
                // Rows keep content coordinates (the pane shifts them): hit-test the scroll-shifted point.
                let line = layout.rows.first().map_or(0.0, |(_, r)| r.h);
                let q = Vec2::new(p.x, p.y + trade.scroll as f32 * line);
                // A group header collapses / expands its recipes (its collapse icon).
                if let Some((g, _)) = layout.headers.iter().find(|(_, r)| contains(r, q)) {
                    if let Some(i) = trade.collapsed.iter().position(|c| c == g) {
                        trade.collapsed.remove(i);
                    } else {
                        trade.collapsed.push(*g);
                    }
                    trade.version += 1;
                }
                if let Some((i, _)) = layout.rows.iter().find(|(_, r)| contains(r, q)) {
                    trade.recipe = Some(*i);
                    trade.version += 1;
                }
            } else if layout.craft.is_some_and(|r| contains(&r, p)) {
                do_craft = true;
            }
        }
    }
    if !do_craft {
        return;
    }
    let Some(r) = trade.recipe.and_then(|i| list.recipes.get(i)) else {
        return;
    };
    requests.write(gd_game::crafting::CraftRequest {
        bp: r.bp.clone(),
        enhancement: list.enhancement.clone(),
    });
    trade.version += 1;
}

/// Scrolls the crafting recipe list in place: `Trade::scroll` is not in `TradeSig`, so a wheel step, a bar
/// press or a held arrow / thumb drag moves the pane ([`CraftScrolled`]) and the bar's thumb
/// ([`ScrollThumb`]) without a rebuild. Runs after the rebuild and [`craft_clicks`].
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
pub fn craft_scroll(
    buttons: Res<ButtonInput<MouseButton>>,
    window: Res<Window>,
    time: Res<RealTime>,
    mut trade: ResMut<gd_ui::state::trade::Trade>,
    layout: Res<gd_ui::state::trade::TradeLayout>,
    list: Option<Res<CraftList>>,
    inv: Res<Inventory>,
    mut capture: ResMut<gd_ui::state::inventory::UiCapture>,
    mut panes: Query<(&CraftScrolled, &mut Node), Without<ScrollThumb>>,
    mut thumbs: Query<(&ScrollThumb, &mut Node), Without<CraftScrolled>>,
    (pause, confirm, stack): (
        Res<gd_game_core::pause::GamePause>,
        Res<gd_ui::apply::InvConfirm>,
        Res<gd_ui::stack::StackWindow>,
    ),
    mut held: Local<Option<BarHold>>,
    mut px: Local<f32>,
    (mut rows, mut fresh): (
        Local<Option<(u64, bool, usize)>>,
        gd_game_core::session::NewSession,
    ),
) {
    if fresh.begun() {
        *rows = None;
    }
    if !matches!(trade.open, Some(crate::trade::TradeOpen::Crafter { .. })) {
        *held = None;
        return;
    }
    let line = layout.rows.first().map_or(0.0, |(_, r)| r.h);
    let scroll_px = trade.scroll as f32 * line;
    for (s, mut node) in &mut panes {
        let top = Val::Px((-s.clip_y - scroll_px) * s.inv);
        if node.top != top {
            node.top = top;
        }
    }
    for (t, mut node) in &mut thumbs {
        if t.owner != ScrollOwner::Craft {
            continue;
        }
        let off = t.travel * (scroll_px / t.max).clamp(0.0, 1.0);
        let top = Val::Px(((t.base_y + off).round() + t.round_add) * t.inv);
        if node.top != top {
            node.top = top;
        }
    }
    let Some(list) = list.as_deref() else {
        *held = None;
        return;
    };
    if line <= 0.0 {
        *held = None;
        return;
    }
    let key = (trade.version, list.search_lines_ready);
    let n = match *rows {
        Some((v, ready, n)) if (v, ready) == key => n,
        _ => {
            let n = list.row_count(trade.tab, &trade.search.query(), &trade.collapsed);
            *rows = Some((key.0, key.1, n));
            n
        }
    };
    let visible = match (layout.list, layout.rows.first()) {
        (Some(l), Some((_, r))) if r.h > 0.0 => (l.h / r.h) as usize,
        _ => 1,
    }
    .max(1);
    let max_scroll = n.saturating_sub(visible);
    let max_px = max_scroll as f32 * line;
    let p = gd_ui_kit::cursor_px(&window);
    if pause.menu
        || gd_ui::apply::question_up(&inv, &trade, &confirm)
        || p.is_some_and(|p| stack.covers(p))
    {
        *held = None;
        return;
    }
    if !buttons.pressed(MouseButton::Left) {
        *held = None;
    }
    // `px` keeps the sub-row remainder while the shown scroll stays whole rows.
    if let Some(hold) = held.as_mut() {
        let Some(p) = p else {
            *held = None;
            return;
        };
        let v = bar_held(
            layout.list_bar,
            hold,
            p.y,
            time.delta_secs() * 1000.0,
            *px,
            max_px,
        );
        *px = v;
        let s = ((v / line).round() as usize).min(max_scroll);
        if s != trade.scroll {
            trade.scroll = s;
        }
        capture.0 = true;
        return;
    }
    // A row is the list item's `LineHeight` (23 units) at the UI scale.
    if buttons.just_pressed(MouseButton::Left)
        && let Some(p) = p
        && let Some(wr) = layout.window
        && gd_ui_kit::contains(&wr, p)
        && let Some(bar) = layout.list_bar
        && let Some((v, hold)) = bar.press(p, line / 23.0, scroll_px, max_px)
    {
        *px = v;
        *held = Some(hold);
        let s = ((v / line).round() as usize).min(max_scroll);
        if s != trade.scroll {
            trade.scroll = s;
        }
        capture.0 = true;
    }
}

/// The dismantle tab's action (`trade.go`, set after its warning prompt): sends the slot item to
/// `gd_game::crafting`.
pub fn dismantle(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    trade: &mut ResMut<gd_ui::state::trade::Trade>,
    mut requests: MessageWriter<gd_game::crafting::DismantleRequest>,
    #[cfg(feature = "dev")] stage: &mut MessageWriter<gd_game::crafting::StageItem>,
    #[cfg(feature = "dev")] mut tested: Local<bool>,
) {
    #[cfg(feature = "dev")]
    if hooks.items.dismantle
        && !*tested
        && matches!(trade.open, Some(crate::trade::TradeOpen::Inventor { .. }))
        && trade.slot.is_none()
    {
        *tested = true;
        trade.panel = gd_ui::state::trade::Panel::Dismantle;
        stage.write(gd_game::crafting::StageItem {
            which: gd_game::crafting::Stage::Contains(String::new()),
            go: true,
        });
    }
    if !trade.go
        || !matches!(trade.open, Some(crate::trade::TradeOpen::Inventor { .. }))
        || trade.panel != gd_ui::state::trade::Panel::Dismantle
    {
        return;
    }
    trade.go = false;
    if let Some(item) = trade.slot.take() {
        requests.write(gd_game::crafting::DismantleRequest(item));
    }
}

/// A dismantle's results ([`gd_game::crafting::DismantleResult`]): into the dismantle tab's result boxes
/// while the tab is shown, else back to the player (`ControllerPlayer::GiveDismantledItemToPlayer`).
/// Both boxes play the tab's sound (`UIDismantleTab.sound`; PORT: taken as its `dismantleItemSound`).
pub fn dismantle_results(
    mut msgs: MessageReader<gd_game::crafting::DismantleResult>,
    trade: &mut ResMut<gd_ui::state::trade::Trade>,
    data: Res<gd_game_core::data::GameData>,
    requests: &mut MessageWriter<gd_game_core::inventory::InvRequest>,
    sound: &mut MessageWriter<gd_game_core::visuals::PlaySound>,
) {
    for gd_game::crafting::DismantleResult(d) in msgs.read() {
        let shown = matches!(trade.open, Some(crate::trade::TradeOpen::Inventor { .. }))
            && trade.panel == gd_ui::state::trade::Panel::Dismantle;
        if !shown {
            for it in d.scrap.iter().chain(&d.bonus) {
                requests.write(gd_game_core::inventory::InvRequest::Stow(it.clone()));
            }
            continue;
        }
        let pak = data
            .db
            .get(gd_game::crafting::DISMANTLE)
            .and_then(|t| t.str("dismantleItemSound"))
            .filter(|p| !p.is_empty());
        for _ in d.scrap.iter().chain(&d.bonus) {
            if let Some(pak) = pak {
                sound.write(gd_game_core::visuals::PlaySound { pak, at: None });
            }
        }
        for it in gd_game::crafting::receive_dismantled(&mut trade.results, d.clone()) {
            requests.write(gd_game_core::inventory::InvRequest::Stow(it));
        }
        trade.version += 1;
    }
}

/// Puts what the Inventor's requests leave back into the window's slot, presses the button of a staged item
/// and rebuilds the window.
pub fn slot_returns(
    mut msgs: MessageReader<gd_game::crafting::SlotReturn>,
    trade: &mut ResMut<gd_ui::state::trade::Trade>,
) {
    for m in msgs.read() {
        if let Some(item) = &m.item {
            trade.slot = Some(item.clone());
        }
        trade.go |= m.go;
        trade.version += 1;
    }
}

/// The salvage tab (`dividing_table.dbr`, `UISalvagePanel::Load` / `UISalvagePanel::Update`).
/// The slot takes an equipment item; the cost is `salvage_cost`; the buttons
/// are all off when the item is missing or the money short (`UISalvagePanel::Update`:
/// `CurrentMoney < cost`); otherwise Keep Item and Keep Add-on need a
/// component (`HasRelic`) and Remove Augment an augment (`HasEnchantment`).
/// `EnchanterRecoveryConfigCmd::Execute`: Keep Add-on takes the component out
/// as an item of its own (given to the player) and destroys the item;
/// Remove Augment destroys only the augment (`RemoveEnchantment`); Keep Item
/// destroys the component (`RemoveRelic`) and the augment and gives the item
/// back. The cost is taken from the player's money in each case.
/// Each of the three buttons first opens the dialog manager's Yes / No box with its own warning
/// (`tagDividingKeepComponentWarning`, `tagDividingKeepItemWarning`, `tagDividingRemoveAugmentWarning`);
/// only Yes sends the request.
pub fn salvage(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    trade: &mut ResMut<gd_ui::state::trade::Trade>,
    mut requests: MessageWriter<gd_game::crafting::SalvageRequest>,
    #[cfg(feature = "dev")] stage: &mut MessageWriter<gd_game::crafting::StageItem>,
    #[cfg(feature = "dev")] mut tested: Local<bool>,
) {
    use gd_ui::state::trade::Button;
    if !matches!(trade.open, Some(crate::trade::TradeOpen::Inventor { .. }))
        || trade.panel != gd_ui::state::trade::Panel::Recover
    {
        return;
    }
    #[cfg(feature = "dev")]
    if let Some(k) = hooks.items.salvage.clone()
        && !*tested
        && trade.slot.is_none()
    {
        *tested = true;
        trade.salvage = Some(match k.as_str() {
            "addon" => Button::KeepAddon,
            "augment" => Button::RemoveAugment,
            _ => Button::KeepItem,
        });
        stage.write(gd_game::crafting::StageItem {
            which: gd_game::crafting::Stage::Contains(
                hooks.items.salvage_pick.clone().unwrap_or_default(),
            ),
            go: k != "look",
        });
    }
    if !trade.go {
        return;
    }
    trade.go = false;
    let (Some(which), Some(item)) = (trade.salvage.take(), trade.slot.take()) else {
        return;
    };
    let kind = match which {
        Button::KeepAddon => gd_game::crafting::SalvageKind::KeepAddon,
        Button::RemoveAugment => gd_game::crafting::SalvageKind::RemoveAugment,
        _ => gd_game::crafting::SalvageKind::KeepItem,
    };
    requests.write(gd_game::crafting::SalvageRequest { item, kind });
}

/// The convert tab (`convert_table.dbr`, rules in `gd_sim::items::convert`,
/// `UIEnchanterConvertTab::OnButton`): the create button converts the slot item at once (no prompt; a
/// `blacklistedSets` item gets the refusal notice instead). The new item goes to the bags; the slot
/// keeps it when they are full.
pub fn convert(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    trade: &mut ResMut<gd_ui::state::trade::Trade>,
    mut requests: MessageWriter<gd_game::crafting::ConvertRequest>,
    #[cfg(feature = "dev")] stage: &mut MessageWriter<gd_game::crafting::StageItem>,
    #[cfg(feature = "dev")] mut tested: Local<bool>,
) {
    if !matches!(trade.open, Some(crate::trade::TradeOpen::Inventor { .. })) {
        return;
    }
    #[cfg(feature = "dev")]
    let test = hooks.items.convert.clone();
    #[cfg(feature = "dev")]
    if let Some(k) = &test
        && !*tested
        && trade.slot.is_none()
    {
        *tested = true;
        trade.panel = gd_ui::state::trade::Panel::Convert;
        trade.random_set = k == "random";
        stage.write(gd_game::crafting::StageItem {
            which: gd_game::crafting::Stage::Convertible {
                random: trade.random_set,
            },
            go: true,
        });
    }
    if trade.panel != gd_ui::state::trade::Panel::Convert || !trade.go {
        return;
    }
    trade.go = false;
    let Some(item) = trade.slot.take() else {
        return;
    };
    requests.write(gd_game::crafting::ConvertRequest {
        item,
        random: trade.random_set,
        #[cfg(feature = "dev")]
        test: test.is_some(),
    });
}
