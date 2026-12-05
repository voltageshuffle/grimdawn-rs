//! FNTD fonts: a TrueType file rasterised on demand into an FNTX-shaped glyph atlas.
//!
//! `GraphicsFont2` does the same through GDI: `GraphicsFont2::CreateGdiFont` makes a font of pixel
//! height `size` (weight 700 for the bold flag, italic by flag, anti-aliased quality) and
//! `GraphicsFont2::LoadDynamicStyle` reads its text metrics (ascent, height) and kerning pairs into a style of
//! `(size, flags)`. `GraphicsFont2::RasterizeGlyph` draws one character white-on-black at (2, 0) of a
//! scratch bitmap and stores its ink box as an FNTX glyph (`a` = ink left − 2, `width`, `height`, `y_offset` =
//! ink top, `c` = advance − ink right − 1) whose pixels are the grey coverage in RGB with alpha 255 on every
//! inked pixel. The layout and drawing are then those of the FNTX fonts ([`gd_formats::ui::layout_text`]).
//!
//! The FNTD header's five words (after the version) describe an outline effect
//! (`GraphicsFont2::ApplyGlyphOutline`): word 0 turns it on, word 1 is the outline radius (a 4-neighbour dilation
//! of the ink, that many steps), words 2 / 3 shift the glyph's crop box right / down (so a shadow font's outline
//! is thinner on its left / top by that much), word 4 holds the outline colour's three bytes (0 = black).
//! Outline pixels get that colour as a floor of the grey value, alpha 255.
//!
//! PORT: the glyph outlines are filled by our own scanline coverage rasteriser instead of GDI (no hinting),
//! with the advance rounded to whole pixels; synthetic bold smears one pixel right and adds one to the advance,
//! synthetic italic shears by 0.25. Underline / strikeout flags and font linking for characters the face lacks
//! (the layout shows `?` for them) are not done. Kerning comes from the `kern` table only, as GDI's
//! `GetKerningPairsW`.
use crate::prelude::*;
use anvil_platform::collections::HashSet;
use gd_formats::fnt::{AtlasFormat, BitmapFont, DynamicFont, Glyph, Style};
use owned_ttf_parser::{AsFaceRef, Face, GlyphId, OutlineBuilder, OwnedFace};
use spin::{RwLock, RwLockReadGuard};

const ATLAS_W: u32 = 1024;
const START_H: u32 = 256;
const MAX_H: u32 = 8192;

struct Effect {
    on: bool,
    radius: i32,
    dx: i32,
    dy: i32,
    floor: [u8; 3],
}

pub struct Atlas {
    pub font: BitmapFont,
    pub rgba: Vec<u8>,
    shelf: (u32, u32, u32),
    missing: HashSet<(usize, u16)>,
    pairs: HashSet<(usize, u16, u16)>,
}

pub struct DynamicFace {
    face: OwnedFace,
    fx: Effect,
    atlas: RwLock<Atlas>,
}

struct Made {
    glyph: Glyph,
    w: usize,
    h: usize,
    rgba: Vec<u8>,
}

impl DynamicFace {
    pub fn new(d: DynamicFont) -> Option<Self> {
        let face = OwnedFace::from_vec(d.font_file, 0).ok()?;
        let [on, radius, dx, dy, floor] = d.header;
        let b = floor.to_le_bytes();
        let fx = Effect {
            on: on != 0,
            radius: radius.min(8) as i32,
            dx: dx as i32,
            dy: dy as i32,
            floor: [b[0], b[1], b[2]],
        };
        let font = BitmapFont {
            atlas_width: ATLAS_W,
            atlas_height: START_H,
            atlas_format_code: 0,
            atlas_format: AtlasFormat::Raw(0),
            atlas_size_field: 0,
            styles: Vec::new(),
            atlas: Vec::new(),
        };
        Some(Self {
            face,
            fx,
            atlas: RwLock::new(Atlas {
                font,
                rgba: vec![0; (ATLAS_W * START_H * 4) as usize],
                shelf: (0, 0, 0),
                missing: HashSet::default(),
                pairs: HashSet::default(),
            }),
        })
    }

