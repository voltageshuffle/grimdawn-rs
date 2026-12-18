//! The new-item glow of the bag grids (`newItemHighlight`, `Options::GetBool(67)`).
//!
//! Grim Dawn.exe, the inventory item grid's draw `BagWidget::Render` / rebuild `BagWidget::Rebuild` / mouse
//! handler `BagWidget_HandleMouseEvent`: an item that entered the bags by a pickup
//! (`Item::OnPickup` sets the flag the rebuild tests and clears: [`gd_game_core::inventory::Inventory::fresh`]) is
//! covered by a highlight over its cell with the colour of its drop class (`GameEngine::GetItemHighlightColor`),
//! alpha `colour.a * tri`, `tri` a triangle between `minNewItemAlpha` and the midpoint of min / max
//! (`maxNewItemAlpha`) with the period `newItemPeriod` s (`inventory_grid0.dbr`: 0.25, 0.75, 2 s); it ends as soon
//! as the cursor is over the item.
//! The highlight is drawn with the `"additive"` style (`gd_ui_kit::additive`). `GameEngine::GetItemHighlightColor`
//! (Game.dll) reads the class map `GameEngine::LoadFromDatabase` fills with each class's
//! `<class>ItemHighlightColor` (`artifact` / `artifactFormula`: `<class>HighlightColor`) next to its `ItemColor`, so
//! the class is the plate's ([`super::character::rarity_key`]); a class without an entry gives (1, 1, 1, 0).
//! The glow ends when the character window closes: the rebuild tests `fresh` and a closed bag shows nothing,
//! so reopening does not re-glow loot picked before the close (the engine's rebuild clears the flag).
use crate::prelude::*;
use gd_formats::options::Opt;
use gd_formats::ui::Rect as URect;

pub struct NewItemGlow {
    pub key: (gd_formats::name::Name, u32),
    pub rect: URect,
}
anvil_ecs::components!(NewItemGlow);

struct GlowColor(LinearRgba);
anvil_ecs::components!(GlowColor);

pub struct NewItemsPlugin;

impl Plugin for NewItemsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, animate_new_items.in_set(gd_ui_kit::UiPlaySet));
    }
}

fn highlight_color(
    data: &gd_game_core::data::GameData,
    inv: &gd_game_core::inventory::Inventory,
    key: &(gd_formats::name::Name, u32),
) -> LinearRgba {
    let none = LinearRgba::new(1.0, 1.0, 1.0, 0.0);
    let Some(item) = inv
        .bags
        .iter()
        .flat_map(|b| &b.items)
        .find(|p| p.item.base_name == key.0 && p.item.seed == key.1)
        .map(|p| &p.item)
    else {
        return none;
    };
    let Some(class) = inv
        .info(item)
        .and_then(|i| super::character::rarity_key(i.resolved.display_color_index()))
    else {
        return none;
    };
    let Some(rec) = data.db.get("records/game/gameiteminfo.dbr") else {
        return none;
    };
    let field = if class.starts_with("artifact") {
        "HighlightColor"
    } else {
        "ItemHighlightColor"
    };
    let c = |k: &str| rec.f32(&text!(class, field, ".", k)).unwrap_or(0.0);
    Color::srgba(c("r"), c("g"), c("b"), c("a")).to_linear()
}

#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
#[inline(never)]
fn animate_new_items(
    clock: Res<RealTime>,
    options: Res<gd_game_core::options::GameOptions>,
    data: Res<gd_game_core::data::GameData>,
    defaults: Res<gd_render::render::GdDefaults>,
    window: Res<Window>,
    inv: Option<Res<gd_game_core::inventory::Inventory>>,
    glows: Query<(
        Entity,
        &NewItemGlow,
        Option<&GlowColor>,
        Option<&anvil_gfx::ui::pass::UiMaterialQuad>,
    )>,
    (mut commands,): (Commands,),
    mut seen: MessageWriter<gd_game_core::inventory::NewItemSeen>,
    (pause, trade, confirm, stack): (
        Res<gd_game_core::pause::GamePause>,
        Res<crate::state::trade::Trade>,
        Res<super::apply::InvConfirm>,
        Res<super::stack::StackWindow>,
    ),
    panels: Res<super::UiPanels>,
    // `inventory_grid0.dbr`'s (min, max, period), read once a session.
    (mut was_open, mut grid): (Local<bool>, Local<Option<(f32, f32, f32)>>),
    mut fresh: gd_game_core::session::NewSession,
) {
    if fresh.begun() {
        *was_open = false;
        *grid = None;
    }
    // Closing the character window ends every glow (`BagWidget::Rebuild` tests and clears the fresh flag).
    if *was_open && !panels.character {
        for (_, g, _, _) in &glows {
            seen.write(gd_game_core::inventory::NewItemSeen(g.key));
        }
    }
    *was_open = panels.character;
    if glows.is_empty() {
        return;
    }
    let (min, max, period) = *grid.get_or_insert_with(|| {
        let grid = data
            .db
            .get("records/ui/character/characterinventory/inventory_grid0.dbr");
        let f = |k: &str, d: f32| grid.as_ref().and_then(|g| g.f32(k)).unwrap_or(d);
        (
            f("minNewItemAlpha", 0.25),
            f("maxNewItemAlpha", 0.75),
            f("newItemPeriod", 2.0),
        )
    });
    let mid = (max - min) * 0.5 + min;
    let ph = if period > 0.0 {
        (clock.elapsed_secs() % period) / period
    } else {
        0.0
    };
    let mut v = min + (max - min) * ph;
    if v > mid {
        v = mid - (v - mid);
    }
    let on = options.flag(Opt::NewItemHighlight) && period > 0.0;
    let blocked = pause.menu
        || inv
            .as_deref()
            .is_some_and(|i| crate::apply::question_up(i, &trade, &confirm));
    let cursor = super::cursor_px(&window).filter(|p| !blocked && !stack.covers(*p));
    for (e, g, color, mat) in &glows {
        let base = match color {
            Some(c) => c.0,
            None => {
                let c = inv
                    .as_deref()
                    .map_or(LinearRgba::NONE, |i| highlight_color(&data, i, &g.key));
                commands
                    .entity(e)
                    .try_strip::<BackgroundColor>()
                    .try_put(GlowColor(c));
                c
            }
        };
        let a = if on { base.alpha * v } else { 0.0 };
        if mat.is_none_or(|m| m.color != base.with_alpha(a).into()) {
            commands
                .entity(e)
                .try_put(anvil_gfx::ui::pass::UiMaterialQuad {
                    image: defaults.white.clone(),
                    color: base.with_alpha(a).into(),
                    uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                    kind: anvil_gfx::ui::pass::QuadKind::Additive,
                    mask: None,
                    mask_rect: Rect::default(),
                });
        }
        if cursor.is_some_and(|p| super::contains(&g.rect, p)) {
            seen.write(gd_game_core::inventory::NewItemSeen(g.key));
        }
    }
}
