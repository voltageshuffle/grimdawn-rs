//! The component / augment / transmuter apply mode's look (rules: `gd_game::inventory`;
//! transmuters `gd_game_core::illusion::transmute_check`, `CursorHandlerTransmute`).
//!
//! Highlights (`CursorHandlerRelicCombine::GetInventoryHighlights`,
//! `CursorHandlerEnchant::GetInventoryHighlights`): the selected component's cell blue, the hovered
//! item green when it can take it (`CanRelicBeUsedOn` / `CanBeUsedOn`), else red, at 0.5 alpha.
//! PORT: every valid target (`Inventory::apply_targets`) is drawn green with a bright 2 px border,
//! not only the hovered one.
//!
//! Cancel (`Inventory::cancel_apply`): Esc while no confirmation is up (`CursorHandlerEnchant::Escape`),
//! closing the character window and hiding the stash window ([`stash_closed`]). A right click is the
//! mode's click, not a cancel. A world click, either button, ends the mode ([`world_click`]).
//!
//! The confirmation (`DialogManager::AddDialog`) is the generic Yes / No box; it takes every click
//! while up; Esc and the close button answer No (PORT).
//!
//! The drop key (action 32) does what a world click does, with no mouse-over-world test and whatever
//! window is open ([`drop_key`]).
//!
//! The same box asks the tonics' and faction writs' questions (`consumables::UseAnswer`), the
//! soulbound / untradeable destroy questions (`item_drop::DestroyAnswer`), `tagMoveReagentsConfirm`
//! and `tagCaravanSort` (`CharacterWindow::OnButtonEvent`: skipped with option "sortConfirmBypass").
use super::contains;
use super::window::Rebuild;
use crate::prelude::*;
use crate::state::inventory::{InvLayout, UiCapture};
use gd_formats::ui::Rect as URect;
use gd_game_core::data::GameData;
use gd_game_core::inventory::ApplyRequest;
use gd_game_core::inventory::Inventory;
use gd_game_core::inventory::ItemLoc;

pub struct ApplyUiPlugin;

impl Plugin for ApplyUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<ApplyView>()
            .init_default::<InvConfirm>()
            .add_systems(
                Update,
                (
                    highlights.after(build).in_set(gd_ui_kit::UiPlaySet).run_if(
                        |inv: Option<Res<Inventory>>, old: Query<(), With<ApplyHighlight>>| {
                            inv.is_some_and(|i| i.applying.is_some()) || !old.is_empty()
                        },
                    ),
                    stash_closed
                        .in_set(gd_ui_kit::UiInputSet)
                        .run_if(resource_exists::<Inventory>),
                    drop_key
                        .in_set(gd_ui_kit::UiPlaySet)
                        .run_if(resource_exists::<Inventory>),
                    world_click
                        .in_set(gd_ui_kit::UiPlaySet)
                        .after(gd_ui_kit::UiInputSet)
                        .after(crate::state::trade::TradeInputSet)
                        .before(crate::state::casting::CastInputStage::Armed)
                        .before(crate::state::casting::CastInputStage::Cast)
                        .before(gd_game_core::player::PlayerSet)
                        .run_if(resource_exists::<Inventory>),
                ),
            );
        super::window::add_window(
            app,
            build,
            clicks,
            |inv: Option<Res<Inventory>>, reagents: Res<InvConfirm>, view: Res<ApplyView>| {
                inv.is_some_and(|i| {
                    i.applying.is_some()
                        || i.destroying.is_some()
                        || gd_game::consumables::use_question(&i).is_some()
                }) || *reagents != InvConfirm::None
                    || view.yes_no.is_some()
            },
        );
        app.add_systems(
            Update,
            box_live
                .run_if(|view: Res<ApplyView>| view.yes_no.is_some())
                .after(build)
                .in_set(gd_ui_kit::UiPlaySet),
        );
    }
}

#[derive(Default)]
pub struct ApplyView {
    yes_no: Option<super::confirm::ConfirmRects>,
}
anvil_ecs::resources!(ApplyView);

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum InvConfirm {
    #[default]
    None,
    Reagents,
    Sort(usize),
}
anvil_ecs::resources!(InvConfirm);

impl InvConfirm {
    fn tag(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Reagents => Some("tagMoveReagentsConfirm"),
            Self::Sort(_) => Some("tagCaravanSort"),
        }
    }
}