    /// The atlas with the `(size, flags)` style holding every character of `text` (and `?`, the layout's
    /// fallback) and the kerning of its neighbouring pairs. Never call this while holding another guard of the
    /// same font: a missing glyph takes the write lock.
    pub fn view(&self, size: u32, flags: u32, text: &str) -> RwLockReadGuard<'_, Atlas> {
        {
            let a = self.atlas.read();
            if a.has_all(size, flags, text) {
                return a;
            }
        }
        {
            let mut a = self.atlas.write();
            a.add(self.face.as_face_ref(), &self.fx, size, flags, text);
        }
        self.atlas.read()
    }
}

impl Atlas {
    fn has_all(&self, size: u32, flags: u32, text: &str) -> bool {
        let Some(si) = self
            .font
            .styles
            .iter()
            .position(|s| s.size == size && s.flags == flags)
        else {
            return false;
        };
        let st = &self.font.styles[si];
        let has = |c: char| {
            let code = c as u32;
            code > 0xffff
                || st.glyph(code as u16).is_some()
                || self.missing.contains(&(si, code as u16))
        };
        has('?') && text.chars().filter(|c| !c.is_control()).all(has)
    }

    fn add(&mut self, face: &Face<'_>, fx: &Effect, size: u32, flags: u32, text: &str) {
        let upm = face.units_per_em().max(1) as f32;
        let scale = size as f32 / upm;
        let si = match self
            .font
            .styles
            .iter()
            .position(|s| s.size == size && s.flags == flags)
        {
            Some(i) => i,
            None => {
                // `tmAscent` / `tmHeight`: the Windows metrics when the face has them.
                let (a, d) = face.tables().os2.as_ref().map_or_else(
                    || (face.ascender(), -face.descender()),
                    |t| (t.windows_ascender(), -t.windows_descender()),
                );
                let asc = (a as f32 * scale).round() as i32;
                let desc = (d as f32 * scale).round() as i32;
                self.font.styles.push(Style {
                    size,
                    flags,
                    ascent: asc.max(0) as u32,
                    line_height: (asc + desc).max(1) as u32,
                    extra: 0,
                    glyphs: Vec::new(),
                    kerning: Vec::new(),
                });
                self.font.styles.len() - 1
            }
        };
        let asc = self.font.styles[si].ascent as i32;
        let mut prev: Option<char> = None;
        for c in core::iter::once('?').chain(text.chars()) {
            if c.is_control() || c as u32 > 0xffff {
                prev = None;
                continue;
            }
            let code = c as u16;
            if self.font.styles[si].glyph(code).is_none() && !self.missing.contains(&(si, code)) {
                match make_glyph(face, fx, size, flags, c, asc) {
                    Some(mut m) => {
                        if m.w > 0 && m.h > 0 {
                            if let Some((x, y)) = self.pack(m.w as u32, m.h as u32) {
                                self.blit(x, y, &m);
                                let (aw, ah) = (ATLAS_W as f32, self.font.atlas_height as f32);
                                m.glyph.uv0 = [x as f32 / aw, y as f32 / ah];
                                m.glyph.uv1 =
                                    [(x + m.w as u32) as f32 / aw, (y + m.h as u32) as f32 / ah];
                            } else {
                                // The atlas is full: an empty glyph keeps the advance.
                                m.glyph.width = 0;
                                m.glyph.height = 0;
                            }
                        }
                        let st = &mut self.font.styles[si];
                        let at = st.glyphs.partition_point(|g| g.code < code);
                        st.glyphs.insert(at, m.glyph);
                    }
                    None => {
                        self.missing.insert((si, code));
                    }
                }
            }
            if let Some(p) = prev
                && self.pairs.insert((si, p as u16, code))
            {
                let k = kerning(face, p, c, scale);
                if k != 0 {
                    let st = &mut self.font.styles[si];
                    let key = (p as u16, code);
                    let at = st.kerning.partition_point(|e| (e.0, e.1) < key);
                    st.kerning.insert(at, (key.0, key.1, k));
                }
            }
            prev = Some(c);
        }
    }

