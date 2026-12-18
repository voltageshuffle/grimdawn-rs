//! The shared UI kit: the record-driven widget builder ([`Ui`], [`UiAssets`]) and common chrome.
//!
//! Layout is computed in physical pixels with the engine's rules (`gd_formats::ui`): UI scale factor
//! from the resolution, window alignment, `round(pos × scale)` for child positions and `texture size ×
//! scale` for bitmaps. Every widget becomes an absolutely positioned port UI node (`anvil_gfx::ui`)
//! under one root, spawned in the engine's draw order.
//!
//! Blending: the engine blends UI in gamma space (its UNORM back buffer); so does the port, so
//! colours, tints and textures' own alpha need no correction.
//!
//! The kit reads gameplay data only; it sends no requests and mutates no gameplay state.
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]

#[cfg(test)]
anvil_platform::test_entry!();

pub mod prelude {
    pub use anvil_app::input::{ButtonInput, KeyCode, MouseButton};
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_gfx::ui::{
        BackgroundColor, BackgroundGradient, BorderColor, ComputedNode, Display, GlobalZIndex,
        ImageNode, Node, Overflow, UiRect, UiSeq, UiSeqCounter, UiSystems, UiTransform, Val,
        ZIndex,
    };
    pub use anvil_platform::log::{debug, error, info, trace, warn};
    pub use anvil_platform::math::Float as _;
    pub use anvil_platform::prelude::*;
    pub use anvil_scene::color::{Color, LinearRgba, Srgba};
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::prelude::*;
    pub use anvil_scene::transform::prelude::*;
    pub use anvil_scene::window::Window;
    pub use anvil_utils::prelude::*;
}

pub mod additive;
pub mod confirm;
pub mod dynfont;
pub mod keys;
pub mod layout;
pub mod masked;
pub mod state;
pub mod text;
pub mod tip;
mod truetype;
pub mod widgets;

pub use anvil_gfx::ui::{UiSeq, UiSeqCounter};

use crate::prelude::*;
use gd_formats::options::Opt;
use gd_formats::ui::{Rect as URect, TextBox, Widget, round_px};
use gd_game_core::data::GameData;
use gd_render::textures::Textures;
use text::{FontCache, LoadedFont};

pub const MASTER: &str = "records/ui/hud/hud_orbmastertable.dbr";
/// The HUD master table of the classic layout (`standardHUD`).
pub const CLASSIC_MASTER: &str = "records/ui/hud/hud_mastertable.dbr";

pub fn master(classic: bool) -> &'static str {
    if classic { CLASSIC_MASTER } else { MASTER }
}

/// `standardHUD`; the default (no options resource) is the orb HUD.
pub fn classic(options: Option<&gd_game_core::options::GameOptions>) -> bool {
    options.is_some_and(|o| o.flag(Opt::StandardHUD))
}

/// Window input systems: before the player's click-to-move and world clicks, so a click on a window
/// never reaches the world.
pub struct UiInputSet;
anvil_ecs::system_sets!(UiInputSet);

/// Everything that shows or reads the playing session (`AppState::InGame`); [`UiInputSet`] and
/// [`HudSet`] are inside it.
pub struct UiPlaySet;
anvil_ecs::system_sets!(UiPlaySet);

/// The HUD chain, after [`gd_game_core::inventory::InventorySet`] so a click's result is applied
/// before the rebuild reads it. What reads or extends the built HUD runs `.after(HudSet)`.
pub struct HudSet;
anvil_ecs::system_sets!(HudSet);

/// Whether the left mouse button was released this frame, from the raw messages: after
/// `ButtonInput::reset_all` the release is never recorded.
pub fn left_released(clicks: &mut MessageReader<anvil_app::input::MouseButtonInput>) -> bool {
    clicks
        .read()
        .filter(|e| {
            e.button == MouseButton::Left && e.state == anvil_app::input::ButtonState::Released
        })
        .count()
        > 0
}

