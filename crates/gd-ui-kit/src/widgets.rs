//! Widgets more than one window draws from a record.
//!
//! `ButtonStaticText` records (the game menu's and the confirmation box's buttons, the shrine window's): the bitmap at
//! the record's `bitmapPosition` from the window origin by state (up, `bitmapNameInFocus` hovered, `bitmapNameDisabled`
//! disabled), the label centred in its `style`. The main menu's `menubutton` is another class (own text font, offset
//! and disabled tint, `MenuButton::Draw`): `mainmenu.rs`.
//!
//! Button sounds ([`ButtonSound`], [`play_button_sounds`]), Grim Dawn.exe:
//! - in-game buttons (`UIButton`, loader `UIButton::Load`) have `soundNameDown` and `soundNameUp` only: going down on a
//!   press plays `soundNameDown` (`UIButton::Press` / `UIButton::SetDown`); no hover sound;
//! - menu buttons (`menubutton` / `menucheckbutton`, loaders `MenuButton::Load` / `MenuCheckButton::Load`) have
//!   `soundNameOver` and `soundNameDown`: the mouse handler (`MenuButton::HandleMouseEvent`) plays `soundNameOver` when
//!   the cursor enters an enabled button and `soundNameDown` on a left press on it; a disabled one plays neither. The
//!   options pages' check boxes are built in code (`MenuCheckBox::MenuCheckBox`) with the menu constants'
//!   `gemButtonRolloverSound` (none in stock) and `gemButtonClickSound`;
//! - sounds play while the game is paused (`SoundPak::EnablePauseHack`).
//!
//! The button classes' one activation rule ([`button_pressed`]): a left press activates.
//!
//! PORT: the engine routes the mouse through the widget tree; here the frontmost root ([`RootZ`])
//! with a registered [`ButtonSound`] rect under the cursor takes the press and the hover.
use super::Ui;
use crate::prelude::*;
use gd_formats::ui::{Rect as URect, TextAlign};

#[derive(Clone, PartialEq)]
pub struct ButtonSound {
    pub rect: URect,
    pub over: Option<&'static str>,
    pub down: Option<&'static str>,
}
anvil_ecs::components!(ButtonSound);

impl Ui<'_, '_, '_> {
    pub fn button_sound(
        &mut self,
        rect: URect,
        over: Option<&'static str>,
        down: Option<&'static str>,
    ) {
        let s = |v: Option<&'static str>| v.filter(|s| !s.is_empty());
        self.spawn_sound(ButtonSound {
            rect,
            over: s(over),
            down: s(down),
        });
    }

    pub fn record_button_sound(&mut self, rect: URect, rec: &gd_formats::arz::Record) {
        self.button_sound(rect, rec.str("soundNameOver"), rec.str("soundNameDown"));
    }

    pub fn record_path_button_sound(&mut self, rect: URect, rec: &str) {
        if let Some(b) = self.record(rec) {
            self.record_button_sound(rect, b);
        }
    }

    pub fn sound_blocker(&mut self, rect: URect) {
        self.spawn_sound(ButtonSound {
            rect,
            over: None,
            down: None,
        });
    }

    fn spawn_sound(&mut self, b: ButtonSound) {
        if self.root == Entity::PLACEHOLDER {
            return;
        }
        self.commands.spawn((
            b,
            Node {
                display: Display::None,
                ..default()
            },
            ChildOf(self.root),
        ));
    }
}

pub fn button_sounds(
    hovered: Option<&ButtonSound>,
    last: &mut Option<URect>,
    pressed: bool,
) -> [Option<&'static str>; 2] {
    let rect = hovered.map(|b| b.rect);
    let over = hovered.and_then(|b| b.over).filter(|_| rect != *last);
    *last = rect;
    let down = hovered.and_then(|b| b.down).filter(|_| pressed);
    [over, down]
}

pub type RootZ<'w, 's> = Query<'w, 's, (Option<&'static GlobalZIndex>, Option<&'static ZIndex>)>;

pub fn frontmost<'a>(
    p: Vec2,
    buttons: &'a Query<'_, '_, (&ButtonSound, &ChildOf, &InheritedVisibility)>,
    roots: &RootZ,
) -> Option<&'a ButtonSound> {
    buttons
        .iter()
        .filter(|(b, _, v)| v.get() && super::contains(&b.rect, p))
        .max_by_key(|(b, c, _)| {
            let (g, l) = roots.get(c.parent()).map_or((0, 0), |(g, l)| {
                (g.map_or(0, |g| g.0), l.map_or(0, |l| l.0))
            });
            (g, l, b.over.is_some() || b.down.is_some())
        })
        .map(|(b, ..)| b)
}

#[allow(
    clippy::type_complexity,
    reason = "input tuple mirrors the system param set"
)]
pub fn mouse_input(
    a: (
        Res<ButtonInput<MouseButton>>,
        Res<Window>,
        Query<(&ButtonSound, &ChildOf, &InheritedVisibility)>,
        RootZ,
        Local<Option<URect>>,
        MessageWriter<gd_game_core::visuals::PlaySound>,
    ),
    b: (
        ResMut<crate::keys::KeyBindings>,
        Res<ButtonInput<MouseButton>>,
        Res<gd_game_core::pause::GamePause>,
        MessageReader<anvil_app::input::MouseWheel>,
    ),
) {
    play_button_sounds(a.0, a.1, a.2, a.3, a.4, a.5);
    crate::keys::mouse_codes(b.0, b.1, b.2, b.3);
}

