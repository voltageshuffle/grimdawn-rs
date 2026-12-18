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
use anvil_platform::collections::HashMap;
use anvil_scene::image::TextureFormat;
use gd_formats::fnt::{BitmapFont, Font as GdFont};
use gd_formats::sym::{Sym, SymTable};
use gd_formats::text::TagTable;
use gd_formats::ui::{FontStyle, TextLayout, layout_text, measure_text};
use gd_game_core::data::GameData;

pub enum LoadedFont {
    Bitmap { font: BitmapFont, atlas: Vec<u8> },
    Dynamic(DynamicFace),
}

pub enum BitmapView<'a> {
    Fixed(&'a BitmapFont, &'a [u8]),
    Grown(&'a Atlas),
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
    /// missing glyphs first ([`DynamicFace::view`]).
    pub fn bitmap(&mut self, size: u32, flags: u32, text: &str) -> BitmapView<'_> {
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
    /// The block size only: `quads` is empty (the glyphs are in `image`), so a cache hit copies no glyphs.
    pub layout: TextLayout,
}

/// One rasterised text and what it was keyed by.
struct Slot {
    hash: u64,
    text: String,
    cached: CachedText,
    /// Referenced since the clock hand last passed.
    used: bool,
}

/// A clock cache of rasterised texts, keyed by a hash of (font, size, flags, colours, text); a hit also compares
/// the stored text. An evicted entry drops its handle and the engine frees the image.
#[derive(Default)]
struct Lane {
    slots: Vec<Slot>,
    // Keys are 64-bit hashes, not dense ids: a hash table, not `IdMap`.
    index: HashMap<u64, u32>,
    hand: usize,
}

impl Lane {
    fn get(&mut self, hash: u64, text: &str) -> Option<&CachedText> {
        let &i = self.index.get(&hash)?;
        let slot = &mut self.slots[i as usize];
        (slot.text == text).then(|| {
            slot.used = true;
            &slot.cached
        })
    }

    fn insert(&mut self, hash: u64, text: &str, cached: CachedText, cap: usize) {
        let slot = Slot {
            hash,
            text: text.to_owned(),
            cached,
            used: true,
        };
        if let Some(&i) = self.index.get(&hash) {
            self.slots[i as usize] = slot;
        } else if self.slots.len() < cap {
            self.index.insert(hash, self.slots.len() as u32);
            self.slots.push(slot);
        } else {
            while core::mem::take(&mut self.slots[self.hand].used) {
                self.hand = (self.hand + 1) % cap;
            }
            let old = core::mem::replace(&mut self.slots[self.hand], slot);
            self.index.remove(&old.hash);
            self.index.insert(hash, self.hand as u32);
            self.hand = (self.hand + 1) % cap;
        }
    }
}

/// Two lanes: persistent UI text (labels, orb numbers) and transient one-shot strings (floating damage
/// numbers), so a combat burst of unique numbers cannot evict the HUD's entries.
#[derive(Default)]
struct RasterCache {
    entries: Lane,
    transient: Lane,
}

const RASTER_CAP: usize = 1024;
const TRANSIENT_CAP: usize = 256;

