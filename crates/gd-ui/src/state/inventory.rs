//! The character window's hit-area layout and the cursor-capture flag (the binary's `inventory.rs`
//! input reads them; `gd_ui::character` builds them).
use crate::prelude::*;
use gd_formats::inventory::EquipSlot;
use gd_formats::ui::Rect as URect;
use gd_ui_kit::contains;

#[derive(Clone, Default)]
pub struct SheetList {
    pub tab: u8,
    pub view: URect,
    pub bar: Option<crate::window::Bar>,
    pub max: f32,
    pub s: f32,
    pub headers: Vec<(String, URect)>,
    pub rows: Vec<(URect, String, String)>,
}

#[derive(Default, Clone)]
pub struct InvLayout {
    pub window: Option<URect>,
    pub grids: Vec<(usize, URect, f32)>,
    pub slots: Vec<(EquipSlot, URect)>,
    /// The paper doll's view (`crate::doll`): a held item clicked on it goes to its slot.
    pub doll: Option<URect>,
    pub attr_buttons: Vec<(u8, URect)>,
    pub bag_tabs: Vec<(usize, URect)>,
    pub sheet_tabs: Vec<(u8, URect)>,
    pub sort_buttons: Vec<(usize, URect)>,
    pub sheet_list: Option<SheetList>,
    pub swap_button: Option<URect>,
    pub reagent_button: Option<URect>,
    pub close_button: Option<URect>,
    pub sheet_rollovers: Vec<(URect, String, String)>,
}
anvil_ecs::resources!(InvLayout);

#[derive(Default)]
pub struct UiCapture(pub bool);
anvil_ecs::resources!(UiCapture);

impl SheetList {
    /// How far the content is scrolled up (physical px) at `scroll` (UI units): the list scrolls in place
    /// (`crate::character::scroll_sheet`), so the rects below are kept at scroll 0.
    pub fn shift(&self, scroll: f32) -> f32 {
        gd_formats::ui::round_px(scroll.clamp(0.0, self.max) * self.s)
    }

    /// The section header under `p` at `scroll` (only the part inside the view: a header scrolled out
    /// of it takes no click, as [`Self::rows_at`]).
    pub fn header_at(&self, scroll: f32, p: Vec2) -> Option<&String> {
        let dy = self.shift(scroll);
        let view = self.view;
        self.headers
            .iter()
            .find(|(_, r)| {
                let y0 = (r.y - dy).max(view.y);
                let y1 = (r.y - dy + r.h).min(view.y + view.h);
                y1 > y0 && contains(&URect::new(r.x, y0, r.w, y1 - y0), p)
            })
            .map(|(n, _)| n)
    }

    pub fn rows_at(&self, scroll: f32) -> impl Iterator<Item = (URect, &String, &String)> {
        let dy = self.shift(scroll);
        let view = self.view;
        self.rows.iter().filter_map(move |(r, roll, key)| {
            let r = URect::new(r.x, r.y - dy, r.w, r.h);
            (r.y >= view.y && r.y + r.h <= view.y + view.h).then_some((r, roll, key))
        })
    }
}

impl InvLayout {
    pub fn sheet_rows<'a>(
        &'a self,
        scroll: &[f32; 4],
    ) -> impl Iterator<Item = (URect, &'a String, &'a String)> {
        let list = self
            .sheet_list
            .as_ref()
            .map(|l| l.rows_at(scroll[l.tab as usize]));
        self.sheet_rollovers
            .iter()
            .map(|(r, a, b)| (*r, a, b))
            .chain(list.into_iter().flatten())
    }
}
