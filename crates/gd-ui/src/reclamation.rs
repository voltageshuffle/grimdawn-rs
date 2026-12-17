//! The spirit guide (`NpcSkillReallocator`, rules and engine facts in `gd_game::reclamation`): clicking one is the
//! shared interact order; in reach gd-game opens the mode, and this module opens what the answer says after closing
//! the open windows (GrimDawn.exe `GameUI::DisplaySkillReallocationWindow` → `UIPlayerHud::CloseWindows`): the skills
//! window in reclamation mode (its clicks become [`ReclaimRequest::Refund`]) or the devotion window in its reclaim
//! mode (a star click refunds, the sidebar shows the money, aether and price). The two windows' tabs to each other
//! move the mode ([`ReclaimRequest::Switch`]). Hiding the window that has the mode sends [`ReclaimRequest::Close`];
//! the mode ending in gd-game (walking away) hides that window.
//!
//! The "nothing to reclaim" message box is the dialog manager's ok box.
use crate::prelude::*;
use crate::state::inventory::UiCapture;
use gd_formats::ui::{Rect as URect, TextBox};
use gd_game::reclamation::{ReclaimAnswer, ReclaimRequest, SkillReclamation, is_spirit_guide};

/// A reclaim label (`textTag`, cut to its text box, over its `bitmapName` art centred on the box; PORT: the art's
/// `bitmapX/YPadding` use is not traced).
pub(crate) fn label(ui: &mut super::Ui, label: &gd_formats::arz::Record, o: Vec2) {
    let tb = TextBox::from_record(label);
    if let Some((h, size)) = label.str("bitmapName").and_then(|b| ui.image(b)) {
        let (w, hgt) = (ui.sc(size.x as f32), ui.sc(size.y as f32));
        let c = Vec2::new(
            o.x + ui.sc(tb.rect.x + tb.rect.w * 0.5),
            o.y + ui.sc(tb.rect.y + tb.rect.h * 0.5),
        );
        ui.quad(
            h,
            URect::new(c.x - w * 0.5, c.y - hgt * 0.5, w, hgt),
            None,
            Color::WHITE,
        );
    }
    let t = label
        .str("textTag")
        .map(|t| ui.fonts.tag(t).to_string())
        .unwrap_or_default();
    let t = match tb.style.as_deref() {
        Some(st) => ui.truncate_line(st, ui.sc(tb.rect.w), &t),
        None => t,
    };
    ui.text(&tb, o, &t);
}

pub struct ReclamationUiPlugin;

impl Plugin for ReclamationUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<NoPointsBox>().add_systems(
            Update,
            spirit_guide_inputs
                .in_set(super::UiInputSet)
                .after(crate::skills::clicks),
        );
        #[cfg(feature = "dev")]
        app.add_systems(
            Update,
            use_spirit_guide
                .in_set(super::UiInputSet)
                .before(spirit_guide_inputs),
        );
        super::window::add_window(app, build_box, box_clicks, |b: Res<NoPointsBox>| {
            b.open || b.rects.is_some()
        });
        app.add_systems(
            Update,
            box_live
                .run_if(|b: Res<NoPointsBox>| b.open || b.rects.is_some())
                .after(build_box)
                .in_set(super::UiPlaySet),
        );
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct ReclaimView {
    /// Refunds made (`SkillReclamation::used`; prices the next one).
    pub used: u32,
    pub bound: Vec<Sym>,
}

impl ReclaimView {
    pub fn put(
        slot: &mut Option<Self>,
        r: Option<&SkillReclamation>,
        devotion: Option<&gd_game_core::devotion::DevotionState>,
    ) -> bool {
        let Some(r) = r.filter(|r| r.skills_mode()) else {
            return slot.take().is_some();
        };
        let bindings = devotion.map_or(&[][..], |d| &d.bindings[..]);
        if let Some(v) = slot
            && v.used == r.used
            && v.bound.len() == bindings.len()
            && v.bound.iter().zip(bindings).all(|(a, b)| *a == b.skill)
        {
            return false;
        }
        *slot = Some(Self {
            used: r.used,
            bound: bindings.iter().map(|b| b.skill).collect(),
        });
        true
    }

