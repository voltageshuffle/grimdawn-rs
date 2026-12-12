//! Shared wiring of the pop-up windows: each window is a `build` system (rebuilds its widget tree when
//! its signature changes) chained before a `clicks` system, gated by the window's own `live` condition.
//! `live` is "open, or still built": the frame a window closes still runs `build` to despawn its root.
//!
//! The shared scroll bar: the journal's `UIScrollWindow` bar, reused by every scrollable window.
//!
//! The one open/close policy ([`WindowPolicy`]): which windows opening one closes
//! (`InGameUI::HandleKeyAction` / `UIPlayerHud::CloseWindows`). PORT: windows sit in fixed z bands
//! ([`Z_WINDOW`] … [`Z_OPTIONS`]) instead of the engine's focus order.
use super::{UiInputSet, UiPlaySet};
use crate::prelude::*;
use anvil_ecs::schedule::IntoScheduleConfigs;
use anvil_ecs::system::ErasedSystem;

/// The "built signature" of a window builder (a `Local<Rebuild<Sig>>`); `NewSession` calls [`Rebuild::reset`].
pub struct Rebuild<S>(Option<S>);

impl<S> Default for Rebuild<S> {
    fn default() -> Self {
        Self(None)
    }
}

impl<S: PartialEq> Rebuild<S> {
    pub fn changed(&mut self, sig: S) -> bool {
        if self.0.as_ref() == Some(&sig) {
            return false;
        }
        self.0 = Some(sig);
        true
    }

    pub fn changed_by(&mut self, same: impl FnOnce(&S) -> bool, make: impl FnOnce() -> S) -> bool {
        if self.0.as_ref().is_some_and(same) {
            return false;
        }
        self.0 = Some(make());
        true
    }

    pub fn reset(&mut self) {
        self.0 = None;
    }
}

pub fn despawn_all(
    commands: &mut Commands,
    roots: &Query<Entity, impl anvil_ecs::query::QueryFilter>,
) {
    for e in roots {
        commands.entity(e).try_despawn();
    }
}

/// The `clicks` systems of [`add_window`] windows: they see Escape before the shared dispatcher, so a
/// modal box answers it instead of the game menu opening.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct WindowClicks;

pub fn add_window<B, C, L>(
    app: &mut App,
    build: impl IntoScheduleConfigs<ErasedSystem, B>,
    clicks: impl IntoScheduleConfigs<ErasedSystem, C>,
    live: impl SystemCondition<L>,
) {
    app.add_systems(
        Update,
        (
            build.in_set(UiPlaySet),
            clicks.in_set(UiInputSet).in_set(WindowClicks),
        )
            .chain()
            .run_if(live),
    );
}

/// The play windows' z band; the journal at `Z_WINDOW - 1`.
pub const Z_WINDOW: i32 = 5;
/// The play windows' confirmations, pick / stack boxes and the loot filter window (a second layer `Z_MODAL + 1`).
pub const Z_MODAL: i32 = 6;
/// The factions / achievements band (scroll bars `Z_PANEL + 1`).
pub const Z_PANEL: i32 = 30;
/// The game menu (its dim `Z_MENU - 10`).
pub const Z_MENU: i32 = 160;
pub const Z_OPTIONS: i32 = 165;

pub fn close_button(ui: &mut super::Ui, path: &str, o: Vec2) -> Option<gd_formats::ui::Rect> {
    let Some(gd_formats::ui::Widget::Button {
        up: Some(up), x, y, ..
    }) = ui.widget(path)
    else {
        return None;
    };
    let (_, r) = ui.bitmap(&up, x, y, o)?;
    ui.record_path_button_sound(r, path);
    Some(r)
}

pub fn pane(ui: &mut super::Ui, r: gd_formats::ui::Rect, scroll: f32) -> Entity {
    let clip = ui
        .commands
        .spawn((
            Node {
                overflow: Overflow::Clip,
                ..ui.node(r)
            },
            UiSeq(ui.seq.tick()),
        ))
        .id();
    ui.commands.entity(ui.root).add_child(clip);
    let inner = ui
        .commands
        .spawn((
            ui.node(gd_formats::ui::Rect::new(
                -r.x,
                -r.y - scroll,
                ui.screen.x,
                ui.screen.y,
            )),
            UiSeq(ui.seq.tick()),
        ))
        .id();
    ui.commands.entity(clip).add_child(inner);
    inner
}

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Bar {
    pub up: gd_formats::ui::Rect,
    pub down: gd_formats::ui::Rect,
    pub track: (f32, f32),
    thumb: gd_formats::ui::Rect,
}

