//! Text with the game's own fonts.
//!
//! FNTX (bitmap) fonts are laid out exactly like `GraphicsFont2`
//! ([`gd_formats::ui::layout_text`]) and rasterised on the CPU into one image
//! per text widget: each glyph quad samples the atlas bilinearly and is shaded
//! with the style's top→bottom colour pair (`fontColor0` → `fontColor1`, per
//! glyph quad as the engine's vertex colours do). FNTD fonts carry a TrueType
//! file, rasterised on demand into an FNTX-shaped atlas ([`crate::dynfont`]) and then drawn the same way.
//!
//! PORT: fonts follow the localisation language: [`FontCache::font`] tries `fonts/<code>/` first
//! and falls back to the root (English) files. CJK text (ja/ko/zh) also wraps between characters
//! ([`wrap_by`]; the engine's per-language word mode, `LocalizationManager`).
use crate::dynfont::{Atlas, DynamicFace};
use crate::prelude::*;
use alloc::sync::Arc;
use anvil_platform::collections::HashMap;
use anvil_scene::image::TextureFormat;
use gd_formats::fnt::{BitmapFont, Font as GdFont};
use gd_formats::text::TagTable;
use gd_formats::ui::{FontStyle, TextLayout, layout_text};
use gd_game_core::data::GameData;
use spin::RwLockReadGuard;

pub enum LoadedFont {
    Bitmap { font: BitmapFont, atlas: Vec<u8> },
    Dynamic(DynamicFace),
}

pub enum BitmapView<'a> {
    Fixed(&'a BitmapFont, &'a [u8]),
    Grown(RwLockReadGuard<'a, Atlas>),
}

impl BitmapView<'_> {
    pub fn font(&self) -> &BitmapFont {
        match self {
            Self::Fixed(font, _) => font,
            Self::Grown(a) => &a.font,
        }
    }

    pub fn atlas(&self) -> &[u8] {
        match self {
            Self::Fixed(_, atlas) => atlas,
            Self::Grown(a) => &a.rgba,
        }
    }
}

impl LoadedFont {
    /// The glyph table and atlas to lay out and draw `text` at `(size, flags)`. An FNTD font rasterises the
    /// missing glyphs first ([`DynamicFace::view`]: do not hold two views of one font at once).
    pub fn bitmap(&self, size: u32, flags: u32, text: &str) -> BitmapView<'_> {
        match self {
            Self::Bitmap { font, atlas } => BitmapView::Fixed(font, atlas),
            Self::Dynamic(d) => BitmapView::Grown(d.view(size, flags, text)),
        }
    }
}

#[derive(Clone)]
pub struct CachedText {
    pub image: Handle<Image>,
    pub offset: Vec2,
    pub size: UVec2,
    pub layout: TextLayout,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct RasterKey {
    font: String,
    size: u32,
    flags: u32,
    color0: [u32; 3],
    color1: [u32; 3],
    text: String,
}

/// An LRU of rasterised texts; an evicted entry drops its handle and the engine frees the image. Two lanes:
/// persistent UI text (labels, orb numbers) and transient one-shot strings (floating damage numbers),
/// so a combat burst of unique numbers cannot evict the HUD's entries.
#[derive(Default)]
struct RasterCache {
    entries: HashMap<RasterKey, (CachedText, u64)>,
    transient: HashMap<RasterKey, (CachedText, u64)>,
    tick: u64,
}

const RASTER_CAP: usize = 1024;
const TRANSIENT_CAP: usize = 256;

/// Text class → (font style record, indent) from `gameengine.dbr` (`GameEngine::GetGameTextStyleName` /
/// `GetGameTextStyleIndent`: the class's key of `gd_sim::items::tooltip::CLASS_KEYS` and its `{key}Indent`).
#[derive(Default)]
struct ClassStyles(HashMap<u8, (Option<Arc<str>>, f32)>);

#[derive(Resource, Default)]
pub struct FontCache {
    fonts: HashMap<String, Option<Arc<LoadedFont>>>,
    styles: HashMap<String, Option<FontStyle>>,
    classes: ClassStyles,
    pub tags: Arc<TagTable>,
    language: String,
    /// Bumped on every [`Self::load_tags`] and player-sex change; the UI rebuild signatures carry it.
    pub generation: u64,
    pub male: bool,
    raster: RasterCache,
}

impl FontCache {
    pub fn load_tags(&mut self, data: &GameData) {
        self.fonts.clear();
        self.styles.clear();
        self.classes.0.clear();
        self.raster = RasterCache::default();
        self.tags = data.tags();
        self.language = data.language();
        self.generation += 1;
        info!("ui: {} text tags ({})", self.tags.tags.len(), self.language);
    }