    fn pack(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        if w > ATLAS_W {
            return None;
        }
        let (mut x, mut y, mut row) = self.shelf;
        if x + w > ATLAS_W {
            y += row + 1;
            x = 0;
            row = 0;
        }
        let old_h = self.font.atlas_height;
        let mut new_h = old_h;
        while y + h > new_h {
            new_h *= 2;
        }
        if new_h > MAX_H {
            return None;
        }
        if new_h != old_h {
            self.rgba.resize((ATLAS_W * new_h * 4) as usize, 0);
            self.font.atlas_height = new_h;
            let k = old_h as f32 / new_h as f32;
            for st in &mut self.font.styles {
                for g in &mut st.glyphs {
                    g.uv0[1] *= k;
                    g.uv1[1] *= k;
                }
            }
        }
        self.shelf = (x + w + 1, y, row.max(h));
        Some((x, y))
    }

    fn blit(&mut self, x: u32, y: u32, m: &Made) {
        for j in 0..m.h {
            let dst = (((y as usize + j) * ATLAS_W as usize) + x as usize) * 4;
            self.rgba[dst..dst + m.w * 4].copy_from_slice(&m.rgba[j * m.w * 4..(j + 1) * m.w * 4]);
        }
    }
}

fn kerning(face: &Face<'_>, a: char, b: char, scale: f32) -> i32 {
    let (Some(kern), Some(ga), Some(gb)) =
        (face.tables().kern, face.glyph_index(a), face.glyph_index(b))
    else {
        return 0;
    };
    let units: i32 = kern
        .subtables
        .into_iter()
        .filter(|s| s.horizontal && !s.has_state_machine)
        .filter_map(|s| s.glyphs_kerning(ga, gb))
        .map(i32::from)
        .sum();
    (units as f32 * scale).round() as i32
}

/// The coverage accumulation buffer (signed areas, as in font-rs): each edge adds the area it covers to its
/// pixel and the one to the right; a running sum along a row is the coverage.
struct Raster {
    w: usize,
    h: usize,
    stride: usize,
    a: Vec<f32>,
    scale: f32,
    shear: f32,
    ox: f32,
    oy: f32,
    start: (f32, f32),
    last: (f32, f32),
}

impl Raster {
    fn pt(&self, x: f32, y: f32) -> (f32, f32) {
        (
            ((x + self.shear * y) * self.scale - self.ox).clamp(0.0, self.w as f32 - 0.001),
            (self.oy - y * self.scale).clamp(0.0, self.h as f32),
        )
    }

    fn line(&mut self, p0: (f32, f32), p1: (f32, f32)) {
        if p0.1 == p1.1 {
            return;
        }
        let (dir, p0, p1) = if p0.1 < p1.1 {
            (1.0, p0, p1)
        } else {
            (-1.0, p1, p0)
        };
        let dxdy = (p1.0 - p0.0) / (p1.1 - p0.1);
        let mut x = p0.0;
        let y0 = p0.1 as usize;
        let w = self.stride;
        for y in y0..self.h.min(p1.1.ceil() as usize) {
            let ls = y * w;
            let dy = ((y + 1) as f32).min(p1.1) - (y as f32).max(p0.1);
            let xn = x + dxdy * dy;
            let d = dy * dir;
            let (x0, x1) = if x < xn { (x, xn) } else { (xn, x) };
            let x0f = x0.floor();
            let x0i = x0f as usize;
            let x1c = x1.ceil();
            let x1i = x1c as usize;
            if x1i <= x0i + 1 {
                let xmf = 0.5 * (x + xn) - x0f;
                self.a[ls + x0i] += d - d * xmf;
                self.a[ls + x0i + 1] += d * xmf;
            } else {
                let s = 1.0 / (x1 - x0);
                let x0fr = x0 - x0f;
                let a0 = 0.5 * s * (1.0 - x0fr) * (1.0 - x0fr);
                let x1fr = x1 - x1c + 1.0;
                let am = 0.5 * s * x1fr * x1fr;
                self.a[ls + x0i] += d * a0;
                if x1i == x0i + 2 {
                    self.a[ls + x0i + 1] += d * (1.0 - a0 - am);
                } else {
                    let a1 = s * (1.5 - x0fr);
                    self.a[ls + x0i + 1] += d * (a1 - a0);
                    for xi in x0i + 2..x1i - 1 {
                        self.a[ls + xi] += d * s;
                    }
                    let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                    self.a[ls + x1i - 1] += d * (1.0 - a2 - am);
                }
                self.a[ls + x1i] += d * am;
            }
            x = xn;
        }
    }