/// A held scroll bar part (`UIScrollWindow::HandleArrowInput`, `UIScrollWindow::HandleScrollInput`,
/// `UIScrollWindow::RepeatScroll`): an arrow's or page's step and pages left (content px), or the
/// thumb's grab offset; the repeat delay and interval left (ms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarHold {
    what: Held,
    delay: f32,
    interval: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    Arrow(f32),
    Page(f32, u32),
    Thumb(f32),
}

impl BarHold {
    fn new(what: Held) -> Self {
        Self {
            what,
            delay: 300.0,
            interval: 5.0,
        }
    }
}

impl Bar {
    fn thumb_top(&self, scroll: f32, max: f32) -> f32 {
        let f = if max > 0.0 {
            (scroll / max).clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.thumb.y + (self.track.1 - self.track.0 - self.thumb.h) * f
    }

    /// A left press at `p`: the new scroll and the hold, if on the bar. An arrow scrolls 20 × s px; the
    /// track above / below the thumb pages by a fifth of the track (in thumb px), and while held as many
    /// more times as whole pages lie between the thumb and the press; the thumb grabs.
    pub fn press(&self, p: Vec2, s: f32, scroll: f32, max: f32) -> Option<(f32, BarHold)> {
        use gd_formats::ui::Rect as URect;
        let inside = |r: &URect| super::contains(r, p);
        let step = 20.0 * s;
        let arrow = if inside(&self.up) {
            Some(-step)
        } else if inside(&self.down) {
            Some(step)
        } else {
            None
        };
        if let Some(d) = arrow {
            return Some(((scroll + d).clamp(0.0, max), BarHold::new(Held::Arrow(d))));
        }
        let top = self.thumb_top(scroll, max);
        let (y0, y1) = (top.round(), (top + self.thumb.h).round());
        let thumb = URect::new(self.thumb.x, y0, self.thumb.w, y1 - y0);
        if inside(&thumb) {
            return Some((scroll, BarHold::new(Held::Thumb(p.y - top))));
        }
        let (t0, t1) = self.track;
        if p.x < thumb.x || p.x >= thumb.x + thumb.w || p.y < t0 || p.y >= t1 {
            return None;
        }
        let track = t1 - t0;
        let page = (track / 5.0).trunc().max(1.0);
        let room = (track - self.thumb.h).max(1.0);
        let (d, gap) = if p.y < thumb.y {
            (-page, thumb.y - p.y)
        } else {
            (page, p.y - (thumb.y + thumb.h))
        };
        let d = d * max / room;
        Some((
            (scroll + d).clamp(0.0, max),
            BarHold::new(Held::Page(d, (gap / page) as u32)),
        ))
    }
}

/// A held bar part after `dt_ms` with the cursor at `y`: a held arrow or track page repeats once the
/// 300 ms delay is over, every 5 ms (whole steps accumulated, a page only its count of times); a held
/// thumb follows the mouse; returns the new scroll.
pub fn bar_held(
    bar: Option<Bar>,
    hold: &mut BarHold,
    y: f32,
    dt_ms: f32,
    scroll: f32,
    max: f32,
) -> f32 {
    let step = match &mut hold.what {
        Held::Arrow(d) => Some(*d),
        Held::Page(d, left) => (*left > 0).then_some(*d),
        Held::Thumb(grab) => {
            let Some(b) = bar else { return scroll };
            let room = (b.track.1 - b.track.0 - b.thumb.h).max(1.0);
            let v = ((y - *grab - b.track.0) / room * max).clamp(0.0, max);
            return if (v - scroll).abs() >= 0.5 { v } else { scroll };
        }
    };
    if hold.delay > 0.0 {
        hold.delay -= dt_ms;
    }
    if hold.delay > 0.0 {
        return scroll;
    }
    hold.interval -= dt_ms;
    if hold.interval > 0.0 {
        return scroll;
    }
    let Some(d) = step else { return scroll };
    let mut steps = 0u32;
    while hold.interval <= 0.0 {
        hold.interval += 5.0;
        if let Held::Page(_, left) = &mut hold.what {
            if *left == 0 {
                break;
            }
            *left -= 1;
        }
        steps += 1;
    }
    (scroll + d * steps as f32).clamp(0.0, max)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScrollOwner {
    Journal,
    Sheet,
    Potions,
    Factions,
    Achievements,
    Craft,
}

#[derive(Component)]
pub struct ScrollThumb {
    pub owner: ScrollOwner,
    pub pane: usize,
    pub base_y: f32,
    pub round_add: f32,
    pub travel: f32,
    pub max: f32,
    pub inv: f32,
}

impl ScrollThumb {
    /// Moves the thumb to `scroll`, touching the node only when its position changes.
    pub fn place(&self, node: &mut anvil_ecs::change_detection::Mut<Node>, scroll: f32) {
        let off = self.travel * (scroll / self.max).clamp(0.0, 1.0);
        let top = Val::Px(((self.base_y + off).round() + self.round_add) * self.inv);
        if node.top != top {
            node.top = top;
        }
    }
}

/// A vertical scroll bar (`scrollbar.tpl`) along the pane's right edge `right` (the pane loses its width;
/// `UIScrollWindow::Load`), spanning `y .. y + len`, for `visible` px of `content` scrolled by `scroll`.
/// PORT: thumb geometry and the buttons' looks are not decompiled.
#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
pub fn scrollbar_live(
    ui: &mut super::Ui,
    rec: &str,
    right: f32,
    y: f32,
    len: f32,
    (visible, content, scroll): (f32, f32, f32),
    owner: ScrollOwner,
    pane: usize,
) -> Option<Bar> {
    use gd_formats::ui::Rect as URect;
    let r = ui.record(rec)?;
    let field = |k: &str| r.str(k).unwrap_or("").to_owned();
    let img = |ui: &mut super::Ui, rec: &str, k: &str| {
        ui.record(rec)
            .and_then(|b| b.str(k).map(str::to_owned))
            .and_then(|p| ui.image(&p))
    };
    let (up, down) = (
        img(ui, &field("upButton"), "bitmapNameUp"),
        img(ui, &field("downButton"), "bitmapNameUp"),
    );
    let w = up.as_ref().map_or(0.0, |(_, s)| ui.sc(s.x as f32));
    let x = right - w;
    let uh = up.as_ref().map_or(0.0, |(_, s)| ui.sc(s.y as f32));
    let dh = down.as_ref().map_or(0.0, |(_, s)| ui.sc(s.y as f32));
    let (t0, t1) = (y + uh, y + len - dh);
    let piece = |ui: &mut super::Ui, rec: &str, from: f32, to: f32| {
        let (Some(first), Some(mid), Some(last)) = (
            img(ui, rec, "firstEndTexture"),
            img(ui, rec, "middleTexture"),
            img(ui, rec, "lastEndTexture"),
        ) else {
            return None;
        };
        let (fh, lh) = (ui.sc(first.1.y as f32), ui.sc(last.1.y as f32));
        let pw = ui.sc(first.1.x as f32);
        let px = x + ((w - pw) * 0.5).round();
        Some((
            [
                ui.quad_stretch(first.0, URect::new(px, from, pw, fh), Color::WHITE),
                ui.quad_stretch(
                    mid.0,
                    URect::new(px, from + fh, pw, (to - from - fh - lh).max(0.0)),
                    Color::WHITE,
                ),
                ui.quad_stretch(last.0, URect::new(px, to - lh, pw, lh), Color::WHITE),
            ],
            fh,
            lh,
        ))
    };
    piece(ui, &field("scrollTrack"), t0, t1);
    let track = (t1 - t0).max(1.0);
    let thumb = (track * visible / content.max(1.0)).clamp(ui.sc(16.0), track);
    let max = (content - visible).max(1.0);
    let top = t0 + (track - thumb) * (scroll / max).clamp(0.0, 1.0);
    if let Some(([first, mid, last], fh, lh)) =
        piece(ui, &field("scrollBar"), top.round(), (top + thumb).round())
    {
        let travel = track - thumb;
        for (e, base_y, round_add) in [(first, t0, 0.0), (mid, t0, fh), (last, t0 + thumb, -lh)] {
            ui.commands.entity(e).put(ScrollThumb {
                owner,
                pane,
                base_y,
                round_add,
                travel,
                max,
                inv: ui.inv,
            });
        }
    }
    if let Some((h, _)) = up {
        ui.quad(h, URect::new(x, y, w, uh), None, Color::WHITE);
    }
    if let Some((h, s)) = down {
        ui.quad(
            h,
            URect::new(x, y + len - dh, ui.sc(s.x as f32), dh),
            None,
            Color::WHITE,
        );
    }
    Some(Bar {
        up: URect::new(x, y, w, uh),
        down: URect::new(x, y + len - dh, w, dh),
        track: (t0, t1),
        thumb: URect::new(x, t0, w, thumb),
    })
}

/// The windows the policy manages. The first nine and the game menu are the UI's own; the rest are
/// gameplay windows the policy only reads (closing them goes through their requests).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Window {
    Character,
    Skills,
    Devotion,
    Journal,
    Map,
    Factions,
    Achievements,
    LootFilter,
    Altar,
    Shrine,
    Potions,
    Trade,
    Conversation,
    GameMenu,
}

impl Window {
    pub const COUNT: usize = 14;
    pub const ALL: [Window; Self::COUNT] = [
        Window::Character,
        Window::Skills,
        Window::Devotion,
        Window::Journal,
        Window::Map,
        Window::Factions,
        Window::Achievements,
        Window::LootFilter,
        Window::Altar,
        Window::Shrine,
        Window::Potions,
        Window::Trade,
        Window::Conversation,
        Window::GameMenu,
    ];
    pub fn index(self) -> usize {
        self as usize
    }
}

/// The window manager's single open/close policy (`InGameUI::HandleKeyAction` case 52,
/// `UIPlayerHud::CloseWindows` / `UIPlayerHud::ClosePanels`): opening a window closes the windows its row names.
#[derive(Resource)]
pub struct WindowPolicy {
    closes: [u16; Window::COUNT],
}

impl Default for WindowPolicy {
    fn default() -> Self {
        use self::Window::*;
        let mask = |ws: &[Window]| ws.iter().fold(0u16, |m, w| m | (1 << w.index()));
        let mut closes = [0u16; Window::COUNT];
        // Character / Skills and the full-screen Devotion map replace each other: a window opened under
        // the map would stay hidden yet take clicks. Their HUD buttons (`UIPlayerHud::OnToolbarButton`:
        // `ShowCharacterWindow` / `ShowSkillsWindow` / the skills button's `CloseWindows`) run
        // `UIPlayerHud::ClosePanels`, which hides the world map too.
        closes[Character.index()] =
            mask(&[Skills, Devotion, Map, Factions, Achievements, LootFilter]);
        closes[Skills.index()] =
            mask(&[Character, Devotion, Map, Factions, Achievements, LootFilter]);
        closes[Devotion.index()] = mask(&[Character, Skills, Map, Factions, Achievements]);
        closes[Journal.index()] = mask(&[Factions, Achievements]);
        // The map takes the screen: every panel under it closes rather than staying open behind it.
        closes[Map.index()] = mask(&[
            Character,
            Skills,
            Devotion,
            Journal,
            Factions,
            Achievements,
            LootFilter,
        ]);
        closes[Factions.index()] = mask(&[
            Character,
            Skills,
            Devotion,
            Journal,
            Map,
            Achievements,
            LootFilter,
        ]);
        closes[Achievements.index()] = mask(&[
            Character, Skills, Devotion, Journal, Map, Factions, LootFilter,
        ]);
        // `UIPlayerHud::ClosePanels`: the filter press closes factions / achievements too.
        closes[LootFilter.index()] = mask(&[
            Character,
            Skills,
            Devotion,
            Map,
            Altar,
            Shrine,
            Potions,
            Trade,
            Factions,
            Achievements,
        ]);
        closes[Potions.index()] = mask(&[Factions, Achievements]);
        closes[Trade.index()] = mask(&[Factions, Achievements]);
        closes[Conversation.index()] = mask(&[Factions, Achievements]);
        closes[GameMenu.index()] = mask(&[LootFilter]);
        Self { closes }
    }
}

impl WindowPolicy {
    pub fn closes(&self, w: Window) -> impl Iterator<Item = Window> + use<> {
        let m = self.closes[w.index()];
        Window::ALL
            .into_iter()
            .filter(move |o| m & (1 << o.index()) != 0)
    }