const APPLY_ROOT: RootTag = RootTag("apply");

struct ApplyHighlight;
anvil_ecs::components!(ApplyHighlight);

/// The component's own cell (blue), a valid target (green, bright border), the invalid hovered item (red).
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Source,
    Valid,
    Invalid,
}

fn answer(
    buttons: &ButtonInput<MouseButton>,
    cursor: Option<Vec2>,
    rects: Option<super::confirm::ConfirmRects>,
    data: &GameData,
    sound: &mut MessageWriter<gd_game_core::visuals::PlaySound>,
) -> Option<bool> {
    use super::confirm::Hit;
    if !super::widgets::button_pressed(buttons) {
        return None;
    }
    match rects?.hit(cursor?)? {
        Hit::Yes => Some(true),
        Hit::No => Some(false),
        Hit::Close => {
            if let Some(pak) = super::confirm::close_sound(data) {
                sound.write(gd_game_core::visuals::PlaySound { pak, at: None });
            }
            Some(false)
        }
    }
}

fn pending(inv: &Inventory) -> Option<&'static str> {
    inv.applying.as_ref()?.confirm.map(|c| c.1)
}

#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
fn build(
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    inv: Res<Inventory>,
    mut view: ResMut<ApplyView>,
    roots: Roots,
    mut fresh: gd_game_core::session::NewSession,
    mut built: Local<Rebuild<(Option<&'static str>, UVec3)>>,
    reagents: Res<InvConfirm>,
    mut assets: gd_ui_kit::UiAssets,
) {
    if fresh.begun() {
        built.reset();
    }
    let win = &*window;
    let size = win.physical_size();
    let sig = (
        pending(&inv)
            .or(reagents.tag())
            .or(inv.destroying)
            .or(gd_game::consumables::use_question(&inv)),
        size.extend(assets.scale(size).to_bits()),
    );
    if size.x == 0 || !built.changed(sig) {
        return;
    }
    roots.despawn(&mut commands, APPLY_ROOT);
    view.yes_no = None;
    let Some(tag) = sig.0 else { return };
    let s = assets.scale(size);
    let root = gd_ui_kit::spawn_root(
        &mut commands,
        (APPLY_ROOT, super::hud::KeepsShown),
        super::window::Z_MODAL,
        &mut assets.seq,
    );
    let mut ui = assets.ui(
        &mut commands,
        &data,
        root,
        s,
        1.0 / win.scale_factor(),
        Vec2::new(size.x as f32, size.y as f32),
    );
    view.yes_no = super::confirm::confirm_box(&mut ui, tag, (None, false));
}

fn box_live(
    window: Res<Window>,
    view: Res<ApplyView>,
    mouse: Res<ButtonInput<MouseButton>>,
    roots: Roots,
    mut looks: Query<(&super::confirm::ConfirmLook, &mut ImageNode)>,
) {
    let (win, Some(rects), Some(root)) = (&*window, view.yes_no, roots.one(APPLY_ROOT)) else {
        return;
    };
    let look = rects.look(super::cursor_px(win), mouse.pressed(MouseButton::Left));
    super::confirm::apply_look(root, look, &mut looks);
}

/// Hiding the stash window ends the mode (`CaravanWindow::SetVisible` calls the handler's `Cancel`).
fn stash_closed(
    trade: Res<crate::state::trade::Trade>,
    inv: Res<Inventory>,
    mut was_open: Local<bool>,
    mut fresh: gd_game_core::session::NewSession,
    mut requests: MessageWriter<ApplyRequest>,
) {
    if fresh.begun() {
        *was_open = false;
    }
    let open = matches!(trade.open, Some(gd_game::trade::TradeOpen::Stash { .. }));
    if *was_open && !open && inv.applying.is_some() {
        requests.write(ApplyRequest::Cancel);
    }
    *was_open = open;
}

/// Key action 32 `DropItem` down sends [`gd_game::item_drop::DropKey`]
/// (`CursorHandlerMgr_OnKeyAction`: key down only, no world-hover test, any window open).
fn drop_key(
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<gd_ui_kit::keys::KeyBindings>,
    mut out: MessageWriter<gd_game::item_drop::DropKey>,
) {
    if bindings.just_pressed(gd_ui_kit::keys::DROP_ITEM, &keys) {
        out.write(gd_game::item_drop::DropKey);
    }
}

/// A press no window took ends the mode (`CursorHandlerMgr::HandleMouseEvent`,
/// `CursorHandlerRelicCombine::ActivateWorld`) or drops the held item
/// (`CursorHandlerItemMove::ActivateWorld`, [`gd_game::item_drop::DropHeld`]); runs after every
/// window's input. PORT: the port walks while the button is held, the engine from the press only.
#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
fn world_click(
    buttons: Res<ButtonInput<MouseButton>>,
    inv: Res<Inventory>,
    mut capture: ResMut<UiCapture>,
    mut held: Local<Option<MouseButton>>,
    mut fresh: gd_game_core::session::NewSession,
    mut requests: MessageWriter<ApplyRequest>,
    mut drops: MessageWriter<gd_game::item_drop::DropHeld>,
    #[cfg(feature = "dev")] (hooks, time, layout, trade_layout, mut script): (
        Res<gd_game_core::hooks::Hooks>,
        Res<Time>,
        Res<InvLayout>,
        Res<crate::state::trade::TradeLayout>,
        Local<Option<Vec<gd_game_core::hooks::Click>>>,
    ),
) {
    if fresh.begun() {
        *held = None;
    }
    #[cfg(feature = "dev")]
    let scripted = gd_game_core::hooks::take_due(
        script.get_or_insert_with(|| hooks.items.inv_clicks.clone()),
        time.elapsed_secs(),
    )
    .filter(|c| {
        ![layout.window, trade_layout.window]
            .iter()
            .flatten()
            .any(|r| contains(r, c.at))
    })
    .map(|c| {
        if c.right {
            MouseButton::Right
        } else {
            MouseButton::Left
        }
    });
    #[cfg(not(feature = "dev"))]
    let scripted: Option<MouseButton> = None;
    if let Some(b) = *held {
        if buttons.pressed(b) {
            capture.0 = true;
            return;
        }
        *held = None;
    }
    let dropping = inv.held.is_some() && inv.destroying.is_none();
    if (capture.0 && scripted.is_none())
        || inv.destroying.is_some()
        || gd_game::consumables::use_question(&inv).is_some()
        || !(dropping || inv.applying.as_ref().is_some_and(|a| a.confirm.is_none()))
    {
        return;
    }
    let Some(b) = scripted.or_else(|| {
        [MouseButton::Left, MouseButton::Right]
            .into_iter()
            .find(|b| buttons.just_pressed(*b))
    }) else {
        return;
    };
    if dropping {
        info!("a world click drops the held item");
        drops.write(gd_game::item_drop::DropHeld);
    } else {
        info!("apply: a world click ends the mode");
        requests.write(ApplyRequest::Cancel);
    }
    capture.0 = true;
    *held = Some(b);
}

