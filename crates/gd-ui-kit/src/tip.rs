//! The skill-style hover tooltip: the text-line box of `gd_sim::skill_tooltip` lines (skill buttons,
//! devotion stars, buff icons, hot slots, pick lists), drawn by [`draw_wrapped`] and put on screen by
//! [`TipCanvas`].
//!
//! PORT: the game's tooltip window is drawn by the engine, not a database record; the box is a plain
//! translucent panel placed by each caller's rule.
//!
//! Delay (`RolloverWindow`): `SetRollover` restarts the counter only when the object differs from the
//! shown one; `Tick` adds the frame's ms, and `Update` shows it once the counter reaches the request
//! style's `delay` (`RolloverStyleUIHelp`, default 0), or at once while game time is paused. Styles:
//! `style_hotslotbuttons` (600 ms) for a hot slot (`HotSlotButton::GetRollover`), else `style_default`
//! (150 ms, `RolloverRequest::RolloverRequest`). While the game menu holds the game, the HUD's mouse
//! handler (`UIPlayerHud::HandleMouseEvent`) hides the rollover: the counter starts over once the
//! menu is gone. PORT: the object is told by the tooltip's first line, so a changed text for the
//! same object keeps its counter.
use super::Ui;
use crate::prelude::*;
use anvil_ecs::system::SystemParam;
use gd_formats::ui::{Rect as URect, TextBox};
use gd_game_core::data::GameData;

const TIP_WIDTH: f32 = 300.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipOwner {
    Skills,
    Devotion,
    Buff,
    Hotbar,
    Altar,
    Potions,
    HotbarPick,
}

#[derive(Component)]
pub struct TipRoot(pub TipOwner);

impl TipOwner {
    fn style(self) -> &'static str {
        match self {
            TipOwner::Hotbar => "records/ui/styles/rollover/style_hotslotbuttons.dbr",
            TipOwner::Skills
            | TipOwner::Devotion
            | TipOwner::Buff
            | TipOwner::Altar
            | TipOwner::Potions
            | TipOwner::HotbarPick => "records/ui/styles/rollover/style_default.dbr",
        }
    }
}

#[derive(Component)]
pub struct TipDelay {
    object: String,
    ms: f32,
    delay: f32,
    menu_hidden: bool,
}

impl TipDelay {
    pub fn skill(object: String, delay: f32) -> Self {
        Self {
            object,
            ms: 0.0,
            delay,
            menu_hidden: true,
        }
    }

    /// The menu manager's rollover box delay (500 ms, `MenuRolloverBox::Draw`): the game menu does not
    /// hide it.
    pub fn menu(object: String, delay: f32) -> Self {
        Self {
            object,
            ms: 0.0,
            delay,
            menu_hidden: false,
        }
    }

    pub fn with_ms(mut self, ms: f32) -> Self {
        self.ms = ms;
        self
    }

    pub fn tick(&mut self, dt_ms: f32, pause: &gd_game_core::pause::GamePause) -> bool {
        matches!(advance(self, dt_ms, pause), Visibility::Inherited)
    }
}

impl Default for TipDelay {
    fn default() -> Self {
        Self::skill(String::new(), 0.0)
    }
}

pub fn delay_tips(
    time: Res<RealTime>,
    pause: Res<gd_game_core::pause::GamePause>,
    mut roots: Query<(&mut TipDelay, &mut Visibility)>,
) {
    for (mut d, mut vis) in &mut roots {
        vis.set_if_neq(advance(&mut d, time.delta_secs() * 1000.0, &pause));
    }
}

fn advance(d: &mut TipDelay, dt: f32, pause: &gd_game_core::pause::GamePause) -> Visibility {
    if pause.menu && d.menu_hidden {
        d.ms = 0.0;
    } else {
        d.ms += dt;
    }
    shown(d, pause)
}

fn shown(d: &TipDelay, pause: &gd_game_core::pause::GamePause) -> Visibility {
    if (!pause.menu || !d.menu_hidden) && (d.ms >= d.delay || pause.paused()) {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    }
}

/// How tall a blank line (`GameTextLines::AddBlankLine`, class 0) is. PORT: the default style's
/// line, or the last description line's (the devotion map).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Blank {
    #[default]
    DefaultLine,
    DescriptionLine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Wrap {
    /// [`TIP_WIDTH`] (PORT).
    #[default]
    Fixed,
    /// `RolloverWindow::Layout`, `wrapMode` = 1: lines wrap at the width of [`SAMPLE_TEXT`] in the
    /// description style (class 47); the box is as wide as the widest line.
    Sample,
}

