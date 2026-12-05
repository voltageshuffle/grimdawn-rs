//! The game's mouse cursor, drawn as a software sprite over everything.
//!
//! The set (Grim Dawn.exe `CursorManager::Load`, the cursor manager's
//! loader; `GraphicsEngine::LoadCursorA` each, kind index → `CursorManager.cursors[i]`,
//! the large ones in `CursorManager.largeCursors[i]`): 1 `ui/cursor/cursordefault.tex`,
//! 2 / 5 `cursorreticle.tex`, 3 / 6 `cursorreticleattack.tex`,
//! 4 `cursorattack.tex`, 7 `cursoropen.tex`, 8 `cursordialog.tex`,
//! 9 `cursormerchant.tex`, 10 `cursormerchantnobuy.tex`,
//! 11 `cursornoplacement.tex`, 12 `cursortextedit.tex`; each has an `_lg`
//! twin. `CursorManager::SetCursor` sets kind i (only when it changes) through
//! `RenderDevice::SetHardwareCursor(i, 0, 0, data)`, i + 13 with the large
//! set, picked by the option `largeCursor`, checked each update by
//! `CursorManager::Update`.
//!
//! The look (Direct3D11.dll `Direct3DDevice11::SetHardwareCursor`):
//! a Windows hardware cursor (`CreateIconIndirect`) from the texture's top
//! level, 32-bit BGRA only (the stock files: 32 × 32, `_lg` 64 × 64), at its
//! own pixel size (not UI-scaled), hotspot (0, 0) for every kind (the
//! reticles too, so their centre sits 16 px right of and below the point
//! the click uses).
//!
//! Which one (`InGameUI::UpdateCursor`, every game-window update after the
//! frame's picking), first match:
//! 1. pets selected for an order (`InGameUI.petOrderPending`, the selection the
//!    next world click orders): 6 reticle-attack over an attack target, else
//!    5 reticle;
//! 2. `InGameUI.hoverMerchant`, a merchant NPC under the cursor: 9 merchant;
//! 3. `InGameUI.hoverCannotAfford`, a vendor item under the cursor the player cannot afford
//!    (`MarketWindow::CheckHoverAffordable`: `GetMarketItemStatus` 1 and not
//!    `GetMarketIsItemAffordable`): 10 merchant-no-buy;
//! 4. `InGameUI.hoverDialog`, another NPC of interest (or an `interactIconOverride`
//!    "Dialog"): 8 dialog;
//! 5. `InGameUI.hoverNoPlacement`, a held item over a slot that refuses it: 11 no-placement. Set by
//!    `ItemBox_HandleMouseEvent` for the item ascension slot (`AscensionItemBox_HandleClick`: not
//!    `ItemEquipment`, or a replica field set) and the crafter's blueprint slot
//!    (`BlueprintItemBox::CanAccept`), whose rect is 0 × 0 (`CraftList::CraftList`) so it never hits;
//! 6. a hot slot armed (`IsAnyActiveTargetingNeeded`: `ActivateHotSlot`
//!    keeps a slot armed only when its option asks for a target): 3
//!    reticle-attack over an attack target (`InGameUI.hoverAttack`), else 2 reticle;
//! 7. 4 attack over an attack target, else 1 default.
//!
//! The marks come from the world mouse handler `InGameUI::HandleMouseEvent` (`hover::
//! Interact`): every mouse event that reaches it clears the hover marks (`InGameUI.hoverDialog` …
//! `InGameUI.hoverNoPlacement`) before the HUD takes it, so over a window only the HUD's own marks (3, 5) count.
//! A held item keeps the cursor (`CursorHandler::GetGameCursorType` is 1;
//! the Enchant / RelicCombine / Transmute handlers' 7 and the text edit's 12
//! are set from other paths that the next `InGameUI::UpdateCursor` overwrites, so they
//! never show in game); the main menu sets 1 (`MainMenu::Show`).
//!
//! PORT: the OS hardware cursor is the kind's stock texture (hotspot (0,0)), set by the window shell
//! (`anvil_app::shell`) from [`GameCursor`] when the kind changes; a UI sprite stands in only for the
//! `GD_HOVER` hook. The no-placement mark
//! covers only the item ascension slot (`Trade::accepts`); no gamepad, so the cursor never hides for
//! input mode 1.
use crate::prelude::*;
use crate::state::hover::{HoverPoint, Hovered, Interact};
use gd_formats::save::item::Item;