    pub fn opened_closer(
        &self,
        w: Window,
        was: &[bool; Window::COUNT],
        now: &[bool; Window::COUNT],
    ) -> bool {
        Window::ALL.into_iter().any(|o| {
            self.closes[o.index()] & (1 << w.index()) != 0 && now[o.index()] && !was[o.index()]
        })
    }
}

/// Every managed window's open state, writable for the UI's own. Closing a gameplay window goes through
/// its request.
#[derive(anvil_ecs::system::SystemParam)]
pub struct Windows<'w> {
    pub panels: ResMut<'w, super::UiPanels>,
    pub journal: ResMut<'w, super::quests::QuestJournal>,
    pub map: ResMut<'w, crate::state::map::MapWindow>,
    pub factions: ResMut<'w, super::factions::FactionsView>,
    pub achievements: ResMut<'w, super::achievements::AchievementsView>,
    pub loot: ResMut<'w, super::lootfilter::LootFilterView>,
    pub menu: ResMut<'w, super::gamemenu::GameMenu>,
    pub altar: ResMut<'w, crate::state::ascendant::AltarMenu>,
    pub trade: Res<'w, crate::state::trade::Trade>,
    shrine: Res<'w, gd_game::devotion::ShrineWindow>,
    potions: Res<'w, gd_game::cauldron::PotionWindow>,
    conv: Res<'w, gd_game::conversation::Conversation>,
    rift: Res<'w, gd_game::riftgates::RiftgateMap>,
    policy: Res<'w, WindowPolicy>,
    out: (
        MessageWriter<'w, gd_game::devotion::ShrineRequest>,
        MessageWriter<'w, gd_game::cauldron::PotionRequest>,
        MessageWriter<'w, gd_game::trade::ServiceRequest>,
        MessageWriter<'w, gd_game::conversation::ConversationRequest>,
        MessageWriter<'w, gd_game::riftgates::RiftgateRequest>,
    ),
}