/// The rollover window's placement mode 4 (`RolloverWindow::Place`): centred below the anchor rect,
/// clamped on screen horizontally, and moved up to end at the screen's bottom edge.
pub fn place_below(anchor: URect, w: f32, h: f32, screen: Vec2) -> (f32, f32) {
    let mut cx = anchor.x + anchor.w * 0.5;
    if cx - w * 0.5 < 0.0 {
        cx = w * 0.5;
    }
    if cx + w * 0.5 > screen.x {
        cx = screen.x - w * 0.5;
    }
    let mut y = anchor.y + anchor.h;
    if y + h > screen.y {
        y = screen.y - h;
    }
    (cx - w * 0.5, y)
}

/// The sample line a mode 1 request measures its wrap width with (`PlayerStatusIcons::GetRolloverText`).
pub const SAMPLE_TEXT: &str = "The quick brown fox jumped over the lazy dog";

pub fn draw_wrapped(
    ui: &mut Ui,
    lines: &[gd_sim::skill_tooltip::TextLine],
    blank: Blank,
    wrap: Wrap,
    place: impl FnOnce(f32, f32, Vec2, f32) -> (f32, f32),
) {
    let s = ui.s;
    let pad = ui.sc(8.0);
    let col_w = match wrap {
        Wrap::Fixed => ui.sc(TIP_WIDTH),
        Wrap::Sample => {
            let path = ui
                .fonts
                .class_style(ui.data, gd_sim::skill_tooltip::class::SKILL_DESCRIPTION)
                .0;
            let style = path.as_ref().and_then(|p| ui.fonts.style(ui.data, p));
            let font = style
                .as_ref()
                .and_then(|st| ui.fonts.font(ui.data, &st.font));
            match (&style, font.as_deref()) {
                (Some(st), Some(f)) => {
                    let size = st.scaled_size(s);
                    let v = f.bitmap(size, st.flags, SAMPLE_TEXT);
                    gd_formats::ui::layout_text(
                        v.font(),
                        size,
                        st.flags,
                        SAMPLE_TEXT,
                        (st.color0, st.color1),
                    )
                    .width as f32
                }
                _ => ui.sc(TIP_WIDTH),
            }
        }
    };
    let mut widest = 0.0f32;
    type Row = (
        Option<alloc::sync::Arc<str>>,
        String,
        f32,
        Option<usize>,
        f32,
    );
    let mut rows: Vec<Row> = Vec::new();
    let mut description_h = 0.0f32;
    let data = ui.data;
    let engine = data.db.get("records/game/gameengine.dbr");
    for l in lines {
        // `GameEngine::GetGameTextStyleIndent`.
        let (style_path, indent) = ui.fonts.class_style(ui.data, l.class);
        let indent = indent * s;
        let style = style_path.as_ref().and_then(|p| ui.fonts.style(ui.data, p));
        let font = style
            .as_ref()
            .and_then(|st| ui.fonts.font(ui.data, &st.font));
        let px = style.as_ref().map_or(12, |st| st.scaled_size(s));
        let measure = |t: &str| -> (f32, f32) {
            match (&style, font.as_deref()) {
                (Some(st), Some(f)) => {
                    let v = f.bitmap(px, st.flags, t);
                    let lay = gd_formats::ui::layout_text(
                        v.font(),
                        px,
                        st.flags,
                        t,
                        (st.color0, st.color1),
                    );
                    (lay.width as f32, lay.height as f32)
                }
                _ => (
                    gd_formats::text::strip_markup(t).chars().count() as f32 * px as f32 * 0.5,
                    px as f32 * 1.2,
                ),
            }
        };
        if l.text.is_empty() {
            let h = match blank {
                Blank::DefaultLine => measure("A").1,
                Blank::DescriptionLine => description_h.max(measure("A").1),
            };
            rows.push((None, String::new(), h, None, 0.0));
            continue;
        }
        for (i, part) in super::text::wrap_by(&l.text, col_w - indent, |t| measure(t).0)
            .into_iter()
            .enumerate()
        {
            let (pw, ph) = measure(&part);
            widest = widest.max(pw + indent);
            let h = ph.max(px as f32 * 1.1);
            if l.class == gd_sim::skill_tooltip::class::SKILL_DESCRIPTION {
                description_h = h;
            }
            rows.push((
                style_path.clone(),
                part,
                h,
                if i == 0 { l.icon } else { None },
                indent,
            ));
        }
    }
    let total_h: f32 = rows.iter().map(|r| r.2).sum();
    let text_w = match wrap {
        Wrap::Fixed => col_w,
        Wrap::Sample if widest > 0.0 => widest,
        Wrap::Sample => col_w,
    };
    let (w, h) = (text_w + 2.0 * pad, total_h + 2.0 * pad);
    let (x, y) = place(w, h, ui.screen, ui.sc(6.0));
    ui.solid(URect::new(x, y, w, h), Color::srgba(0.0, 0.0, 0.0, 0.82));
    let mut cy = y + pad;
    for (style, text, rh, icon, indent) in rows {
        let mut tx = x + pad + indent;
        if let Some(a) = icon
            && let Some(path) =
                engine.and_then(|r| r.str(&format!("affinity{}Icon", a + 1)).map(str::to_owned))
            && let Some((_, r)) = ui.bitmap(&path, 0.0, 0.0, Vec2::new(tx, cy))
        {
            tx += r.w + ui.sc(3.0);
        }
        if let Some(st) = style {
            let tb = TextBox {
                style: None,
                rect: URect::new(0.0, 0.0, col_w / s, rh / s),
                align_x: gd_formats::ui::TextAlign::Start,
                align_y: gd_formats::ui::TextAlign::Start,
                tag: None,
                glow: None,
            };
            ui.text_with_style(&tb, &st, Vec2::new(tx, cy), &text);
        }
        cy += rh;
    }
}