pub fn play_button_sounds(
    mouse: Res<ButtonInput<MouseButton>>,
    window: Res<Window>,
    buttons: Query<(&ButtonSound, &ChildOf, &InheritedVisibility)>,
    roots: RootZ,
    mut last: Local<Option<URect>>,
    mut sound: MessageWriter<gd_game_core::visuals::PlaySound>,
) {
    let p = super::cursor_px(&window);
    let hovered = p.and_then(|p| frontmost(p, &buttons, &roots));
    for pak in button_sounds(hovered, &mut last, mouse.just_pressed(MouseButton::Left))
        .into_iter()
        .flatten()
    {
        sound.write(gd_game_core::visuals::PlaySound { pak, at: None });
    }
}

/// A left press activates (`UIButton::Press`, `MenuButton::HandleMouseEvent`); a release never
/// does. The HUD level-up indicator is the engine's own release exception
/// (`UIPlayerHud::OnToolbarButton` event 1).
pub fn button_pressed(buttons: &ButtonInput<MouseButton>) -> bool {
    buttons.just_pressed(MouseButton::Left)
}

pub fn edit_key(
    logical: &anvil_app::input::Key,
    code: KeyCode,
    ctrl: bool,
) -> Option<gd_sim::edit::EditKey> {
    use anvil_app::input::{Key, KeyCode as K};
    use gd_sim::edit::EditKey;
    Some(match (logical, code) {
        (_, K::KeyA) if ctrl => EditKey::SelectAll,
        (_, K::KeyC) if ctrl => EditKey::Copy,
        (_, K::KeyV) if ctrl => EditKey::Paste,
        _ if ctrl => return None,
        (Key::Backspace, _) => EditKey::Backspace,
        (Key::Delete, _) => EditKey::Delete,
        (Key::ArrowLeft, _) => EditKey::Left,
        (Key::ArrowRight, _) => EditKey::Right,
        (Key::Home, _) => EditKey::Home,
        (Key::End, _) => EditKey::End,
        _ => return None,
    })
}

#[derive(Clone, Copy)]
pub enum Label<'a> {
    None,
    Record,
    Text(&'a str),
}

pub fn label(ui: &mut Ui, r: URect, style: &str, align: TextAlign, text: &str) -> Option<Entity> {
    label_colored(ui, r, style, align, text, None)
}

/// [`label`] with the text widget's colour override (both glyph colours replaced).
pub fn label_colored(
    ui: &mut Ui,
    r: URect,
    style: &str,
    align: TextAlign,
    text: &str,
    color: Option<[f32; 3]>,
) -> Option<Entity> {
    let tb = gd_formats::ui::TextBox {
        style: None,
        rect: gd_formats::ui::Rect::new(r.x / ui.s, r.y / ui.s, r.w / ui.s, r.h / ui.s),
        align_x: align,
        align_y: TextAlign::Center,
        tag: None,
        glow: None,
    };
    ui.text_colored(&tb, style, Vec2::ZERO, text, color)
}

/// The width of a `ButtonStaticText`: its texture width, grown to fit the label plus `2 * sc(10)`.
/// PORT: the stock button is fixed at its bitmap's width; a long label overflows it.
pub fn button_width(
    ui: &mut Ui,
    rec: &gd_formats::arz::Record,
    tex_w: f32,
    text: Option<&str>,
) -> f32 {
    let lw = match (rec.str("style"), text) {
        (Some(style), Some(t)) => ui.text_width(style, t),
        _ => 0.0,
    };
    tex_w.max(lw + 2.0 * ui.sc(10.0))
}

/// A disabled `ButtonStaticText` (`ButtonStatic::Render` / `ButtonStaticText2::Render`, flags disabled + dimmed): the
/// `bitmapNameDisabled` frame as is, or without one the up frame at 0.6; the label in flat 0.5 grey instead of its
/// style's colours.
pub fn static_button(
    ui: &mut Ui,
    rec: &gd_formats::arz::Record,
    o: Vec2,
    enabled: bool,
    hovered: bool,
    label: Label,
) -> Option<URect> {
    let key = match (enabled, hovered) {
        (false, _) if rec.str("bitmapNameDisabled").is_some() => "bitmapNameDisabled",
        (true, true) if rec.str("bitmapNameInFocus").is_some() => "bitmapNameInFocus",
        _ => "bitmapNameUp",
    };
    let (img, size) = rec.str(key).and_then(|p| ui.image(p))?;
    let frame = if enabled || key == "bitmapNameDisabled" {
        Color::WHITE
    } else {
        Color::srgb(0.6, 0.6, 0.6)
    };
    let tags = ui.fonts.tags;
    let text = match label {
        Label::None => None,
        Label::Record => rec.str("textTag").map(|t| tags.get(t).unwrap_or(t)),
        Label::Text(t) => Some(t),
    };
    let tex_w = ui.sc(size.x as f32);
    let w = button_width(ui, rec, tex_w, text);
    let r = URect::new(
        o.x + ui.sc(rec.f32("bitmapPositionX").unwrap_or(0.0)),
        o.y + ui.sc(rec.f32("bitmapPositionY").unwrap_or(0.0)),
        w,
        ui.sc(size.y as f32),
    );
    if w > tex_w {
        ui.quad_stretch(img, r, frame);
    } else {
        ui.quad(img, r, None, frame);
    }
    if let (Some(style), Some(t)) = (rec.str("style"), text) {
        let grey = (!enabled).then_some([0.5; 3]);
        label_colored(ui, r, style, TextAlign::Center, t, grey);
    }
    Some(r)
}