/// Whether physical-px point `p` is inside `r` (half-open: the right and bottom edges are outside).
pub fn contains(r: &gd_formats::ui::Rect, p: Vec2) -> bool {
    p.x >= r.x && p.y >= r.y && p.x < r.x + r.w && p.y < r.y + r.h
}

pub fn cursor_px(win: &Window) -> Option<Vec2> {
    win.cursor_position().map(|c| c * win.scale_factor())
}

/// [`spawn_root`] for an overlay rebuilt every frame: stamped with the frame it was spawned ([`RootFrame`], [`retire_roots`]).
pub fn spawn_frame_root(
    commands: &mut Commands,
    marker: impl Component,
    frame: u32,
    z: i32,
    seq: &mut UiSeqCounter,
) -> Entity {
    let root = spawn_root(commands, marker, z, seq);
    commands.entity(root).put(RootFrame(frame));
    root
}

pub fn set_node_rect(node: &mut Mut<Node>, r: URect, inv: f32) {
    let v = [r.x, r.y, r.w.max(0.0), r.h.max(0.0)].map(|p| Val::Px(p * inv));
    if [node.left, node.top, node.width, node.height] != v {
        let n = &mut **node;
        [n.left, n.top, n.width, n.height] = v;
    }
}

pub fn set_image_src(img: &mut Mut<ImageNode>, src: URect) {
    let r = Some(Rect::new(
        src.x,
        src.y,
        src.x + src.w.max(0.0),
        src.y + src.h.max(0.0),
    ));
    if img.rect != r {
        img.rect = r;
    }
}

/// How a [`LiveText`] draws its string: one styled line, a record text box, or a box with a style and colour override.
#[derive(Clone)]
pub enum TextAt {
    Line {
        style: &'static str,
        at: Vec2,
        centre: bool,
        tint: Color,
    },
    Box {
        tb: TextBox,
        origin: Vec2,
    },
    Colored {
        tb: TextBox,
        style: &'static str,
        origin: Vec2,
        color: Option<[f32; 3]>,
    },
}

pub struct LiveText {
    at: TextAt,
    s: f32,
    inv: f32,
    screen: Vec2,
    shown: String,
}
anvil_ecs::components!(LiveText);

impl LiveText {
    pub fn set(
        &mut self,
        me: Entity,
        text: &str,
        commands: &mut Commands,
        data: &GameData,
        assets: &mut UiAssets,
    ) {
        if self.shown == text {
            return;
        }
        self.shown.clear();
        self.shown.push_str(text);
        commands.queue(move |world: &mut World| {
            while let Some(&child) = world.get::<Children>(me).and_then(|c| c.last()) {
                world.despawn(child);
            }
        });
        let mut ui = assets.ui(commands, data, me, self.s, self.inv, self.screen);
        ui.draw_text(&self.at, text);
    }
}

impl Ui<'_, '_, '_> {
    pub fn live_text(&mut self, at: TextAt, text: &str) -> Entity {
        let node = self
            .commands
            .spawn((
                Node {
                    left: Val::Px(0.0),
                    top: Val::Px(0.0),
                    ..default()
                },
                UiSeq(self.seq.tick()),
            ))
            .id();
        self.commands.entity(self.root).add_child(node);
        let root = core::mem::replace(&mut self.root, node);
        self.draw_text(&at, text);
        self.root = root;
        self.commands.entity(node).put(LiveText {
            at,
            s: self.s,
            inv: self.inv,
            screen: self.screen,
            shown: text.to_owned(),
        });
        node
    }

    fn draw_text(&mut self, at: &TextAt, text: &str) {
        match at {
            TextAt::Line {
                style,
                at,
                centre,
                tint,
            } => {
                let x = if *centre {
                    at.x - (self.text_width(style, text).trunc() * 0.5).trunc()
                } else {
                    at.x
                };
                self.text_line_tinted(style, Vec2::new(x, at.y), text, *tint);
            }
            TextAt::Box { tb, origin } => {
                self.text(tb, *origin, text);
            }
            TextAt::Colored {
                tb,
                style,
                origin,
                color,
            } => {
                self.text_colored(tb, style, *origin, text, *color);
            }
        }
    }
}