    /// `text` with its player-sex forms resolved (`[[ms]Sterblicher[fs]Sterbliche]`; the engine's
    /// `LocalizationManager::GenderizeText` on the main player's gender). Borrowed when it has none.
    pub fn resolve<'a>(&self, text: &'a str) -> alloc::borrow::Cow<'a, str> {
        gd_formats::text::gender::genderize(text, self.male)
    }

    pub fn class_style(&mut self, data: &GameData, class: u8) -> (Option<Arc<str>>, f32) {
        self.classes
            .0
            .entry(class)
            .or_insert_with(|| {
                let engine = data.db.get("records/game/gameengine.dbr");
                let key = gd_sim::items::tooltip::CLASS_KEYS.get(class as usize);
                match (engine, key) {
                    (Some(r), Some(key)) => (
                        r.str(key).map(Arc::from),
                        r.f32(&format!("{key}Indent")).unwrap_or(0.0),
                    ),
                    _ => (None, 0.0),
                }
            })
            .clone()
    }

    pub fn rasterize_cached(
        &mut self,
        images: &mut Assets<Image>,
        font: &BitmapFont,
        atlas: &[u8],
        style: &FontStyle,
        size: u32,
        text: &str,
    ) -> Option<CachedText> {
        self.rasterize_lane(images, font, atlas, style, size, text, false)
    }

    /// [`rasterize`] through the transient LRU: one-shot strings (floating damage numbers) whose reuse
    /// is brief; kept apart from the persistent entries so they cannot evict them.
    pub fn rasterize_transient(
        &mut self,
        images: &mut Assets<Image>,
        font: &BitmapFont,
        atlas: &[u8],
        style: &FontStyle,
        size: u32,
        text: &str,
    ) -> Option<CachedText> {
        self.rasterize_lane(images, font, atlas, style, size, text, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn rasterize_lane(
        &mut self,
        images: &mut Assets<Image>,
        font: &BitmapFont,
        atlas: &[u8],
        style: &FontStyle,
        size: u32,
        text: &str,
        transient: bool,
    ) -> Option<CachedText> {
        let key = RasterKey {
            font: gd_formats::vfs::normalize(&style.font),
            size,
            flags: style.flags,
            color0: style.color0.map(f32::to_bits),
            color1: style.color1.map(f32::to_bits),
            text: text.to_owned(),
        };
        self.raster.tick += 1;
        let tick = self.raster.tick;
        let (lane, cap) = if transient {
            (&mut self.raster.transient, TRANSIENT_CAP)
        } else {
            (&mut self.raster.entries, RASTER_CAP)
        };
        if let Some((cached, used)) = lane.get_mut(&key) {
            *used = tick;
            return Some(cached.clone());
        }
        let ti = rasterize(font, atlas, style, size, text)?;
        let cached = CachedText {
            image: images.add(ti.image),
            offset: ti.offset,
            size: ti.size,
            layout: ti.layout,
        };
        if lane.len() >= cap
            && let Some(old) = lane
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
        {
            lane.remove(&old);
        }
        lane.insert(key, (cached.clone(), tick));
        Some(cached)
    }

    pub fn tag<'a>(&'a self, tag: &'a str) -> &'a str {
        self.tags.get(tag).unwrap_or(tag)
    }

    pub fn style(&mut self, data: &GameData, path: &str) -> Option<FontStyle> {
        let key = if path.bytes().any(|b| b.is_ascii_uppercase()) {
            alloc::borrow::Cow::Owned(path.to_ascii_lowercase())
        } else {
            alloc::borrow::Cow::Borrowed(path)
        };
        if let Some(s) = self.styles.get(key.as_ref()) {
            return s.clone();
        }
        let s = data.db.get(path).map(FontStyle::from_record);
        self.styles.insert(key.into_owned(), s.clone());
        s
    }

    pub fn text_width(&mut self, data: &GameData, style_path: &str, s: f32, text: &str) -> f32 {
        let text = self.resolve(text);
        let text = text.as_ref();
        let Some(style) = self.style(data, style_path) else {
            return 0.0;
        };
        let size = style.scaled_size(s);
        match self.font(data, &style.font) {
            Some(f) => {
                let v = f.bitmap(size, style.flags, text);
                bitmap_width(v.font(), size, style.flags, text)
            }
            None => text.chars().count() as f32 * size as f32 * 0.5,
        }
    }

    pub fn font(&mut self, data: &GameData, path: &str) -> Option<Arc<LoadedFont>> {
        let key = gd_formats::vfs::normalized(path);
        if let Some(f) = self.fonts.get(key.as_ref()) {
            return f.clone();
        }
        // The language's own font file first (`fonts/<code>/<basename>`), else the root (English) file.
        let bytes = if let Some(base) = key
            .strip_prefix("fonts/")
            .and_then(|p| p.rsplit('/').next())
            && !self.language.is_empty()
            && self.language != "en"
        {
            let lang_path = format!("fonts/{}/{base}", self.language);
            data.vfs.read(&lang_path).or_else(|_| data.vfs.read(&key))
        } else {
            data.vfs.read(&key)
        };
        let loaded = bytes.and_then(|b| GdFont::parse(&b)).and_then(|f| match f {
            GdFont::Bitmap(font) => {
                let atlas = font.atlas_rgba8()?;
                Ok(Some(LoadedFont::Bitmap { font, atlas }))
            }
            GdFont::Dynamic(d) => Ok(DynamicFace::new(d).map(LoadedFont::Dynamic)),
        });
        let v = match loaded {
            Ok(Some(f)) => Some(Arc::new(f)),
            Ok(None) => {
                warn!("ui font {key}: not a TrueType face");
                None
            }
            Err(e) => {
                warn!("ui font {key}: {e:#}");
                None
            }
        };
        self.fonts.insert(key.into_owned(), v.clone());
        v
    }
}

pub struct TextImage {
    pub image: Image,
    pub offset: Vec2,
    pub size: UVec2,
    pub layout: TextLayout,
}

pub fn rasterize(
    font: &BitmapFont,
    atlas: &[u8],
    style: &FontStyle,
    size: u32,
    text: &str,
) -> Option<TextImage> {
    let layout = layout_text(font, size, style.flags, text, (style.color0, style.color1));
    if layout.quads.is_empty() {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for q in &layout.quads {
        x0 = x0.min(q.x0);
        y0 = y0.min(q.y0);
        x1 = x1.max(q.x1);
        y1 = y1.max(q.y1);
    }
    let (w, h) = (
        (x1 - x0).ceil().max(1.0) as u32,
        (y1 - y0).ceil().max(1.0) as u32,
    );
    let mut px = vec![0f32; (w * h * 4) as usize];
    let (aw, ah) = (font.atlas_width as usize, font.atlas_height as usize);
    let sample = |u: f32, v: f32| -> [f32; 4] {
        let fx = (u * aw as f32 - 0.5).clamp(0.0, (aw - 1) as f32);
        let fy = (v * ah as f32 - 0.5).clamp(0.0, (ah - 1) as f32);
        let (ix, iy) = (fx as usize, fy as usize);
        let (tx, ty) = (fx - ix as f32, fy - iy as f32);
        let (jx, jy) = ((ix + 1).min(aw - 1), (iy + 1).min(ah - 1));
        let at = |x: usize, y: usize| {
            let i = (y * aw + x) * 4;
            [
                atlas[i] as f32,
                atlas[i + 1] as f32,
                atlas[i + 2] as f32,
                atlas[i + 3] as f32,
            ]
        };
        let (a, b, c, d) = (at(ix, iy), at(jx, iy), at(ix, jy), at(jx, jy));
        let mut o = [0f32; 4];
        for k in 0..4 {
            let top = a[k] + (b[k] - a[k]) * tx;
            let bot = c[k] + (d[k] - c[k]) * tx;
            o[k] = (top + (bot - top) * ty) / 255.0;
        }
        o
    };
    for q in &layout.quads {
        let (qw, qh) = (q.x1 - q.x0, q.y1 - q.y0);
        if qw <= 0.0 || qh <= 0.0 {
            continue;
        }
        let (sx, sy) = ((q.x0 - x0) as i32, (q.y0 - y0) as i32);
        for j in 0..qh as i32 {
            let t = (j as f32 + 0.5) / qh;
            let v = q.uv0[1] + (q.uv1[1] - q.uv0[1]) * t;
            let col = [0, 1, 2].map(|k| q.c0[k] + (q.c1[k] - q.c0[k]) * t);
            for i in 0..qw as i32 {
                let u = q.uv0[0] + (q.uv1[0] - q.uv0[0]) * (i as f32 + 0.5) / qw;
                let s = sample(u, v);
                let (dx, dy) = (sx + i, sy + j);
                if dx < 0 || dy < 0 || dx >= w as i32 || dy >= h as i32 {
                    continue;
                }
                let o = ((dy as u32 * w + dx as u32) * 4) as usize;
                let a = s[3];
                let src = [s[0] * col[0], s[1] * col[1], s[2] * col[2]];
                let da = px[o + 3];
                let oa = a + da * (1.0 - a);
                if oa > 0.0 {
                    for k in 0..3 {
                        px[o + k] = (src[k] * a + px[o + k] * da * (1.0 - a)) / oa;
                    }
                }
                px[o + 3] = oa;
            }
        }
    }
    let bytes: Vec<u8> = px
        .iter()
        .map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
        .collect();
    // Gamma-space glyph bytes; the UI pass samples them raw (UNORM).
    let image = Image::new(w, h, TextureFormat::Rgba8Unorm, bytes);
    Some(TextImage {
        image,
        offset: Vec2::new(x0, y0),
        size: UVec2::new(w, h),
        layout,
    })
}

pub fn active_color(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '^'
            && let Some(n) = it.next()
        {
            if n == '^' {
                continue;
            }
            out = if n == '-' {
                String::new()
            } else {
                format!("^{n}")
            };
        }
    }
    out
}

pub fn bitmap_width(font: &gd_formats::fnt::BitmapFont, size: u32, flags: u32, text: &str) -> f32 {
    layout_text(font, size, flags, text, ([1.0; 3], [1.0; 3])).width as f32
}

/// Greedy word wrap of a markup string to `max` px wide by `measure`: words split on spaces, the
/// active colour code carried to each continuation line; CJK text also breaks between CJK
/// characters (PORT, see module doc). Markup escapes (`^X`, `&b`, `^^`, `&&`) never split.
pub fn wrap_by(text: &str, max: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cand = String::new();
    for (word, space) in wrap_units(text) {
        if cur.is_empty() {
            cur.push_str(word);
            continue;
        }
        cand.clear();
        cand.push_str(&cur);
        if space {
            cand.push(' ');
        }
        cand.push_str(word);
        if measure(&cand) > max {
            let carry = active_color(&cur);
            lines.push(core::mem::take(&mut cur));
            cur.push_str(&carry);
            cur.push_str(word);
        } else {
            core::mem::swap(&mut cur, &mut cand);
        }
    }
    lines.push(cur);
    lines
}

fn wrap_units(text: &str) -> impl Iterator<Item = (&str, bool)> {
    text.split(' ')
        .flat_map(|word| {
            CjkUnits {
                word,
                pos: 0,
                done: false,
            }
            .enumerate()
        })
        .map(|(i, unit)| (unit, i == 0))
}

fn cjk_break(c: char) -> bool {
    matches!(c,
        '\u{4E00}'..='\u{9FFF}'
        | '\u{3040}'..='\u{309F}'
        | '\u{30A0}'..='\u{30FF}'
        | '\u{AC00}'..='\u{D7AF}'
        | '\u{3000}'..='\u{303F}'
        | '\u{FF00}'..='\u{FFEF}'
    )
}

/// The markup atom at byte `i` of `word`: its end byte and whether it is a single CJK character.
/// A `^X` colour code or `&b/&i/&s/&&` style escape is one non-CJK atom.
fn wrap_atom(word: &str, i: usize) -> (usize, bool) {
    let mut it = word[i..].chars();
    let c = it.next().unwrap();
    if let Some(n) = it.next() {
        let escape = c == '^' || (c == '&' && matches!(n, 'b' | 'i' | 's' | '&' | 'B' | 'I' | 'S'));
        if escape {
            return (i + c.len_utf8() + n.len_utf8(), false);
        }
    }
    (i + c.len_utf8(), cjk_break(c))
}

struct CjkUnits<'a> {
    word: &'a str,
    pos: usize,
    done: bool,
}

impl<'a> Iterator for CjkUnits<'a> {
    type Item = &'a str;
    fn next(&mut self) -> Option<&'a str> {
        if self.done {
            return None;
        }
        let start = self.pos;
        if start == self.word.len() {
            self.done = true;
            return Some(&self.word[start..]);
        }
        let mut i = start;
        let mut left_cjk = false;
        loop {
            let (end, cjk) = wrap_atom(self.word, i);
            if i > start && (left_cjk || cjk) {
                self.pos = i;
                return Some(&self.word[start..i]);
            }
            left_cjk = cjk;
            i = end;
            if i == self.word.len() {
                self.pos = i;
                self.done = true;
                return Some(&self.word[start..i]);
            }
        }
    }
}