#[derive(SystemParam)]
pub struct TipCanvas<'w, 's> {
    commands: Commands<'w, 's>,
    window: Res<'w, Window>,
    pub data: Res<'w, GameData>,
    pub assets: super::UiAssets<'w>,
    roots: Query<'w, 's, (Entity, &'static TipRoot, Option<&'static TipDelay>)>,
    pause: Res<'w, gd_game_core::pause::GamePause>,
}

impl<'w, 's> TipCanvas<'w, 's> {
    pub fn size(&self) -> Option<UVec2> {
        let win = &*self.window;
        let size = UVec2::new(win.physical_width(), win.physical_height());
        (size.x > 0 && size.y > 0).then_some(size)
    }

    pub fn clear(&mut self, owner: TipOwner) {
        for (e, r, _) in &self.roots {
            if r.0 == owner {
                self.commands.entity(e).try_despawn();
            }
        }
    }

    pub fn show(
        &mut self,
        owner: TipOwner,
        lines: &[gd_sim::skill_tooltip::TextLine],
        blank: Blank,
        place: impl FnOnce(f32, f32, Vec2, f32) -> (f32, f32),
    ) {
        self.show_wrapped(owner, lines, blank, Wrap::Fixed, place);
    }

    pub fn show_wrapped(
        &mut self,
        owner: TipOwner,
        lines: &[gd_sim::skill_tooltip::TextLine],
        blank: Blank,
        wrap: Wrap,
        place: impl FnOnce(f32, f32, Vec2, f32) -> (f32, f32),
    ) {
        let object = lines.first().map(|l| l.text.clone()).unwrap_or_default();
        let ms = self
            .roots
            .iter()
            .find_map(|(_, r, d)| d.filter(|d| r.0 == owner && d.object == object))
            .map_or(0.0, |d| d.ms);
        self.clear(owner);
        let win = &*self.window;
        let Some(size) = self.size() else { return };
        let delay = self
            .data
            .db
            .get(owner.style())
            .and_then(|r| r.i32("delay"))
            .unwrap_or(0) as f32;
        let wait = TipDelay::skill(object, delay).with_ms(ms);
        let visibility = shown(&wait, &self.pause);
        let root = self
            .commands
            .spawn((
                TipRoot(owner),
                wait,
                visibility,
                Node {
                    position_type: PositionType::Absolute,
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
                GlobalZIndex(1000),
                UiSeq(self.assets.seq.tick()),
            ))
            .id();
        let mut ui = self.assets.ui(
            &mut self.commands,
            &self.data,
            root,
            self.assets.scale(size),
            1.0 / win.scale_factor(),
            Vec2::new(size.x as f32, size.y as f32),
        );
        draw_wrapped(&mut ui, lines, blank, wrap, place);
    }
}