/// The frame a rebuilt overlay's root was spawned: a fresh UI root is not drawn on its first frame,
/// so [`retire_roots`] keeps the root being replaced until its successor is drawn.
pub struct RootFrame(pub u32);
anvil_ecs::components!(RootFrame);

anvil_ecs::system_param! {
pub struct FrameRoots<'w, 's> {
    roots: Query<'w, 's, (Entity, &'static RootFrame, &'static RootTag)>,
}
}

impl FrameRoots<'_, '_> {
    pub fn of(&self, tag: RootTag) -> impl Iterator<Item = (Entity, u32)> + '_ {
        self.roots
            .iter()
            .filter_map(move |(e, f, t)| (*t == tag).then_some((e, f.0)))
    }
}

/// Despawns an overlay's old roots: all of them when `clear`; else every root but the newest, once
/// the newest has been drawn (spawned before `frame`) or `replacing`. Returns the root that stays;
/// an overlay updating parts in place must only touch parts under it (the others' despawn is queued).
pub fn retire_roots<I: Iterator<Item = (Entity, u32)>>(
    commands: &mut Commands,
    roots: impl Fn() -> I,
    frame: u32,
    replacing: bool,
    clear: bool,
) -> Option<Entity> {
    // Entity's own Ord is descending in index (inverted NonMax bits): key on the index.
    let newest = roots().max_by_key(|r| (r.1, r.0.index().index()));
    for (e, _) in roots() {
        let keep = !clear && Some(e) == newest.map(|n| n.0);
        if !keep && (clear || replacing || newest.is_some_and(|n| n.1 < frame)) {
            commands.entity(e).try_despawn();
        }
    }
    newest.filter(|_| !clear).map(|n| n.0)
}

anvil_ecs::system_param! {
pub struct UiAssets<'w> {
    pub tex: ResMut<'w, Textures>,
    pub images: ResMut<'w, Assets<Image>>,
    pub fonts: ResMut<'w, FontCache>,
    pub seq: ResMut<'w, UiSeqCounter>,
    options: Option<Res<'w, gd_game_core::options::GameOptions>>,
    scale: Res<'w, state::settings::UiScaleOption>,
}
}

impl UiAssets<'_> {
    pub fn classic_hud(&self) -> bool {
        classic(self.options.as_deref())
    }

    pub fn scale(&self, size: UVec2) -> f32 {
        self.scale.factor(size.x, size.y)
    }

    pub fn ui<'a, 'w, 's>(
        &'a mut self,
        commands: &'a mut Commands<'w, 's>,
        data: &'a GameData,
        root: Entity,
        s: f32,
        inv: f32,
        screen: Vec2,
    ) -> Ui<'a, 'w, 's> {
        Ui {
            commands,
            root,
            data,
            tex: &mut self.tex,
            images: &mut self.images,
            fonts: &mut self.fonts,
            seq: &mut self.seq,
            classic_hud: classic(self.options.as_deref()),
            s,
            inv,
            screen,
            docked: None,
            req: Default::default(),
        }
    }
}

/// Names the window or overlay a root belongs to; unique per window, queried through [`Roots`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RootTag(pub &'static str);
anvil_ecs::components!(RootTag);

anvil_ecs::system_param! {
pub struct Roots<'w, 's> {
    roots: Query<'w, 's, (Entity, &'static RootTag)>,
}
}

impl Roots<'_, '_> {
    pub fn of(&self, tag: RootTag) -> impl Iterator<Item = Entity> + '_ {
        self.roots
            .iter()
            .filter_map(move |(e, t)| (*t == tag).then_some(e))
    }

    pub fn one(&self, tag: RootTag) -> Option<Entity> {
        let mut roots = self.of(tag);
        let first = roots.next()?;
        roots.next().is_none().then_some(first)
    }

    pub fn has(&self, tag: RootTag) -> bool {
        self.of(tag).next().is_some()
    }

    pub fn owns(&self, e: Entity, tag: RootTag) -> bool {
        self.roots.get(e).is_ok_and(|(_, t)| *t == tag)
    }

    pub fn despawn(&self, commands: &mut Commands, tag: RootTag) {
        for e in self.of(tag) {
            commands.entity(e).try_despawn();
        }
    }
}