/// Text class → (font style record, indent) from `gameengine.dbr` (`GameEngine::GetGameTextStyleName` /
/// `GetGameTextStyleIndent`: the class's key of `gd_sim::items::tooltip::CLASS_KEYS` and its `{key}Indent`).
#[derive(Default)]
struct ClassStyles(Vec<Option<(Option<&'static str>, f32)>>);

pub struct FontCache {
    /// Font path → its slot in `loaded` (`None`: failed to load).
    fonts: SymTable<Option<u32>>,
    loaded: Vec<LoadedFont>,
    styles: SymTable<Option<FontStyle>>,
    classes: ClassStyles,
    pub tags: &'static TagTable,
    language: &'static str,
    /// Bumped on every [`Self::load_tags`] and player-sex change; the UI rebuild signatures carry it.
    pub generation: u64,
    pub male: bool,
    raster: RasterCache,
}
anvil_ecs::resources!(FontCache);

impl Default for FontCache {
    fn default() -> Self {
        Self {
            fonts: SymTable::new(),
            loaded: Vec::new(),
            styles: SymTable::new(),
            classes: ClassStyles::default(),
            tags: &gd_formats::text::NO_TAGS,
            language: "",
            generation: 0,
            male: false,
            raster: RasterCache::default(),
        }
    }
}

impl FontCache {
    pub fn load_tags(&mut self, data: &GameData) {
        self.fonts.clear();
        self.loaded.clear();
        self.styles.clear();
        self.classes.0.clear();
        self.raster = RasterCache::default();
        self.tags = data.tags();
        self.language = data.language();
        self.generation += 1;
        info!("ui: ", self.tags.len(), " text tags (", self.language, ")");
    }

    /// `text` with its player-sex forms resolved (`[[ms]Sterblicher[fs]Sterbliche]`; the engine's
    /// `LocalizationManager::GenderizeText` on the main player's gender). Borrowed when it has none.
    pub fn resolve<'a>(&self, text: &'a str) -> anvil_platform::borrow::Cow<'a, str> {
        gd_formats::text::gender::genderize(text, self.male)
    }

    pub fn class_style(&mut self, data: &GameData, class: u8) -> (Option<&'static str>, f32) {
        let classes = &mut self.classes.0;
        if classes.len() <= class as usize {
            classes.resize(class as usize + 1, None);
        }
        *classes[class as usize].get_or_insert_with(|| {
            let engine = data.db.get("records/game/gameengine.dbr");
            let key = gd_sim::items::tooltip::CLASS_KEYS.get(class as usize);
            match (engine, key) {
                (Some(r), Some(key)) => (r.str(key), r.f32(&text!(key, "Indent")).unwrap_or(0.0)),
                _ => (None, 0.0),
            }
        })
    }

    pub fn rasterize_cached(
        &mut self,
        images: &mut Assets<Image>,
        font: u32,
        style: &FontStyle,
        size: u32,
        text: &str,
    ) -> Option<CachedText> {
        self.rasterize_lane(images, font, style, size, text, false)
    }

    /// [`rasterize`] through the transient lane: one-shot strings (floating damage numbers) whose reuse
    /// is brief; kept apart from the persistent entries so they cannot evict them.
    pub fn rasterize_transient(
        &mut self,
        images: &mut Assets<Image>,
        font: u32,
        style: &FontStyle,
        size: u32,
        text: &str,
    ) -> Option<CachedText> {
        self.rasterize_lane(images, font, style, size, text, true)
    }

    #[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
    fn rasterize_lane(
        &mut self,
        images: &mut Assets<Image>,
        font: u32,
        style: &FontStyle,
        size: u32,
        text: &str,
        transient: bool,
    ) -> Option<CachedText> {
        use core::hash::{Hash, Hasher};
        let mut h = anvil_platform::collections::hasher();
        style.font.hash(&mut h);
        (
            size,
            style.flags,
            style.color0.map(f32::to_bits),
            style.color1.map(f32::to_bits),
        )
            .hash(&mut h);
        text.hash(&mut h);
        let hash = h.finish();
        let (lane, cap) = if transient {
            (&mut self.raster.transient, TRANSIENT_CAP)
        } else {
            (&mut self.raster.entries, RASTER_CAP)
        };
        if let Some(cached) = lane.get(hash, text) {
            return Some(cached.clone());
        }
        let v = self.loaded[font as usize].bitmap(size, style.flags, text);
        let ti = rasterize(v.font(), v.atlas(), style, size, text)?;
        let cached = CachedText {
            image: images.add(ti.image),
            offset: ti.offset,
            size: ti.size,
            layout: TextLayout {
                quads: Vec::new(),
                width: ti.layout.width,
                height: ti.layout.height,
            },
        };
        lane.insert(hash, text, cached.clone(), cap);
        Some(cached)
    }

    pub fn tag<'a>(&'a self, tag: &'a str) -> &'a str {
        self.tags.get(tag).unwrap_or(tag)
    }

    pub fn style(&mut self, data: &GameData, path: &str) -> Option<FontStyle> {
        let key = Sym::new(path);
        if let Some(s) = self.styles.get(key) {
            return *s;
        }
        let s = data.db.get(path).map(FontStyle::from_record);
        self.styles.insert(key, s);
        s
    }

    pub fn text_width(&mut self, data: &GameData, style_path: &str, s: f32, text: &str) -> f32 {
        let text = self.resolve(text);
        let text = text.as_ref();
        let Some(style) = self.style(data, style_path) else {
            return 0.0;
        };
        let size = style.scaled_size(s);
        match self.font(data, style.font) {
            Some(f) => {
                let v = self.loaded[f as usize].bitmap(size, style.flags, text);
                bitmap_width(v.font(), size, style.flags, text)
            }
            None => text.chars().count() as f32 * size as f32 * 0.5,
        }
    }

    pub fn loaded(&self, font: u32) -> &LoadedFont {
        &self.loaded[font as usize]
    }

    pub fn loaded_mut(&mut self, font: u32) -> &mut LoadedFont {
        &mut self.loaded[font as usize]
    }

    /// The slot of the font file at `path` ([`Self::loaded`]).
    pub fn font(&mut self, data: &GameData, sym: Sym) -> Option<u32> {
        if let Some(f) = self.fonts.get(sym) {
            return *f;
        }
        let key = sym.as_str();
        // The language's own font file first (`fonts/<code>/<basename>`), else the root (English) file.
        let bytes = if let Some(base) = key
            .strip_prefix("fonts/")
            .and_then(|p| p.rsplit('/').next())
            && !self.language.is_empty()
            && self.language != "en"
        {
            let lang_path = format!("fonts/", self.language, "/", base);
            data.vfs.read(&lang_path).or_else(|_| data.vfs.read(key))
        } else {
            data.vfs.read(key)
        };
        let loaded = bytes.and_then(GdFont::parse).and_then(|f| match f {
            GdFont::Bitmap(font) => {
                // `rasterize` samples texels clamped into the atlas: an empty one has none.
                anvil_platform::ensure!(
                    font.atlas_width > 0 && font.atlas_height > 0,
                    "empty atlas"
                );
                let atlas = font.atlas_rgba8()?;
                Ok(Some(LoadedFont::Bitmap { font, atlas }))
            }
            GdFont::Dynamic(d) => Ok(DynamicFace::new(d).map(LoadedFont::Dynamic)),
        });
        let v = match loaded {
            Ok(Some(f)) => {
                self.loaded.push(f);
                Some(self.loaded.len() as u32 - 1)
            }
            Ok(None) => {
                warn!("ui font ", key, ": not a TrueType face");
                None
            }
            Err(e) => {
                warn!("ui font ", key, ": ", e);
                None
            }
        };
        self.fonts.insert(sym, v);
        v
    }
}