#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
fn clicks(
    buttons: Res<ButtonInput<MouseButton>>,
    window: Res<Window>,
    view: Res<ApplyView>,
    inv: Res<Inventory>,
    mut requests: MessageWriter<gd_game_core::inventory::ApplyRequest>,
    mut capture: ResMut<UiCapture>,
    data: Res<GameData>,
    mut sound: MessageWriter<gd_game_core::visuals::PlaySound>,
    (mut reagents, mut deposit, mut sort, mut destroy, mut reset): (
        ResMut<InvConfirm>,
        MessageWriter<gd_game_core::stash::DepositReagents>,
        MessageWriter<gd_game_core::inventory::SortBag>,
        MessageWriter<gd_game::item_drop::DestroyAnswer>,
        MessageWriter<gd_game::consumables::UseAnswer>,
    ),
    #[cfg(feature = "dev")] (hooks, time, mut asked): (
        Res<gd_game_core::hooks::Hooks>,
        Res<Time>,
        Local<Option<f32>>,
    ),
) {
    let cursor = super::cursor_px(&window);
    if *reagents != InvConfirm::None {
        capture.0 = true;
        let answer = answer(&buttons, cursor, view.yes_no, &data, &mut sound);
        if let Some(yes) = answer {
            let q = core::mem::take(&mut *reagents);
            match q {
                InvConfirm::Reagents if yes => {
                    deposit.write(gd_game_core::stash::DepositReagents);
                }
                InvConfirm::Sort(b) if yes => {
                    sort.write(gd_game_core::inventory::SortBag(b));
                }
                _ => {}
            }
        }
        return;
    }
    let asking = gd_game::consumables::use_question(&inv).is_some();
    if inv.destroying.is_some() || asking {
        capture.0 = true;
        let answer = answer(&buttons, cursor, view.yes_no, &data, &mut sound);
        if let Some(yes) = answer {
            if inv.destroying.is_some() {
                destroy.write(gd_game::item_drop::DestroyAnswer(yes));
            } else {
                reset.write(gd_game::consumables::UseAnswer(yes));
            }
        }
        return;
    }
    // `CursorHandlerEnchant::Escape`: refused while the confirmation is up.
    if pending(&inv).is_none() {
        #[cfg(feature = "dev")]
        {
            *asked = None;
        }
        return;
    }
    capture.0 = true;
    #[cfg(feature = "dev")]
    {
        let since = *asked.get_or_insert(time.elapsed_secs());
        if hooks
            .items
            .apply_yes
            .is_some_and(|s| time.elapsed_secs() - since >= s)
        {
            info!("apply: scripted Yes to ", pending(&inv).unwrap_or("-"));
            *asked = None;
            requests.write(ApplyRequest::Answer(true));
            return;
        }
    }
    let answer = answer(&buttons, cursor, view.yes_no, &data, &mut sound);
    if let Some(yes) = answer {
        #[cfg(feature = "dev")]
        {
            *asked = None;
        }
        requests.write(ApplyRequest::Answer(yes));
    }
}