/// A full-screen, click-through root node for a window or overlay at `z` (`GlobalZIndex`), tagged
/// with `marker` and stamped with its spawn sequence ([`UiSeq`]).
pub fn spawn_root(
    commands: &mut Commands,
    marker: impl Bundle,
    z: i32,
    seq: &mut UiSeqCounter,
) -> Entity {
    commands
        .spawn((
            marker,
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                ..default()
            },
            GlobalZIndex(z),
            UiSeq(seq.tick()),
        ))
        .id()
}

/// `GlobalZIndex` of world-attached overlay text (floating combat text, nameplates, item labels, say
/// bubbles): over the 3D scene, under every HUD group and window (their roots sit at global z 0).
pub const Z_WORLD_TEXT: i32 = -1;

/// The HUD overlays' local [`ZIndex`]: over the HUD group, under the HUD-group windows (even local
/// z) and every `GlobalZIndex` window.
pub const HUD_OVERLAY_Z: i32 = 1;

pub fn spawn_hud_overlay(
    commands: &mut Commands,
    marker: impl Bundle,
    seq: &mut UiSeqCounter,
) -> Entity {
    commands
        .spawn((
            marker,
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                ..default()
            },
            ZIndex(HUD_OVERLAY_Z),
            UiSeq(seq.tick()),
        ))
        .id()
}

pub struct Ui<'a, 'w, 's> {
    pub commands: &'a mut Commands<'w, 's>,
    pub root: Entity,
    pub data: &'a GameData,
    pub tex: &'a mut Textures,
    pub images: &'a mut Assets<Image>,
    pub fonts: &'a mut FontCache,
    /// The global spawn-sequence counter ([`UiSeq`]): the draw-order tie-break.
    pub seq: &'a mut UiSeqCounter,
    pub classic_hud: bool,
    pub s: f32,
    pub inv: f32,
    pub screen: Vec2,
    /// x of the open NPC window and of the inventory when docked together.
    pub docked: Option<(f32, f32)>,
    /// The player's equip requirements for the item cells' unusable marks; the default (level 1, no
    /// attributes) elsewhere.
    pub req: gd_game_core::inventory::Requirements,
}