pub struct TextImage {
    pub image: Image,
    pub offset: Vec2,
    pub size: UVec2,
    /// Visible pixels (alpha above [`INK_ALPHA`]) in image pixels, `[min, max)`. The quads are atlas cells with
    /// transparent margins, so `size` overstates the drawn text.
    pub ink: [UVec2; 2],
    pub layout: TextLayout,
}

/// Alpha (0-255) above which a pixel counts as ink: drops the faint bilinear fringe of the cell margins.
const INK_ALPHA: u8 = 24;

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
    let (mut ix0, mut iy0, mut ix1, mut iy1) = (w, h, 0, 0);
    for (y, row) in bytes
        .as_chunks::<4>()
        .0
        .chunks_exact(w as usize)
        .enumerate()
    {
        let Some(l) = row.iter().position(|p| p[3] > INK_ALPHA) else {
            continue;
        };
        let r = row.iter().rposition(|p| p[3] > INK_ALPHA).unwrap_or(l);
        ix0 = ix0.min(l as u32);
        iy0 = iy0.min(y as u32);
        ix1 = ix1.max(r as u32 + 1);
        iy1 = y as u32 + 1;
    }
    if ix1 == 0 {
        (ix0, iy0) = (0, 0);
    }
    let (ink0, ink1) = (UVec2::new(ix0, iy0), UVec2::new(ix1, iy1));
    let image = Image::new(w, h, TextureFormat::Rgba8Unorm, bytes);
    Some(TextImage {
        image,
        offset: Vec2::new(x0, y0),
        size: UVec2::new(w, h),
        ink: [ink0, ink1],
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
            out.clear();
            if n != '-' {
                out.push('^');
                out.push(n);
            }
        }
    }
    out
}

pub fn bitmap_width(font: &gd_formats::fnt::BitmapFont, size: u32, flags: u32, text: &str) -> f32 {
    measure_text(font, size, flags, text).0 as f32
}

/// Greedy word wrap of a markup string to `max` px wide by `measure`: words split on spaces, the
/// active colour code carried to each continuation line; CJK text also breaks between CJK
/// characters (PORT, see module doc). Markup escapes (`^X`, `&b`, `^^`, `&&`) never split.
pub fn wrap_by(text: &str, max: f32, mut measure: impl FnMut(&str) -> f32) -> Vec<String> {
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