#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
#[inline(never)]
fn highlights(
    mut commands: Commands,
    old: Query<Entity, With<ApplyHighlight>>,
    inv: Res<Inventory>,
    reqs: Query<&gd_game_core::inventory::Requirements, With<gd_game_core::player::Player>>,
    window: Res<Window>,
    layout: Res<InvLayout>,
    panels: Res<super::UiPanels>,
    (trade, trade_layout, stash): (
        Res<crate::state::trade::Trade>,
        Res<crate::state::trade::TradeLayout>,
        // Option: created with the player (`gd_game::stash::init_stash`).
        Option<Res<gd_game_core::stash::Stash>>,
    ),
    (shared, choice, save_dir): (
        Res<gd_game_core::stash::SharedFiles>,
        Res<gd_game_core::session::Choice>,
        Res<gd_game_core::session::SaveDir>,
    ),
    mut seq: ResMut<gd_ui_kit::UiSeqCounter>,
    mut shown: Local<(Vec<(URect, Mark)>, f32)>,
    mut scratch: Local<Vec<(URect, Mark)>>,
) {
    let marks = &mut *scratch;
    marks.clear();
    let k = 1.0 / window.scale_factor();
    // `mark` marks nothing outside an unconfirmed apply: skip the transfer store's path lookup.
    if inv.applying.as_ref().is_some_and(|a| a.confirm.is_none()) {
        mark(
            marks,
            (
                &*inv,
                &reqs.single().copied().unwrap_or_default(),
                shared.accepts(&choice, &save_dir, gd_formats::save::Shared::Transfer),
            ),
            super::cursor_px(&window),
            &layout,
            &panels,
            (&*trade, &*trade_layout, stash.as_deref()),
        );
    }
    if shown.0 == *marks && shown.1 == k && old.is_empty() == marks.is_empty() {
        return;
    }
    for e in &old {
        commands.entity(e).try_despawn();
    }
    // PORT: valid targets get a bright border over the engine's 0.5 green.
    let edge = Color::srgba(0.4, 1.0, 0.4, 1.0);
    for (r, m) in marks.iter() {
        let (c, border) = match m {
            Mark::Source => (Color::srgba(0.0, 0.0, 1.0, 0.5), None),
            Mark::Valid => (Color::srgba(0.0, 1.0, 0.0, 0.5), Some(edge)),
            Mark::Invalid => (Color::srgba(1.0, 0.0, 0.0, 0.5), None),
        };
        let mut e = commands.spawn((
            ApplyHighlight,
            Node {
                left: Val::Px(r.x * k),
                top: Val::Px(r.y * k),
                width: Val::Px(r.w * k),
                height: Val::Px(r.h * k),
                border: UiRect::all(Val::Px(if border.is_some() { 2.0 } else { 0.0 })),
                ..default()
            },
            UiSeq(seq.tick()),
            BackgroundColor(c),
            GlobalZIndex(90),
        ));
        if let Some(b) = border {
            e.insert(BorderColor(b));
        }
    }
    shown.1 = k;
    core::mem::swap(&mut shown.0, marks);
}