impl<'a> Ui<'a, '_, '_> {
    pub fn hud_master(&self) -> &'static str {
        master(self.classic_hud)
    }

    pub fn record(&self, path: &str) -> Option<&'a gd_formats::arz::Record> {
        if path.is_empty() {
            return None;
        }
        let r = self.data.db.get(path);
        if r.is_none() {
            warn!("ui: missing record ", path);
        }
        r
    }

    pub fn widget(&self, path: &str) -> Option<Widget> {
        self.record(path).map(Widget::from_record)
    }

    pub fn image(&mut self, path: &str) -> Option<(Handle<Image>, UVec2)> {
        self.image_sym(gd_formats::sym::Sym::new(path))
    }

    /// [`Self::image`] for an interned path: no hashing of the text.
    pub fn image_sym(&mut self, path: gd_formats::sym::Sym) -> Option<(Handle<Image>, UVec2)> {
        let h = self.tex.get(self.data, path, self.images)?;
        let size = self.images.get(&h).map(|i| i.size())?;
        Some((h, size))
    }

    pub fn image_gray(&mut self, path: &str) -> Option<(Handle<Image>, UVec2)> {
        let h = self
            .tex
            .get_gray(self.data, gd_formats::sym::Sym::new(path), self.images)?;
        let size = self.images.get(&h).map(|i| i.size())?;
        Some((h, size))
    }

    /// [`Self::image_gray`] through the `grayscale75` shader (`Textures::get_gray75`).
    pub fn image_gray75(&mut self, path: &str) -> Option<(Handle<Image>, UVec2)> {
        let h = self
            .tex
            .get_gray75(self.data, gd_formats::sym::Sym::new(path), self.images)?;
        let size = self.images.get(&h).map(|i| i.size())?;
        Some((h, size))
    }

    /// `round(v × s)`.
    pub fn sc(&self, v: f32) -> f32 {
        round_px(v * self.s)
    }

    pub fn node(&self, r: URect) -> Node {
        Node {
            left: Val::Px(r.x * self.inv),
            top: Val::Px(r.y * self.inv),
            width: Val::Px(r.w * self.inv),
            height: Val::Px(r.h * self.inv),
            ..default()
        }
    }

    pub fn quad(
        &mut self,
        image: Handle<Image>,
        dst: URect,
        src: Option<URect>,
        color: Color,
    ) -> Entity {
        let mut img = ImageNode::new(image);
        img.color = color;
        img.rect = src.map(|r| Rect::new(r.x, r.y, r.x + r.w, r.y + r.h));
        let e = self
            .commands
            .spawn((self.node(dst), img, UiSeq(self.seq.tick())))
            .id();
        self.commands.entity(self.root).add_child(e);
        e
    }

    /// Like [`Self::quad`]: the image fills `dst` whatever its aspect (the port always stretches).
    pub fn quad_stretch(&mut self, image: Handle<Image>, dst: URect, color: Color) -> Entity {
        self.quad(image, dst, None, color)
    }

    pub fn solid(&mut self, dst: URect, color: Color) -> Entity {
        let e = self
            .commands
            .spawn((
                self.node(dst),
                BackgroundColor(color),
                UiSeq(self.seq.tick()),
            ))
            .id();
        self.commands.entity(self.root).add_child(e);
        e
    }

    pub fn bitmap(&mut self, path: &str, x: f32, y: f32, origin: Vec2) -> Option<(Entity, URect)> {
        let (h, size) = self.image(path)?;
        let r = URect::new(
            origin.x + self.sc(x),
            origin.y + self.sc(y),
            self.sc(size.x as f32),
            self.sc(size.y as f32),
        );
        Some((self.quad(h, r, None, Color::WHITE), r))
    }

    /// is missing).
    pub fn bitmap_field(&mut self, rec: &str, origin: Vec2) -> Option<(Entity, URect)> {
        let Widget::Bitmap { bitmap, x, y } = self.widget(rec)? else {
            return None;
        };
        self.bitmap(&bitmap, x, y, origin)
    }

    pub fn text(&mut self, tb: &TextBox, origin: Vec2, text: &str) -> Option<Entity> {
        self.text_with_style(tb, tb.style.as_deref()?, origin, text)
    }

    pub fn line_height(&mut self, style_path: &str) -> f32 {
        let Some(style) = self.fonts.style(self.data, style_path) else {
            return 0.0;
        };
        let size = style.scaled_size(self.s);
        match self.fonts.font(self.data, style.font) {
            Some(f) => {
                let v = self.fonts.loaded_mut(f).bitmap(size, style.flags, "A");
                gd_formats::ui::measure_text(v.font(), size, style.flags, "A").1 as f32
            }
            None => (size as f32 * 1.2).round(),
        }
    }

    /// The style's pixel size under the UI scale (`StyleManager::LoadStyle`: the style object's `fontSize`, which the
    /// conversation layout `ConversationWindow::Layout` uses as the line height).
    pub fn font_px(&mut self, style_path: &str) -> f32 {
        self.fonts
            .style(self.data, style_path)
            .map_or(0.0, |st| st.scaled_size(self.s) as f32)
    }

    pub fn text_width(&mut self, style_path: &str, text: &str) -> f32 {
        self.fonts.text_width(self.data, style_path, self.s, text)
    }

    /// One line of `text` cut to `max_w` px with "..." (`UITextBox::TruncateLine`).
    /// PORT: the cut is per character; it never splits a `^X` colour code.
    pub fn truncate_line(&mut self, style: &str, max_w: f32, text: &str) -> String {
        let text = self.fonts.resolve(text);
        let text = text.as_ref();
        if self.text_width(style, text) <= max_w {
            return text.to_owned();
        }
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            return String::new();
        }
        let cut = |mut n: usize| {
            while n > 0 && chars[n - 1] == '^' {
                n -= 1;
            }
            n
        };
        // `chars[..n]` without trailing whitespace, then "...".
        let cut_text = |t: &mut String, n: usize| {
            t.clear();
            t.extend(&chars[..n]);
            t.truncate(t.trim_end().len());
            t.push_str("...");
        };
        let mut t = String::new();
        let mut fits = |n: usize| {
            cut_text(&mut t, cut(n));
            self.text_width(style, &t) <= max_w
        };
        if !fits(0) {
            return String::new();
        }
        let (mut lo, mut hi) = (0, chars.len() - 1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if fits(mid) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        cut_text(&mut t, cut(lo));
        t
    }

    /// most `max_w` px wide.
    pub fn wrap_lines(&mut self, style_path: &str, max_w: f32, text: &str) -> Vec<String> {
        let text = self.fonts.resolve(text);
        let text = text.as_ref();
        let Some(style) = self.fonts.style(self.data, style_path) else {
            return Vec::new();
        };
        let size = style.scaled_size(self.s);
        let mut font = self
            .fonts
            .font(self.data, style.font)
            .map(|f| self.fonts.loaded_mut(f));
        let mut out = Vec::new();
        let mut carry = String::new();
        let mut part_c = String::new();
        for part in text.split('\n') {
            part_c.clear();
            part_c.push_str(&carry);
            part_c.push_str(part);
            carry = text::active_color(&part_c);
            match font.as_deref_mut() {
                Some(f) => out.extend(text::wrap_by(&part_c, max_w.trunc(), |t| {
                    let v = f.bitmap(size, style.flags, t);
                    text::bitmap_width(v.font(), size, style.flags, t)
                })),
                None => out.push(part_c.clone()),
            }
        }
        out
    }

    /// px); `alpha` scales its opacity.
    pub fn text_line(
        &mut self,
        style_path: &str,
        pos: Vec2,
        text: &str,
        alpha: f32,
    ) -> Option<Entity> {
        self.text_line_tinted(style_path, pos, text, Color::srgba(1.0, 1.0, 1.0, alpha))
    }

    pub fn text_line_tinted(
        &mut self,
        style_path: &str,
        pos: Vec2,
        text: &str,
        tint: Color,
    ) -> Option<Entity> {
        self.text_line_colored(style_path, pos, text, tint, None)
    }

    pub fn text_line_colored(
        &mut self,
        style_path: &str,
        pos: Vec2,
        text: &str,
        tint: Color,
        color: Option<[f32; 3]>,
    ) -> Option<Entity> {
        if text.is_empty() {
            return None;
        }
        let text = self.fonts.resolve(text);
        let text = text.as_ref();
        let mut style = self.fonts.style(self.data, style_path)?;
        if let Some(c) = color {
            (style.color0, style.color1) = (c, c);
        }
        let font = self.fonts.font(self.data, style.font)?;
        let size = style.scaled_size(self.s);
        let ti = self
            .fonts
            .rasterize_cached(self.images, font, &style, size, text)?;
        let dst = URect::new(
            (pos.x + ti.offset.x).round(),
            (pos.y + ti.offset.y).round(),
            ti.size.x as f32,
            ti.size.y as f32,
        );
        let h = ti.image.clone();
        Some(self.quad(h, dst, None, tint))
    }

    /// A window border of eight bitmaps (record fields `upperLeftTexture`,
    /// `upperRightTexture`, `lowerLeftTexture`, `lowerRightTexture`,
    /// `topTexture`, `bottomTexture`, `leftTexture`, `rightTexture`, with an
    /// optional `prefix` such as `obj`). `Grim Dawn.exe`
    /// `UIWindow::RenderBorder`: every piece lies outside `r`, offset by the upper-left
    /// corner's size: the corners at (x − ulw, y − ulh), (x + w, y − ulh),
    /// (x − ulw, y + h), (x + w, y + h); the top / bottom edges span `w` at
    /// y − ulh / y + h; the left / right edges span `h` at x − ulw / x + w.
    pub fn border(&mut self, rec: &gd_formats::arz::Record, prefix: &str, r: URect, alpha: f32) {
        const KEYS: [&str; 8] = [
            "upperLeftTexture",
            "upperRightTexture",
            "lowerLeftTexture",
            "lowerRightTexture",
            "topTexture",
            "bottomTexture",
            "leftTexture",
            "rightTexture",
        ];
        // The same keys capitalised, after a prefix.
        const PREFIXED: [&str; 8] = [
            "UpperLeftTexture",
            "UpperRightTexture",
            "LowerLeftTexture",
            "LowerRightTexture",
            "TopTexture",
            "BottomTexture",
            "LeftTexture",
            "RightTexture",
        ];
        let paths = if prefix.is_empty() {
            KEYS.map(|k| rec.str(k).unwrap_or(""))
        } else {
            PREFIXED.map(|k| rec.str(&text!(prefix, k)).unwrap_or(""))
        };
        self.border_paths(&paths, r, alpha);
    }

    pub fn border_paths(&mut self, paths: &[&str; 8], r: URect, alpha: f32) {
        let tex = self.border_textures(paths);
        let Some((_, uls)) = &tex[0] else {
            return;
        };
        let (cw, ch) = (self.sc(uls.x as f32), self.sc(uls.y as f32));
        let rects: [URect; 8] = core::array::from_fn(|i| {
            let (iw, ih) = tex[i].as_ref().map_or((0.0, 0.0), |(_, s)| {
                (self.sc(s.x as f32), self.sc(s.y as f32))
            });
            match i {
                0 => URect::new(r.x - cw, r.y - ch, cw, ch),
                1 => URect::new(r.x + r.w, r.y - ch, iw, ih),
                2 => URect::new(r.x - cw, r.y + r.h, iw, ih),
                3 => URect::new(r.x + r.w, r.y + r.h, iw, ih),
                4 => URect::new(r.x, r.y - ch, r.w, ih),
                5 => URect::new(r.x, r.y + r.h, r.w, ih),
                6 => URect::new(r.x - cw, r.y, iw, r.h),
                _ => URect::new(r.x + r.w, r.y, iw, r.h),
            }
        });
        self.draw_border(&tex, rects, alpha);
    }

    /// The border drawn OVER `r`'s edges (the item tooltip's rollover box, `RolloverWindow`): the
    /// corners sit inside the box's corners at their own size, the edges span between them (top /
    /// bottom `w − left − right`, left / right `h − top − bottom`), each edge's thickness its own
    /// bitmap's. `corr` is the style's 1 px border correction (`borderCorrectionOffsetX/Y` shift the
    /// edges' start, `…XSize/YSize` grow them), rounded as the rollover draw rounds it.
    pub fn border_over(
        &mut self,
        paths: &[&str; 8],
        r: URect,
        alpha: f32,
        corr: (f32, f32, f32, f32),
    ) {
        let tex = self.border_textures(paths);
        let th = |i: usize, w: bool| {
            tex[i].as_ref().map_or(0.0, |(_, s)| {
                (if w { s.x } else { s.y } as f32 * self.s).round()
            })
        };
        let (bt, bb, bl, br) = (th(4, false), th(5, false), th(6, true), th(7, true));
        let (ex, ey, ew, eh) = (
            corr.0.round(),
            corr.1.round(),
            corr.2.round(),
            corr.3.round(),
        );
        let (w, h) = (r.w, r.h);
        let rects: [URect; 8] = core::array::from_fn(|i| {
            let (cw, ch) = tex[i].as_ref().map_or((0.0, 0.0), |(_, s)| {
                ((s.x as f32 * self.s).round(), (s.y as f32 * self.s).round())
            });
            match i {
                0 => URect::new(r.x, r.y, cw, ch),
                1 => URect::new(r.x + w - cw, r.y, cw, ch),
                2 => URect::new(r.x, r.y + h - ch, cw, ch),
                3 => URect::new(r.x + w - cw, r.y + h - ch, cw, ch),
                4 => URect::new(r.x + bl + ex, r.y, w - bl - br + ew, bt),
                5 => URect::new(r.x + bl + ex, r.y + h - bb, w - bl - br + ew, bb),
                6 => URect::new(r.x, r.y + bt + ey, bl, h - bt - bb + eh),
                _ => URect::new(r.x + w - br, r.y + bt + ey, br, h - bt - bb + eh),
            }
        });
        self.draw_border(&tex, rects, alpha);
    }

    fn border_textures(&mut self, paths: &[&str; 8]) -> [Option<(Handle<Image>, UVec2)>; 8] {
        core::array::from_fn(|i| {
            let p = paths[i];
            (!p.is_empty()).then(|| self.image(p)).flatten()
        })
    }

    /// size), tinted white at `alpha`.
    fn draw_border(
        &mut self,
        tex: &[Option<(Handle<Image>, UVec2)>; 8],
        rects: [URect; 8],
        alpha: f32,
    ) {
        let tint = Color::srgba(1.0, 1.0, 1.0, alpha);
        for i in 0..8 {
            if let Some((h, _)) = &tex[i] {
                self.quad_stretch(h.clone(), rects[i], tint);
            }
        }
    }

    pub fn text_with_style(
        &mut self,
        tb: &TextBox,
        style_path: &str,
        origin: Vec2,
        text: &str,
    ) -> Option<Entity> {
        self.text_colored(tb, style_path, origin, text, None)
    }

    /// [`Self::text_with_style`] with the text widget's colour override (`TextWidget.overrideColor` /
    /// `TextWidget.color` replaces both glyph colours).
    pub fn text_colored(
        &mut self,
        tb: &TextBox,
        style_path: &str,
        origin: Vec2,
        text: &str,
        color: Option<[f32; 3]>,
    ) -> Option<Entity> {
        if text.is_empty() {
            return None;
        }
        let text = self.fonts.resolve(text);
        let text = text.as_ref();
        let mut style = self.fonts.style(self.data, style_path)?;
        if let Some(c) = color {
            (style.color0, style.color1) = (c, c);
        }
        let font = self.fonts.font(self.data, style.font)?;
        let size = style.scaled_size(self.s);
        let bx = URect::new(
            origin.x + self.sc(tb.rect.x),
            origin.y + self.sc(tb.rect.y),
            self.sc(tb.rect.w),
            self.sc(tb.rect.h),
        );
        // PORT: a TrueType font's text wraps to a tall box (the bitmap fonts' strings are laid out as is).
        let wrapped;
        let text = if matches!(self.fonts.loaded(font), LoadedFont::Dynamic(_))
            && bx.h > self.line_height(style_path) * 1.5
        {
            wrapped = self.wrap_lines(style_path, bx.w, text).join("\n");
            wrapped.as_str()
        } else {
            text
        };
        let ti = self
            .fonts
            .rasterize_cached(self.images, font, &style, size, text)?;
        let x = tb.align_x.place(bx.x, bx.w, ti.layout.width);
        let y = tb.align_y.place(bx.y, bx.h, ti.layout.height);
        let dst = URect::new(
            x + ti.offset.x,
            y + ti.offset.y,
            ti.size.x as f32,
            ti.size.y as f32,
        );
        let h = ti.image.clone();
        Some(self.quad(h, dst, None, Color::WHITE))
    }
}