    fn to(&mut self, p: (f32, f32)) {
        let from = self.last;
        self.line(from, p);
        self.last = p;
    }

    fn coverage(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.w * self.h];
        for y in 0..self.h {
            let mut acc = 0.0f32;
            for x in 0..self.w {
                acc += self.a[y * self.stride + x];
                out[y * self.w + x] = (acc.abs().min(1.0) * 255.0 + 0.5) as u8;
            }
        }
        out
    }
}

impl OutlineBuilder for Raster {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.pt(x, y);
        self.start = p;
        self.last = p;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.pt(x, y);
        self.to(p);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (p0, p1, p2) = (self.last, self.pt(x1, y1), self.pt(x, y));
        let n = curve_steps(&[p0, p1, p2]);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            self.to((
                u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
                u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1,
            ));
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (p0, p1, p2, p3) = (self.last, self.pt(x1, y1), self.pt(x2, y2), self.pt(x, y));
        let n = curve_steps(&[p0, p1, p2, p3]);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            self.to((
                u * u * u * p0.0
                    + 3.0 * u * u * t * p1.0
                    + 3.0 * u * t * t * p2.0
                    + t * t * t * p3.0,
                u * u * u * p0.1
                    + 3.0 * u * u * t * p1.1
                    + 3.0 * u * t * t * p2.1
                    + t * t * t * p3.1,
            ));
        }
    }
    fn close(&mut self) {
        let s = self.start;
        self.to(s);
    }
}

fn curve_steps(p: &[(f32, f32)]) -> usize {
    let len: f32 = p
        .windows(2)
        .map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt())
        .sum();
    ((len / 2.0).ceil() as usize).clamp(2, 16)
}