fn mark(
    marks: &mut Vec<(URect, Mark)>,
    (inv, req, transfer_open): (&Inventory, &gd_game_core::inventory::Requirements, bool),
    cursor: Option<Vec2>,
    layout: &InvLayout,
    panels: &super::UiPanels,
    (trade, trade_layout, stash): (
        &crate::state::trade::Trade,
        &crate::state::trade::TradeLayout,
        Option<&gd_game_core::stash::Stash>,
    ),
) {
    let Some(a) = inv.applying.as_ref().filter(|a| a.confirm.is_none()) else {
        return;
    };
    let valid = inv.apply_targets(stash, req, transfer_open);
    let mut grids: Vec<(
        URect,
        f32,
        &gd_formats::inventory::Sack<gd_formats::save::item::Item>,
        ItemLoc,
    )> = Vec::new();
    let at = |loc: ItemLoc, x: u32, y: u32| match loc {
        ItemLoc::Bag { bag, .. } => ItemLoc::Bag { bag, x, y },
        ItemLoc::Stash { transfer, page, .. } => ItemLoc::Stash {
            transfer,
            page,
            x,
            y,
        },
        equip => equip,
    };
    if panels.character {
        for (b, r, cell) in &layout.grids {
            if let Some(bag) = inv.bags.get(*b) {
                let b = *b;
                grids.push((*r, *cell, bag, ItemLoc::Bag { bag: b, x: 0, y: 0 }));
            }
        }
    }
    if let Some(st) = stash
        && matches!(trade.open, Some(gd_game::trade::TradeOpen::Stash { .. }))
        && let Some((r, cell)) = trade_layout.grid
    {
        let pages = st.view(trade.transfer);
        let tab = trade.tab.min(pages.len().saturating_sub(1));
        if let Some(page) = pages.get(tab) {
            let transfer = trade.transfer;
            grids.push((
                r,
                cell,
                page,
                ItemLoc::Stash {
                    transfer,
                    page: tab,
                    x: 0,
                    y: 0,
                },
            ));
        }
    }
    for (r, cell, sack, loc) in &grids {
        let rect = |q: &gd_formats::inventory::Placed<gd_formats::save::item::Item>| {
            URect::new(
                r.x + q.x as f32 * cell,
                r.y + q.y as f32 * cell,
                q.size.w as f32 * cell,
                q.size.h as f32 * cell,
            )
        };
        for q in &sack.items {
            let l = at(*loc, q.x, q.y);
            if l == a.src {
                marks.push((rect(q), Mark::Source));
            } else if valid.contains(&l) {
                marks.push((rect(q), Mark::Valid));
            }
        }
        let Some(p) = cursor.filter(|p| contains(r, *p)) else {
            continue;
        };
        let Some(q) = sack.item_at(((p.x - r.x) / cell) as u32, ((p.y - r.y) / cell) as u32) else {
            continue;
        };
        let l = at(*loc, q.x, q.y);
        if l != a.src && !valid.contains(&l) {
            marks.push((rect(q), Mark::Invalid));
        }
    }
    if panels.character {
        for &(slot, r) in &layout.slots {
            let i = gd_game_core::inventory::slot_index(slot);
            if valid.contains(&ItemLoc::Equip(i)) {
                marks.push((r, Mark::Valid));
            } else if inv.equipped.get(i).is_some_and(|e| e.is_some())
                && cursor.is_some_and(|p| contains(&r, p))
            {
                marks.push((r, Mark::Invalid));
            }
        }
    }
}

/// True while a modal Yes/No (or Ok) question is up over the inventory; the windows under it take no input.
pub fn question_up(
    inv: &Inventory,
    trade: &crate::state::trade::Trade,
    confirm: &InvConfirm,
) -> bool {
    pending(inv).is_some()
        || *confirm != InvConfirm::None
        || inv.destroying.is_some()
        || gd_game::consumables::use_question(inv).is_some()
        || trade.prompt.is_some()
        || trade.confirm
}