    pub fn is_bound(&self, skill: Sym) -> bool {
        self.bound.contains(&skill)
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct DevotionReclaimView {
    pub aether: u32,
}

impl DevotionReclaimView {
    pub fn of(r: Option<&SkillReclamation>, aether: impl FnOnce() -> u32) -> Option<Self> {
        r.filter(|r| r.devotion_mode())
            .map(|_| Self { aether: aether() })
    }
}

#[inline(never)]
fn spirit_guide_inputs(
    a: (
        Res<ButtonInput<MouseButton>>,
        crate::state::casting::ClickKeys,
        Res<UiCapture>,
        Res<gd_game_core::data::GameData>,
        Res<crate::state::hover::Hovered>,
        Query<&gd_render::character::Character, Without<gd_game_core::player::Player>>,
        Query<(), With<gd_game_core::player::Player>>,
        MessageWriter<gd_game_core::player_orders::PlayerOrder>,
    ),
    b: (
        MessageReader<ReclaimAnswer>,
        super::window::Windows,
        Option<Res<SkillReclamation>>,
        MessageWriter<ReclaimRequest>,
        ResMut<NoPointsBox>,
    ),
) {
    click_spirit_guide(a.0, a.1, a.2, a.3, a.4, a.5, a.6, a.7);
    answers(b.0, b.1, b.2, b.3, b.4);
}

#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
fn click_spirit_guide(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: crate::state::casting::ClickKeys,
    capture: Res<UiCapture>,
    data: Res<gd_game_core::data::GameData>,
    hovered: Res<crate::state::hover::Hovered>,
    npcs: Query<&gd_render::character::Character, Without<gd_game_core::player::Player>>,
    players: Query<(), With<gd_game_core::player::Player>>,
    mut orders: MessageWriter<gd_game_core::player_orders::PlayerOrder>,
) {
    if players.single().is_none()
        || capture.0
        || keys.skips_objects()
        || !buttons.just_pressed(MouseButton::Left)
    {
        return;
    }
    let Some(e) = hovered.entity else { return };
    if npcs
        .get(e)
        .is_ok_and(|c| data.db.get_sym(c.record).is_some_and(is_spirit_guide))
    {
        orders.write(gd_game_core::player_orders::PlayerOrder::Interact(e));
    }
}

#[cfg(feature = "dev")]
fn use_spirit_guide(
    hooks: Res<gd_game_core::hooks::Hooks>,
    data: Res<gd_game_core::data::GameData>,
    npcs: Query<
        (Entity, &GlobalTransform, &gd_render::character::Character),
        Without<gd_game_core::player::Player>,
    >,
    players: Query<&Transform, With<gd_game_core::player::Player>>,
    mut orders: MessageWriter<gd_game_core::player_orders::PlayerOrder>,
    mut tested: Local<bool>,
) {
    if !*tested && hooks.gameplay.use_spirit_guide {
        super::window::interact_nearest(
            "SPIRIT_GUIDE",
            &mut tested,
            &npcs,
            &players,
            &mut orders,
            |c| data.db.get_sym(c.record).is_some_and(is_spirit_guide),
        );
    }
}

fn answers(
    mut answers: MessageReader<ReclaimAnswer>,
    mut windows: super::window::Windows,
    state: Option<Res<SkillReclamation>>,
    mut out: MessageWriter<ReclaimRequest>,
    mut no_points: ResMut<NoPointsBox>,
) {
    use super::window::Window;
    for a in answers.read() {
        match a {
            // Through the window policy, so Factions / Achievements / Loot Filter close too.
            ReclaimAnswer::Skills => {
                windows.close(Window::Character);
                windows.close(Window::Devotion);
                windows.open(Window::Skills);
                if windows.panels.skill_tab == 0 {
                    windows.panels.skill_tab = 1;
                }
            }
            ReclaimAnswer::Devotion => {
                windows.close(Window::Character);
                windows.close(Window::Skills);
                windows.open(Window::Devotion);
            }
            ReclaimAnswer::NoPoints => no_points.open = true,
            ReclaimAnswer::Closed { devotion: false } => windows.close(Window::Skills),
            ReclaimAnswer::Closed { devotion: true } => windows.close(Window::Devotion),
        }
    }
    // The window with the mode hid (not by its tab to the other window): the mode ends.
    let panels = &windows.panels;
    if state
        .is_some_and(|s| s.skills_mode() && !panels.skills || s.devotion_mode() && !panels.devotion)
    {
        out.write(ReclaimRequest::Close);
    }
}

#[derive(Default)]
pub struct NoPointsBox {
    open: bool,
    rects: Option<(gd_formats::ui::Rect, Option<gd_formats::ui::Rect>)>,
}
anvil_ecs::resources!(NoPointsBox);

impl NoPointsBox {
    pub fn escape(&mut self) -> bool {
        core::mem::replace(&mut self.open, false)
    }
}

#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
fn build_box(
    mut commands: Commands,
    window: Res<Window>,
    data: Res<gd_game_core::data::GameData>,
    mut state: ResMut<NoPointsBox>,
    roots: Roots,
    mut fresh: gd_game_core::session::NewSession,
    mut built: Local<super::window::Rebuild<(bool, UVec3)>>,
    mut assets: gd_ui_kit::UiAssets,
) {
    if fresh.begun() {
        state.open = false;
        built.reset();
    }
    let win = &*window;
    let size = win.physical_size();
    if size.x == 0 || !built.changed((state.open, size.extend(assets.scale(size).to_bits()))) {
        return;
    }
    roots.despawn(&mut commands, BOX_ROOT);
    state.rects = None;
    if !state.open {
        return;
    }
    let s = assets.scale(size);
    let root = gd_ui_kit::spawn_root(
        &mut commands,
        (BOX_ROOT, super::hud::KeepsShown),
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
    state.rects = super::confirm::ok_box(&mut ui, "tagReclaimNoPoints", (None, false));
    ui.sound_blocker(gd_formats::ui::Rect::new(
        0.0,
        0.0,
        size.x as f32,
        size.y as f32,
    ));
}

fn box_live(
    window: Res<Window>,
    pause: Res<gd_game_core::pause::GamePause>,
    state: Res<NoPointsBox>,
    mouse: Res<ButtonInput<MouseButton>>,
    roots: Roots,
    mut looks: Query<(&super::confirm::ConfirmLook, &mut ImageNode)>,
) {
    let (win, Some((ok, close)), Some(root)) = (&*window, state.rects, roots.one(BOX_ROOT)) else {
        return;
    };
    let hit = super::cursor_px(win).filter(|_| !pause.menu).and_then(|p| {
        if super::contains(&ok, p) {
            Some(super::confirm::Hit::Yes)
        } else if close.is_some_and(|r| super::contains(&r, p)) {
            Some(super::confirm::Hit::Close)
        } else {
            None
        }
    });
    let look = (hit, hit.is_some() && mouse.pressed(MouseButton::Left));
    super::confirm::apply_look(root, look, &mut looks);
}

const BOX_ROOT: RootTag = RootTag("reclamation box");

fn box_clicks(
    buttons: Res<ButtonInput<MouseButton>>,
    window: Res<Window>,
    mut state: ResMut<NoPointsBox>,
    mut capture: ResMut<UiCapture>,
    data: Res<gd_game_core::data::GameData>,
    mut sound: MessageWriter<gd_game_core::visuals::PlaySound>,
) {
    if !state.open {
        return;
    }
    capture.0 = true;
    let (win, Some((ok, close))) = (&*window, state.rects) else {
        return;
    };
    let Some(p) = super::cursor_px(win) else {
        return;
    };
    if !super::widgets::button_pressed(&buttons) {
        return;
    }
    if super::contains(&ok, p) {
        state.open = false;
    } else if close.is_some_and(|r| super::contains(&r, p)) {
        state.open = false;
        if let Some(pak) = super::confirm::close_sound(&data) {
            sound.write(gd_game_core::visuals::PlaySound { pak, at: None });
        }
    }
}