impl Windows<'_> {
    pub fn is_open(&self, w: Window) -> bool {
        match w {
            Window::Character => self.panels.character,
            Window::Skills => self.panels.skills,
            Window::Devotion => self.panels.devotion,
            Window::Journal => self.journal.open,
            Window::Map => self.map.open || self.rift.open,
            Window::Factions => self.factions.open,
            Window::Achievements => self.achievements.open,
            Window::LootFilter => self.loot.open,
            Window::Altar => self.altar.open,
            Window::Shrine => self.shrine.shrine.is_some(),
            Window::Potions => self.potions.open,
            Window::Trade => self.trade.open.is_some(),
            Window::Conversation => self.conv.view.is_some(),
            Window::GameMenu => self.menu.open,
        }
    }

    pub fn snapshot(&self) -> [bool; Window::COUNT] {
        core::array::from_fn(|i| self.is_open(Window::ALL[i]))
    }

    fn set_open(&mut self, w: Window, open: bool) {
        match w {
            Window::Character => self.panels.character = open,
            Window::Skills => self.panels.skills = open,
            Window::Devotion => self.panels.devotion = open,
            Window::Journal => self.journal.open = open,
            Window::Map => {
                self.map.open = open;
                if !open && self.rift.open {
                    self.out.4.write(gd_game::riftgates::RiftgateRequest::Close);
                }
            }
            Window::Factions => self.factions.open = open,
            Window::Achievements => self.achievements.open = open,
            Window::LootFilter => self.loot.open = open,
            Window::Altar => self.altar.open = open,
            Window::GameMenu => self.menu.open = open,
            Window::Shrine if !open && self.shrine.shrine.is_some() => {
                self.out.0.write(gd_game::devotion::ShrineRequest::Cancel);
            }
            Window::Potions if !open && self.potions.open => {
                self.out.1.write(gd_game::cauldron::PotionRequest::Close);
            }
            Window::Trade if !open && self.trade.open.is_some() => {
                // `gd_game::trade::service_answers` resets the window on this request.
                self.out.2.write(gd_game::trade::ServiceRequest::Close);
            }
            Window::Conversation if !open && self.conv.view.is_some() => {
                self.out
                    .3
                    .write(gd_game::conversation::ConversationRequest::Close);
            }
            _ => {}
        }
    }

    pub fn open(&mut self, w: Window) {
        for o in self.policy.closes(w) {
            self.set_open(o, false);
        }
        self.set_open(w, true);
    }

    pub fn toggle(&mut self, w: Window) {
        if self.is_open(w) {
            self.set_open(w, false);
        } else {
            self.open(w);
        }
    }

    pub fn close(&mut self, w: Window) {
        self.set_open(w, false);
    }
}