pub struct CursorPlugin;

impl Plugin for CursorPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<GameCursor>()
            .add_systems(PostUpdate, choose.before(UiSystems::Prepare));
        #[cfg(feature = "dev")]
        app.add_systems(
            PostUpdate,
            (
                hide_os_pointer,
                draw.run_if(|hooks: Res<gd_game_core::hooks::Hooks>| hooks.ui.hover.is_some())
                    .after(choose),
            )
                .chain()
                .before(UiSystems::Prepare),
        );
    }
}

/// The cursor kinds, by the engine's index.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CursorKind {
    #[default]
    Default = 1,
    Reticle = 2,
    ReticleAttack = 3,
    Attack = 4,
    PetReticle = 5,
    PetReticleAttack = 6,
    Dialog = 8,
    Merchant = 9,
    MerchantNoBuy = 10,
    NoPlacement = 11,
}

impl CursorKind {
    pub fn texture(self, large: bool) -> String {
        let name = match self {
            Self::Default => "cursordefault",
            Self::Reticle | Self::PetReticle => "cursorreticle",
            Self::ReticleAttack | Self::PetReticleAttack => "cursorreticleattack",
            Self::Attack => "cursorattack",
            Self::Dialog => "cursordialog",
            Self::Merchant => "cursormerchant",
            Self::MerchantNoBuy => "cursormerchantnobuy",
            Self::NoPlacement => "cursornoplacement",
        };
        format!("ui/cursor/{name}{}.tex", if large { "_lg" } else { "" })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct CursorMarks {
    pub pet_order: bool,
    pub attack: bool,
    pub merchant: bool,
    pub cannot_afford: bool,
    pub dialog: bool,
    pub no_placement: bool,
    pub targeting: bool,
}

pub fn select(m: &CursorMarks) -> CursorKind {
    use CursorKind::*;
    if m.pet_order {
        return if m.attack {
            PetReticleAttack
        } else {
            PetReticle
        };
    }
    if m.merchant {
        Merchant
    } else if m.cannot_afford {
        MerchantNoBuy
    } else if m.dialog {
        Dialog
    } else if m.no_placement {
        NoPlacement
    } else if m.targeting {
        if m.attack { ReticleAttack } else { Reticle }
    } else if m.attack {
        Attack
    } else {
        Default
    }
}

#[derive(Resource, Default, Clone, Copy, PartialEq, Eq, Debug)]
#[component(clone_behavior = Ignore)]
pub struct GameCursor {
    pub kind: CursorKind,
    pub large: bool,
}

#[cfg(feature = "dev")]
#[derive(Component)]
struct CursorSprite;

#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn choose(
    hovered: Res<Hovered>,
    point: Res<HoverPoint>,
    window: Res<Window>,
    armed: Res<gd_game::hotbar::ArmedSlot>,
    pets: Res<crate::state::pets::PetSelection>,
    trade: Res<crate::state::trade::Trade>,
    trade_layout: Res<crate::state::trade::TradeLayout>,
    inv: Option<Res<gd_game_core::inventory::Inventory>>,
    hud: Res<super::HudValues>,
    options: Res<gd_game_core::options::GameOptions>,
    data: Res<gd_game_core::data::GameData>,
    pause: Res<gd_game_core::pause::GamePause>,
    mut refused: Local<Option<(Item, bool)>>,
    mut cursor: ResMut<GameCursor>,
    mut fresh: gd_game_core::session::NewSession,
) {
    // A new session may mount a mod that answers the same item otherwise.
    if fresh.begun() {
        *refused = None;
    }
    let gold = hud.gold;
    let cannot_afford = trade
        .hover
        .as_ref()
        .and_then(|h| h.1)
        .is_some_and(|price| price > gold);
    // The ascension slot under a held item (`Trade::accepts`).
    let scale = window.scale_factor();
    let over_slot = matches!(
        trade.open,
        Some(gd_game::trade::TradeOpen::Ascension { .. })
    ) && trade_layout
        .slot
        .zip(point.0)
        .is_some_and(|(r, p)| gd_ui_kit::contains(&r, p * scale));
    let no_placement = match inv.as_ref().and_then(|i| i.held.as_ref()) {
        Some(h) if over_slot => {
            if refused.as_ref().is_none_or(|(i, _)| i != h) {
                *refused = Some((h.clone(), trade.accepts(h, &data).is_err()));
            }
            refused.as_ref().is_some_and(|r| r.1)
        }
        _ => false,
    };
    // The game menu / its confirm / Options take the pointer: no world or window marks under them.
    let marks = if pause.menu {
        CursorMarks::default()
    } else {
        CursorMarks {
            pet_order: !pets.0.is_empty(),
            attack: hovered.interact == Interact::Attack,
            merchant: hovered.interact == Interact::Merchant,
            cannot_afford,
            dialog: hovered.interact == Interact::Dialog,
            no_placement,
            targeting: armed.0.is_some(),
        }
    };
    let next = GameCursor {
        kind: select(&marks),
        large: options.flag("largeCursor"),
    };
    if *cursor != next {
        debug!(
            "cursor: {:?}{}",
            next.kind,
            if next.large { " (large)" } else { "" }
        );
        *cursor = next;
    }
}

/// Only the `GD_HOVER` stand-in hides the OS pointer.
#[cfg(feature = "dev")]
fn hide_os_pointer(hooks: Res<gd_game_core::hooks::Hooks>, mut window: ResMut<Window>) {
    let visible = hooks.ui.hover.is_none();
    if window.cursor_visible != visible {
        window.cursor_visible = visible;
    }
}

#[allow(clippy::too_many_arguments)]
#[cfg(feature = "dev")]
fn draw(
    mut commands: Commands,
    cursor: Res<GameCursor>,
    point: Res<HoverPoint>,
    window: Res<Window>,
    mut sprite: Query<(&mut Node, &mut ImageNode, &mut Visibility), With<CursorSprite>>,
    mut seq: ResMut<gd_ui_kit::UiSeqCounter>,
    data: Res<gd_game_core::data::GameData>,
    mut tex: ResMut<gd_render::textures::Textures>,
    mut images: ResMut<Assets<Image>>,
    mut shown: Local<Option<GameCursor>>,
) {
    let win = &*window;
    let at = point.0.filter(|_| !win.cursor_visible);
    let Ok((mut node, mut image, mut vis)) = sprite.single_mut() else {
        commands.spawn((
            CursorSprite,
            super::hud::KeepsShown,
            ImageNode::default(),
            Node {
                position_type: PositionType::Absolute,
                ..default()
            },
            UiSeq(seq.tick()),
            GlobalZIndex(i32::MAX),
            Visibility::Hidden,
        ));
        *shown = None;
        return;
    };
    if *shown != Some(*cursor) {
        let Some(h) = tex.get(&data, &cursor.kind.texture(cursor.large), &mut images) else {
            return;
        };
        // Its own pixel size, not UI-scaled.
        let px = images
            .get(&h)
            .map_or(Vec2::splat(if cursor.large { 64.0 } else { 32.0 }), |i| {
                i.size().as_vec2()
            })
            / win.scale_factor();
        image.image = h;
        node.width = Val::Px(px.x);
        node.height = Val::Px(px.y);
        *shown = Some(*cursor);
    }
    let want = if at.is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    vis.set_if_neq(want);
    if let Some(p) = at {
        let (l, t) = (Val::Px(p.x), Val::Px(p.y));
        if node.left != l || node.top != t {
            node.left = l;
            node.top = t;
        }
    }
}