fn make_glyph(
    face: &Face<'_>,
    fx: &Effect,
    size: u32,
    flags: u32,
    c: char,
    asc: i32,
) -> Option<Made> {
    let gid: GlyphId = face.glyph_index(c)?;
    let scale = size as f32 / face.units_per_em().max(1) as f32;
    let (bold, shear) = (flags & 1 != 0, if flags & 2 != 0 { 0.25 } else { 0.0 });
    let adv =
        (face.glyph_hor_advance(gid).unwrap_or(0) as f32 * scale).round() as i32 + bold as i32;
    let blank = |adv: i32| Made {
        glyph: Glyph {
            code: c as u16,
            a: 0,
            c: adv as i16,
            width: 0,
            height: 0,
            y_offset: 0,
            uv0: [0.0; 2],
            uv1: [0.0; 2],
        },
        w: 0,
        h: 0,
        rgba: Vec::new(),
    };
    let Some(bb) = face.glyph_bounding_box(gid) else {
        return Some(blank(adv));
    };
    let (x_min, x_max, y_min, y_max) = (
        bb.x_min as f32,
        bb.x_max as f32,
        bb.y_min as f32,
        bb.y_max as f32,
    );
    let sx = |x: f32, y: f32| (x + shear * y) * scale;
    let xs = [
        sx(x_min, y_min),
        sx(x_min, y_max),
        sx(x_max, y_min),
        sx(x_max, y_max),
    ];
    let xmin = xs.iter().copied().fold(f32::MAX, f32::min);
    let xmax = xs.iter().copied().fold(f32::MIN, f32::max);
    let top = asc as f32 - y_max * scale;
    let bottom = asc as f32 - y_min * scale;
    let m = fx.radius.max(0) + 3;
    let tx0 = xmin.floor() as i32 - m;
    let ty0 = top.floor() as i32 - m;
    let w = (xmax.ceil() as i32 + 1 + m - tx0).max(1) as usize;
    let h = (bottom.ceil() as i32 + m - ty0).max(1) as usize;
    if w > size as usize * 4 + 64 || h > size as usize * 4 + 64 {
        return Some(blank(adv));
    }
    let mut r = Raster {
        w,
        h,
        stride: w + 2,
        a: vec![0.0; (w + 2) * h + 2],
        scale,
        shear,
        ox: tx0 as f32,
        oy: asc as f32 - ty0 as f32,
        start: (0.0, 0.0),
        last: (0.0, 0.0),
    };
    if face.outline_glyph(gid, &mut r).is_none() {
        return Some(blank(adv));
    }
    let mut cov = r.coverage();
    if bold {
        for row in cov.chunks_mut(w) {
            for x in (1..w).rev() {
                row[x] = row[x].max(row[x - 1]);
            }
        }
    }
    let (mut il, mut it, mut ir, mut ib) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..h {
        for x in 0..w {
            if cov[y * w + x] > 0 {
                (il, it, ir, ib) = (il.min(x), it.min(y), ir.max(x), ib.max(y));
            }
        }
    }
    if il == usize::MAX {
        return Some(blank(adv));
    }
    let mut mask: Vec<bool> = cov.iter().map(|&v| v > 0).collect();
    let (mut left, mut tp, mut right, mut bot) = (il as i32, it as i32, ir as i32, ib as i32);
    if fx.on {
        for _ in 0..fx.radius.max(0) {
            let prev = mask.clone();
            for y in 0..h {
                for x in 0..w {
                    if !prev[y * w + x]
                        && ((x > 0 && prev[y * w + x - 1])
                            || (y > 0 && prev[(y - 1) * w + x])
                            || (x + 1 < w && prev[y * w + x + 1])
                            || (y + 1 < h && prev[(y + 1) * w + x]))
                    {
                        mask[y * w + x] = true;
                    }
                }
            }
        }
        // The crop box: shifted by the effect's offset, never left of the scratch bitmap's column 0
        // (the pen starts at x = 2) or above its row 0.
        left = (left + fx.dx - fx.radius).max(-2 - tx0).max(0);
        tp = (tp + fx.dy - fx.radius).max(-ty0).max(0);
        right = (right + fx.radius + fx.dx).min(w as i32 - 1);
        bot = (bot + fx.radius + fx.dy).min(h as i32 - 1);
        if left > right || tp > bot {
            return Some(blank(adv));
        }
    }
    let (bw, bh) = ((right - left + 1) as usize, (bot - tp + 1) as usize);
    let mut rgba = vec![0u8; bw * bh * 4];
    for j in 0..bh {
        for i in 0..bw {
            let at = (tp as usize + j) * w + left as usize + i;
            if !mask[at] {
                continue;
            }
            let v = cov[at];
            let o = (j * bw + i) * 4;
            for k in 0..3 {
                rgba[o + k] = if fx.on { v.max(fx.floor[k]) } else { v };
            }
            rgba[o + 3] = 255;
        }
    }
    Some(Made {
        glyph: Glyph {
            code: c as u16,
            a: (tx0 + left) as i16,
            c: (adv - (tx0 + right + 1)) as i16,
            width: bw as i16,
            height: bh as i16,
            y_offset: (ty0 + tp) as i16,
            uv0: [0.0; 2],
            uv1: [0.0; 2],
        },
        w: bw,
        h: bh,
        rgba,
    })
}