#[derive(Component)]
pub struct ButtonLook {
    pub up: Handle<Image>,
    pub over: Option<Handle<Image>>,
    pub disabled: Option<Handle<Image>>,
}

pub fn static_button_live(
    ui: &mut super::Ui,
    rec: &gd_formats::arz::Record,
    o: Vec2,
    enabled: bool,
    label: super::widgets::Label,
) -> Option<(gd_formats::ui::Rect, Entity)> {
    use gd_formats::ui::{Rect as URect, TextAlign};
    let key = if !enabled && rec.str("bitmapNameDisabled").is_some() {
        "bitmapNameDisabled"
    } else {
        "bitmapNameUp"
    };
    let (img, size) = rec.str(key).map(str::to_owned).and_then(|p| ui.image(&p))?;
    let r = URect::new(
        o.x + ui.sc(rec.f32("bitmapPositionX").unwrap_or(0.0)),
        o.y + ui.sc(rec.f32("bitmapPositionY").unwrap_or(0.0)),
        ui.sc(size.x as f32),
        ui.sc(size.y as f32),
    );
    let e = ui.quad(img.clone(), r, None, Color::WHITE);
    let load = |ui: &mut super::Ui, k: &str| {
        rec.str(k)
            .map(str::to_owned)
            .and_then(|p| ui.image(&p))
            .map(|(h, _)| h)
    };
    let over = load(ui, "bitmapNameInFocus");
    let disabled = load(ui, "bitmapNameDisabled");
    ui.commands.entity(e).put(ButtonLook {
        up: img,
        over,
        disabled,
    });
    let text = match label {
        super::widgets::Label::None => None,
        super::widgets::Label::Record => rec.str("textTag").map(|t| ui.fonts.tag(t).to_string()),
        super::widgets::Label::Text(t) => Some(t.to_owned()),
    };
    if let (Some(style), Some(t)) = (rec.str("style"), text) {
        let le = super::widgets::label(ui, r, style, TextAlign::Center, &t);
        if let (false, Some(le)) = (enabled, le) {
            ui.commands.entity(le).queue(|mut em: EntityWorldMut| {
                if let Some(mut i) = em.get_mut::<ImageNode>() {
                    i.color = Color::srgba(0.4, 0.4, 0.4, 1.0);
                }
                if let Some(mut t) = em.get_mut::<ImageNode>() {
                    t.color = t.color.mix(&Color::BLACK, 0.6);
                }
            });
        }
    }
    Some((r, e))
}

pub fn set_button_look(l: &ButtonLook, img: &mut ImageNode, enabled: bool, hovered: bool) {
    let want = match (enabled, hovered) {
        (false, _) if l.disabled.is_some() => l.disabled.as_ref(),
        (true, true) if l.over.is_some() => l.over.as_ref(),
        _ => Some(&l.up),
    };
    if let Some(h) = want
        && img.image != *h
    {
        img.image = h.clone();
    }
}

/// Dev hook: once, orders the player to interact with the nearest NPC within 40 m that `wanted` accepts.
#[cfg(feature = "dev")]
pub(crate) fn interact_nearest(
    label: &str,
    tested: &mut bool,
    npcs: &Query<
        (Entity, &GlobalTransform, &gd_render::character::Character),
        Without<gd_game_core::player::Player>,
    >,
    players: &Query<&Transform, With<gd_game_core::player::Player>>,
    orders: &mut MessageWriter<gd_game::player_orders::PlayerOrder>,
    wanted: impl Fn(&gd_render::character::Character) -> bool,
) {
    let Some(tf) = players.single() else {
        return;
    };
    let near = npcs
        .iter()
        .filter(|(_, gt, c)| gt.translation().distance(tf.translation) < 40.0 && wanted(c))
        .min_by(|a, b| {
            a.1.translation()
                .distance(tf.translation)
                .total_cmp(&b.1.translation().distance(tf.translation))
        });
    if let Some((e, gt, _)) = near {
        *tested = true;
        info!("GD_USE_{label}: walking to it at {}", gt.translation());
        orders.write(gd_game::player_orders::PlayerOrder::Interact(e));
    }
}
