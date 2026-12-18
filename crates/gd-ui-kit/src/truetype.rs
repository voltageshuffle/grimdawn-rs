//! A minimal OpenType reader for the FNTD fonts: metrics, `cmap`, `hmtx`, `kern` and glyph outlines.
//!
//! Written from the OpenType / TrueType specifications and Adobe's Type 2 charstring and CFF technical notes.
//! It reads exactly what the fonts the game ships need and fails closed (`None` from [`Font::parse`], or a
//! glyph that yields no outline) on everything else:
//!
//! - **Container**: a plain sfnt (`0x00010000`, `true`, `OTTO`) or a TrueType collection (face 0).
//! - **Metrics**: `head` (units per em, `loca` format), `hhea`, `maxp`, `OS/2` (`winAscent` / `winDescent`, with
//!   the `hhea` ascender / descender when the table is missing or too short), `hmtx` (a glyph past the long
//!   metrics repeats the last advance).
//! - **`cmap`**: one format 4 subtable, searched in place by binary search over the segments (platform 3 / 1
//!   first, then platform 0). Only the BMP is mapped (the dynamic fonts draw nothing above U+FFFF); a
//!   character mapping to glyph 0 or past `maxp.numGlyphs` is absent. Format 12 / 14 / 0 / 6 are not read.
//!   Glyphs are looked up once per style and character, so no per-face table is built.
//! - **`kern`**: version 0 tables, the horizontal format 0 subtables, searched in place by binary search over
//!   their sorted pair records; the values of all such subtables add up. Formats 1 / 2 / 3, Apple `kern` v1
//!   and GPOS kerning are not read, as GDI's `GetKerningPairsW` does not read them either.
//! - **Bounds** are those of the outline's points, as the glyph decodes (see [`Font::bbox`]).
//! - **Outlines** stream straight into a [`Sink`] (no point or command buffer): `glyf` (simple and composite
//!   glyphs, components with scale / x-y-scale / 2×2 transforms and x-y offsets; point-matching components
//!   and `SCALED_COMPONENT_OFFSET` semantics are not supported: the former fails the glyph, the latter is
//!   read as an unscaled offset; composite depth is capped at 6) or `CFF ` (name-keyed fonts: Type 2
//!   charstrings with local / global subroutines, hint operators skipped, all line / curve / flex operators;
//!   CID-keyed fonts, `seac`-style `endchar` and the arithmetic operators fail the glyph, the font matrix is
//!   taken as 1 / units-per-em). Quadratic contours are decoded with their implied on-curve midpoints, one
//!   closed contour at a time, starting wherever the data makes it cheapest (the same closed path as any
//!   other start point).
//!
//! The caller passes the font-unit → output transform `[a, b, c, d, e, f]` (`x' = a·x + c·y + e`,
//! `y' = b·x + d·y + f`); composite components compose onto it, so the sink receives final coordinates.
//! Everything the file offers is validated once in [`Font::parse`]; per-glyph data is read with checked
//! cursors and a malformed glyph yields no outline rather than a panic.
use anvil_platform::vec::Vec;

/// A path receiver: absolute coordinates, `close` ends a contour (an implicit line back to its start).
pub trait Sink {
    fn move_to(&mut self, x: f32, y: f32);
    fn line_to(&mut self, x: f32, y: f32);
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32);
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32);
    fn close(&mut self);
}

const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

#[inline(always)]
fn xf_pt(m: &[f32; 6], x: f32, y: f32) -> [f32; 2] {
    [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]
}

/// `outer ∘ inner`: `inner` is applied first.
fn xf_compose(o: &[f32; 6], i: &[f32; 6]) -> [f32; 6] {
    [
        o[0] * i[0] + o[2] * i[1],
        o[1] * i[0] + o[3] * i[1],
        o[0] * i[2] + o[2] * i[3],
        o[1] * i[2] + o[3] * i[3],
        o[0] * i[4] + o[2] * i[5] + o[4],
        o[1] * i[4] + o[3] * i[5] + o[5],
    ]
}

/// `⌊v⌋` for the small values of font units.
#[inline(always)]
fn floor(v: f32) -> i32 {
    let i = v as i32;
    i - (v < i as f32) as i32
}

#[inline(always)]
fn be16(d: &[u8], p: usize) -> u16 {
    u16::from_be_bytes([d[p], d[p + 1]])
}

#[inline(always)]
fn be32(d: &[u8], p: usize) -> u32 {
    u32::from_be_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]])
}

/// A bounds-checked forward reader over one glyph's or charstring's bytes.
struct Cur<'a> {
    d: &'a [u8],
    p: usize,
}

impl Cur<'_> {
    #[inline]
    fn u8(&mut self) -> Option<u8> {
        let v = *self.d.get(self.p)?;
        self.p += 1;
        Some(v)
    }
    #[inline]
    fn u16(&mut self) -> Option<u16> {
        let s = self.d.get(self.p..self.p + 2)?;
        self.p += 2;
        Some(u16::from_be_bytes([s[0], s[1]]))
    }
    #[inline]
    fn i16(&mut self) -> Option<i16> {
        self.u16().map(|v| v as i16)
    }
    /// An F2DOT14 value.
    #[inline]
    fn f2dot14(&mut self) -> Option<f32> {
        self.i16().map(|v| v as f32 * (1.0 / 16384.0))
    }
}

/// One `kern` format 0 subtable: `n` sorted 6-byte records (left u16, right u16, value i16) at `at`.
struct KernPairs {
    at: u32,
    n: u32,
}

/// A CFF INDEX: `count` items whose `off_size`-byte offsets start at `offs`; item data is 1-based from `base`.
#[derive(Clone, Copy, Default)]
struct Index {
    count: u32,
    off_size: u32,
    offs: u32,
    base: u32,
}

impl Index {
    /// Reads and validates the INDEX at `at`; returns it and the position after it.
    fn parse(d: &[u8], at: usize) -> Option<(Self, usize)> {
        let count = u16::from_be_bytes([*d.get(at)?, *d.get(at + 1)?]) as u32;
        if count == 0 {
            return Some((Self::default(), at + 2));
        }
        let off_size = *d.get(at + 2)? as u32;
        if !(1..=4).contains(&off_size) {
            return None;
        }
        let offs = at + 3;
        let base = offs + (count as usize + 1) * off_size as usize;
        let idx = Self {
            count,
            off_size,
            offs: offs as u32,
            base: base as u32 - 1,
        };
        let mut prev = 1;
        for i in 0..=count {
            let o = idx.off(d.get(..base)?, i);
            if o < prev {
                return None;
            }
            prev = o;
        }
        let end = idx.base as usize + prev as usize;
        if end > d.len() {
            return None;
        }
        Some((idx, end))
    }

    #[inline]
    fn off(&self, d: &[u8], i: u32) -> u32 {
        let p = self.offs as usize + i as usize * self.off_size as usize;
        d[p..p + self.off_size as usize]
            .iter()
            .fold(0, |a, &b| a << 8 | b as u32)
    }

    /// Item `i` (< count, validated by [`Self::parse`]).
    #[inline]
    fn get<'a>(&self, d: &'a [u8], i: u32) -> Option<&'a [u8]> {
        if i >= self.count {
            return None;
        }
        let (a, b) = (self.off(d, i), self.off(d, i + 1));
        d.get((self.base + a) as usize..(self.base + b) as usize)
    }

    /// The bias added to a subroutine operand.
    fn bias(&self) -> i32 {
        match self.count {
            0..1240 => 107,
            1240..33900 => 1131,
            _ => 32768,
        }
    }
}

struct Cff {
    chars: Index,
    gsubrs: Index,
    subrs: Index,
}

enum Outlines {
    Glyf {
        glyf: u32,
        glyf_len: u32,
        loca: u32,
        long_loca: bool,
    },
    Cff(Cff),
}

/// A parsed font: the file bytes and the offsets of everything the lookups touch.
pub struct Font {
    data: Vec<u8>,
    upem: u16,
    num_glyphs: u32,
    ascent: i32,
    descent: i32,
    cmap: u32,
    seg_count: u32,
    hmtx: u32,
    num_hm: u32,
    outlines: Outlines,
    kern: Vec<KernPairs>,
}

impl Font {
    /// Takes ownership of the font file; `None` if it is not a face this reader supports.
    pub fn parse(data: Vec<u8>) -> Option<Self> {
        let d = &data[..];
        let base = match d.get(..4)? {
            b"ttcf" => {
                if d.len() < 16 || be32(d, 8) == 0 {
                    return None;
                }
                be32(d, 12) as usize
            }
            _ => 0,
        };
        let outline_cff = match d.get(base..base + 4)? {
            [0, 1, 0, 0] | b"true" => false,
            b"OTTO" => true,
            _ => return None,
        };
        let ntab = u16::from_be_bytes(d.get(base + 4..base + 6)?.try_into().ok()?) as usize;
        let dir = d.get(base + 12..base + 12 + 16 * ntab)?;
        let table = |tag: &[u8; 4]| -> Option<(usize, usize)> {
            let r = dir.as_chunks::<16>().0.iter().find(|r| r[..4] == tag[..])?;
            let (o, l) = (be32(r, 8) as usize, be32(r, 12) as usize);
            (o.checked_add(l)? <= d.len()).then_some((o, l))
        };
        let (head, hl) = table(b"head")?;
        let (hhea, hhl) = table(b"hhea")?;
        let (maxp, ml) = table(b"maxp")?;
        if hl < 54 || hhl < 36 || ml < 6 {
            return None;
        }
        let upem = be16(d, head + 18);
        if upem == 0 {
            return None;
        }
        let long_loca = be16(d, head + 50) != 0;
        let mut num_glyphs = be16(d, maxp + 4) as u32;
        let (mut ascent, mut descent) = (
            be16(d, hhea + 4) as i16 as i32,
            -(be16(d, hhea + 6) as i16 as i32),
        );
        if let Some((o, l)) = table(b"OS/2")
            && l >= 78
        {
            ascent = be16(d, o + 74) as i32;
            descent = be16(d, o + 76) as i32;
        }

        let (hmtx, hml) = table(b"hmtx")?;
        let num_hm = be16(d, hhea + 34) as u32;
        if num_hm == 0 || num_hm > num_glyphs || hml < num_hm as usize * 4 {
            return None;
        }

        let outlines = if outline_cff {
            let (o, l) = table(b"CFF ")?;
            let cff = parse_cff(&d[..o + l], o)?;
            num_glyphs = num_glyphs.min(cff.chars.count);
            Outlines::Cff(cff)
        } else {
            let (glyf, glyf_len) = table(b"glyf")?;
            let (loca, loca_len) = table(b"loca")?;
            let w = if long_loca { 4 } else { 2 };
            if loca_len < (num_glyphs as usize + 1) * w {
                return None;
            }
            Outlines::Glyf {
                glyf: glyf as u32,
                glyf_len: glyf_len as u32,
                loca: loca as u32,
                long_loca,
            }
        };

        let (cmap, seg_count) = {
            let (o, l) = table(b"cmap")?;
            find_cmap4(&d[..o + l], o)?
        };

        let mut kern = Vec::new();
        if let Some((o, l)) = table(b"kern")
            && l >= 4
            && be16(d, o) == 0
        {
            let end = o + l;
            let mut q = o + 4;
            for _ in 0..be16(d, o + 2) {
                if q + 14 > end {
                    break;
                }
                let (len, cov) = (be16(d, q + 2) as usize, be16(d, q + 4));
                let n = be16(d, q + 6) as usize;
                if cov & 1 != 0 && cov >> 8 == 0 && q + 14 + n * 6 <= end {
                    kern.push(KernPairs {
                        at: (q + 14) as u32,
                        n: n as u32,
                    });
                }
                if len == 0 {
                    break;
                }
                q += len;
            }
        }

        Some(Self {
            data,
            upem,
            num_glyphs,
            ascent,
            descent,
            cmap,
            seg_count,
            hmtx: hmtx as u32,
            num_hm,
            outlines,
            kern,
        })
    }

    #[inline]
    pub fn units_per_em(&self) -> u16 {
        self.upem
    }

    /// The Windows ascent and descent (both positive, font units).
    #[inline]
    pub fn win_metrics(&self) -> (i32, i32) {
        (self.ascent, self.descent)
    }

    /// The glyph of a BMP character; `None` when the font does not map it.
    pub fn glyph(&self, c: u16) -> Option<u16> {
        let d = &self.data[..];
        let seg = self.seg_count as usize;
        let at = self.cmap as usize;
        // Segment arrays: endCode at +14, startCode at +16 + 2·seg, idDelta after it, idRangeOffset after that.
        let end_code = at + 14;
        let (mut lo, mut hi) = (0, seg);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if be16(d, end_code + 2 * mid) < c {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == seg {
            return None;
        }
        let start = be16(d, end_code + 2 + 2 * seg + 2 * lo);
        if c < start {
            return None;
        }
        let delta = be16(d, end_code + 2 + 4 * seg + 2 * lo);
        let ro_at = end_code + 2 + 6 * seg + 2 * lo;
        let ro = be16(d, ro_at) as usize;
        let g = if ro == 0 {
            c
        } else {
            let p = ro_at + ro + 2 * (c - start) as usize;
            if p + 2 > d.len() {
                return None;
            }
            // A zero entry of the glyph array is "no glyph", whatever the delta.
            match be16(d, p) {
                0 => return None,
                g => g,
            }
        };
        let gid = g.wrapping_add(delta);
        (gid != 0 && (gid as u32) < self.num_glyphs).then_some(gid)
    }

    /// The horizontal advance in font units (`gid` from [`Self::glyph`]).
    #[inline]
    pub fn advance(&self, gid: u16) -> u16 {
        let i = (gid as u32).min(self.num_hm - 1) as usize;
        be16(&self.data, self.hmtx as usize + 4 * i)
    }

    /// The summed `kern` adjustment of the pair, in font units.
    pub fn kerning(&self, left: u16, right: u16) -> i32 {
        let key = (left as u32) << 16 | right as u32;
        let mut sum = 0;
        for t in &self.kern {
            let (mut lo, mut hi) = (0, t.n as usize);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let p = t.at as usize + mid * 6;
                let k = be32(&self.data, p);
                if k < key {
                    lo = mid + 1;
                } else if k > key {
                    hi = mid;
                } else {
                    sum += be16(&self.data, p + 4) as i16 as i32;
                    break;
                }
            }
        }
        sum
    }

    /// The bounds `[x_min, y_min, x_max, y_max]` of the glyph's points (control points included, rounded
    /// outwards) in font units; `None` for a glyph without outline. The `glyf` header box is not used: it may
    /// be tighter than the points (fonts here have headers up to 16 units inside them) and the caller sizes a
    /// bitmap from the result.
    pub fn bbox(&self, gid: u16) -> Option<[i32; 4]> {
        let mut b = Bounds {
            min: [f32::MAX; 2],
            max: [f32::MIN; 2],
        };
        if !self.outline(gid, &IDENTITY, &mut b) || b.min[0] > b.max[0] {
            return None;
        }
        Some([
            floor(b.min[0]),
            floor(b.min[1]),
            -floor(-b.max[0]),
            -floor(-b.max[1]),
        ])
    }

    /// Streams the outline of `gid` through `xf` into `sink`. `false` for a glyph that is empty or that this
    /// reader cannot decode (the sink may already hold a partial path then).
    pub fn outline<S: Sink>(&self, gid: u16, xf: &[f32; 6], sink: &mut S) -> bool {
        if gid as u32 >= self.num_glyphs {
            return false;
        }
        match &self.outlines {
            Outlines::Glyf { .. } => self.glyf_into(gid, xf, 0, sink).is_some(),
            Outlines::Cff(c) => self.cff_into(c, gid, xf, sink).is_some(),
        }
    }

    /// The glyph's bytes in `glyf`; `None` when empty.
    fn glyf_data(&self, gid: u16) -> Option<&[u8]> {
        let Outlines::Glyf {
            glyf,
            glyf_len,
            loca,
            long_loca,
        } = self.outlines
        else {
            return None;
        };
        if gid as u32 >= self.num_glyphs {
            return None;
        }
        let d = &self.data[..];
        let l = loca as usize;
        let (a, b) = if long_loca {
            (
                be32(d, l + 4 * gid as usize),
                be32(d, l + 4 * gid as usize + 4),
            )
        } else {
            (
                be16(d, l + 2 * gid as usize) as u32 * 2,
                be16(d, l + 2 * gid as usize + 2) as u32 * 2,
            )
        };
        if a >= b || b > glyf_len {
            return None;
        }
        d.get((glyf + a) as usize..(glyf + b) as usize)
    }

    fn glyf_into<S: Sink>(&self, gid: u16, xf: &[f32; 6], depth: u32, sink: &mut S) -> Option<()> {
        let g = self.glyf_data(gid)?;
        if g.len() < 10 {
            return None;
        }
        let nc = be16(g, 0) as i16;
        if nc >= 0 {
            return simple_glyph(g, nc as usize, xf, sink);
        }
        if depth >= 6 {
            return None;
        }
        let mut c = Cur { d: g, p: 10 };
        loop {
            let flags = c.u16()?;
            let comp = c.u16()?;
            let (dx, dy) = if flags & 1 != 0 {
                (c.i16()? as f32, c.i16()? as f32)
            } else {
                (c.u8()? as i8 as f32, c.u8()? as i8 as f32)
            };
            // ARGS_ARE_XY_VALUES: point-matching components are not supported.
            if flags & 2 == 0 {
                return None;
            }
            let mut m = [1.0, 0.0, 0.0, 1.0, dx, dy];
            if flags & 0x08 != 0 {
                m[0] = c.f2dot14()?;
                m[3] = m[0];
            } else if flags & 0x40 != 0 {
                m[0] = c.f2dot14()?;
                m[3] = c.f2dot14()?;
            } else if flags & 0x80 != 0 {
                for v in &mut m[..4] {
                    *v = c.f2dot14()?;
                }
            }
            match self.glyf_into(comp, &xf_compose(xf, &m), depth + 1, sink) {
                Some(()) => {}
                // An empty component (a space) draws nothing; a broken one fails the glyph.
                None if self.glyf_data(comp).is_none() => {}
                None => return None,
            }
            if flags & 0x20 == 0 {
                return Some(());
            }
        }
    }

    fn cff_into<S: Sink>(&self, cff: &Cff, gid: u16, xf: &[f32; 6], sink: &mut S) -> Option<()> {
        let code = cff.chars.get(&self.data, gid as u32)?;
        let mut st = Charstring {
            d: &self.data,
            cff,
            xf,
            sink,
            stack: [0.0; 48],
            n: 0,
            x: 0.0,
            y: 0.0,
            open: false,
            nstems: 0,
            width_done: false,
            done: false,
        };
        st.run(code, 0)?;
        if st.open {
            st.sink.close();
        }
        Some(())
    }
}

/// Finds the format 4 subtable (platform 3 / 1, else platform 0) in the `cmap` table `d` (ends at its end;
/// `at` is the table's start); returns its absolute offset and segment count after bounds validation.
fn find_cmap4(d: &[u8], at: usize) -> Option<(u32, u32)> {
    let n = u16::from_be_bytes([*d.get(at + 2)?, *d.get(at + 3)?]) as usize;
    let recs = d.get(at + 4..at + 4 + 8 * n)?;
    let sub = |plat: u16, enc: Option<u16>| {
        recs.as_chunks::<8>().0.iter().find_map(|r| {
            let (p, e, o) = (be16(r, 0), be16(r, 2), be32(r, 4) as usize);
            let ok = p == plat && enc.is_none_or(|x| x == e);
            let s = at.checked_add(o)?;
            (ok && s + 14 <= d.len() && be16(d, s) == 4).then_some(s)
        })
    };
    let s = sub(3, Some(1)).or_else(|| sub(0, None))?;
    let seg = be16(d, s + 6) as usize / 2;
    // header (14) + endCode + pad + startCode + idDelta + idRangeOffset.
    (seg > 0 && s + 16 + 8 * seg <= d.len()).then_some((s as u32, seg as u32))
}

/// Streams a simple glyph (`g`, `nc` contours) through `xf`.
fn simple_glyph<S: Sink>(g: &[u8], nc: usize, xf: &[f32; 6], sink: &mut S) -> Option<()> {
    if nc == 0 {
        return Some(());
    }
    let ends = g.get(10..10 + 2 * nc)?;
    let npts = be16(ends, 2 * nc - 2) as usize + 1;
    let ilen = be16(g.get(..12 + 2 * nc)?, 10 + 2 * nc) as usize;
    let fstart = 12 + 2 * nc + ilen;
    // One pass over the flags sizes the x and y coordinate arrays; the points are then read with three
    // cursors, in order, with nothing stored.
    let (mut p, mut n, mut xb, mut yb) = (fstart, 0, 0, 0);
    while n < npts {
        let f = *g.get(p)?;
        p += 1;
        let mut r = 1;
        if f & 8 != 0 {
            r += *g.get(p)? as usize;
            p += 1;
        }
        r = r.min(npts - n);
        n += r;
        xb += r * if f & 2 != 0 {
            1
        } else if f & 16 != 0 {
            0
        } else {
            2
        };
        yb += r * if f & 4 != 0 {
            1
        } else if f & 32 != 0 {
            0
        } else {
            2
        };
    }
    if p + xb + yb > g.len() {
        return None;
    }
    let mut pts = Pts {
        g,
        fp: fstart,
        rep: 0,
        flag: 0,
        xp: p,
        yp: p + xb,
        x: 0,
        y: 0,
    };
    let mut start = 0;
    for ci in 0..nc {
        let end = be16(ends, 2 * ci) as usize;
        if end < start || end >= npts {
            return None;
        }
        contour(&mut pts, end + 1 - start, xf, sink);
        start = end + 1;
    }
    Some(())
}

/// The point stream of a simple glyph (positions validated by the flag pass).
struct Pts<'a> {
    g: &'a [u8],
    fp: usize,
    rep: u8,
    flag: u8,
    xp: usize,
    yp: usize,
    x: i32,
    y: i32,
}

/// `g[p]` for a position [`simple_glyph`]'s flag pass proved in range.
#[inline(always)]
fn byte(g: &[u8], p: usize) -> u8 {
    debug_assert!(p < g.len());
    // SAFETY: every flag, x and y position the point stream reads lies below `fstart + flags + xb + yb`, which
    // `simple_glyph` checked against `g.len()` before creating the stream.
    unsafe { *g.get_unchecked(p) }
}

impl Pts<'_> {
    #[inline(always)]
    fn next(&mut self) -> (i32, i32, bool) {
        if self.rep == 0 {
            self.flag = byte(self.g, self.fp);
            self.fp += 1;
            if self.flag & 8 != 0 {
                self.rep = byte(self.g, self.fp);
                self.fp += 1;
            }
        } else {
            self.rep -= 1;
        }
        let f = self.flag;
        if f & 2 != 0 {
            let v = byte(self.g, self.xp) as i32;
            self.xp += 1;
            self.x += if f & 16 != 0 { v } else { -v };
        } else if f & 16 == 0 {
            let v = (byte(self.g, self.xp) as u16) << 8 | byte(self.g, self.xp + 1) as u16;
            self.x += v as i16 as i32;
            self.xp += 2;
        }
        if f & 4 != 0 {
            let v = byte(self.g, self.yp) as i32;
            self.yp += 1;
            self.y += if f & 32 != 0 { v } else { -v };
        } else if f & 32 == 0 {
            let v = (byte(self.g, self.yp) as u16) << 8 | byte(self.g, self.yp + 1) as u16;
            self.y += v as i16 as i32;
            self.yp += 2;
        }
        (self.x, self.y, f & 1 != 0)
    }

    #[inline(always)]
    fn pt(&mut self, xf: &[f32; 6]) -> ([f32; 2], bool) {
        let (x, y, on) = self.next();
        (xf_pt(xf, x as f32, y as f32), on)
    }
}

#[inline]
fn step<S: Sink>(sink: &mut S, pend: &mut Option<[f32; 2]>, p: [f32; 2], on: bool) {
    match (*pend, on) {
        (Some(c), true) => {
            sink.quad_to(c[0], c[1], p[0], p[1]);
            *pend = None;
        }
        (None, true) => sink.line_to(p[0], p[1]),
        (Some(c), false) => {
            sink.quad_to(c[0], c[1], 0.5 * (c[0] + p[0]), 0.5 * (c[1] + p[1]));
            *pend = Some(p);
        }
        (None, false) => *pend = Some(p),
    }
}

/// One closed contour of `n` points. The path starts at the second point when the first is off-curve and the
/// second on-curve (the first point is then the last control point before the close), at the midpoint of
/// two off-curve points, or at the first point: no look-ahead beyond one point is needed.
fn contour<S: Sink>(pts: &mut Pts<'_>, n: usize, xf: &[f32; 6], sink: &mut S) {
    if n < 2 {
        if n == 1 {
            pts.next();
        }
        return;
    }
    let (f, f_on) = pts.pt(xf);
    let mut pend = None;
    let (start, rest) = if f_on {
        sink.move_to(f[0], f[1]);
        (f, n - 1)
    } else {
        let (g, g_on) = pts.pt(xf);
        if g_on {
            sink.move_to(g[0], g[1]);
            (g, n - 2)
        } else {
            let m = [0.5 * (f[0] + g[0]), 0.5 * (f[1] + g[1])];
            sink.move_to(m[0], m[1]);
            pend = Some(g);
            (m, n - 2)
        }
    };
    for _ in 0..rest {
        let (p, on) = pts.pt(xf);
        step(sink, &mut pend, p, on);
    }
    if !f_on {
        step(sink, &mut pend, f, false);
    }
    if let Some(c) = pend {
        sink.quad_to(c[0], c[1], start[0], start[1]);
    }
    sink.close();
}

struct Bounds {
    min: [f32; 2],
    max: [f32; 2],
}

impl Bounds {
    #[inline]
    fn add(&mut self, x: f32, y: f32) {
        self.min = [self.min[0].min(x), self.min[1].min(y)];
        self.max = [self.max[0].max(x), self.max[1].max(y)];
    }
}

impl Sink for Bounds {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.add(x1, y1);
        self.add(x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.add(x1, y1);
        self.add(x2, y2);
        self.add(x, y);
    }
    fn close(&mut self) {}
}

/// Reads the CFF table (`d` ends at the table's end, `at` is its start): the top DICT's CharStrings and
/// Private DICT, the global subroutines and the local subroutines.
fn parse_cff(d: &[u8], at: usize) -> Option<Cff> {
    let hdr = *d.get(at + 2)? as usize;
    let (_, p) = Index::parse(d, at + hdr)?; // Name INDEX
    let (tops, p) = Index::parse(d, p)?;
    let (_, p) = Index::parse(d, p)?; // String INDEX
    let (gsubrs, _) = Index::parse(d, p)?;
    let top = tops.get(d, 0)?;
    let mut chars = None;
    let mut private = None;
    dict(top, |op, a| match (op, a) {
        (17, [o]) => chars = Some(*o as usize),
        (18, [s, o]) => private = Some((*s as usize, *o as usize)),
        _ => {}
    })?;
    // CID-keyed fonts (ROS, op 12 30) carry their private data per font dict: not read.
    if dict_has(top, 0x0c1e) {
        return None;
    }
    let (chars, _) = Index::parse(d, at + chars?)?;
    let mut subrs = Index::default();
    if let Some((size, off)) = private {
        let pd = d.get(at + off..at + off + size)?;
        let mut so = None;
        dict(pd, |op, a| {
            if let (19, [o]) = (op, a) {
                so = Some(*o as usize);
            }
        })?;
        if let Some(so) = so {
            subrs = Index::parse(d, at + off + so)?.0;
        }
    }
    Some(Cff {
        chars,
        gsubrs,
        subrs,
    })
}

/// Walks a DICT, calling `f(operator, operands)` (two-byte operators as `0x0c00 | b`); real numbers read as 0.
fn dict(mut b: &[u8], mut f: impl FnMut(u16, &[f32])) -> Option<()> {
    let mut ops = [0.0f32; 48];
    let mut n = 0;
    while let [b0, rest @ ..] = b {
        b = rest;
        let v = match *b0 {
            0..=21 => {
                let op = if *b0 == 12 {
                    let [b1, rest @ ..] = b else { return None };
                    b = rest;
                    0x0c00 | *b1 as u16
                } else {
                    *b0 as u16
                };
                f(op, &ops[..n]);
                n = 0;
                continue;
            }
            28 => {
                let (s, rest) = b.split_first_chunk::<2>()?;
                b = rest;
                i16::from_be_bytes(*s) as f32
            }
            29 => {
                let (s, rest) = b.split_first_chunk::<4>()?;
                b = rest;
                i32::from_be_bytes(*s) as f32
            }
            30 => {
                // Real: nibbles up to the 0xf terminator.
                loop {
                    let [x, rest @ ..] = b else { return None };
                    b = rest;
                    if x & 0xf == 0xf || x >> 4 == 0xf {
                        break;
                    }
                }
                0.0
            }
            32..=246 => *b0 as f32 - 139.0,
            247..=250 => {
                let [w, rest @ ..] = b else { return None };
                b = rest;
                (*b0 as f32 - 247.0) * 256.0 + *w as f32 + 108.0
            }
            251..=254 => {
                let [w, rest @ ..] = b else { return None };
                b = rest;
                -(*b0 as f32 - 251.0) * 256.0 - *w as f32 - 108.0
            }
            _ => return None,
        };
        if n == ops.len() {
            return None;
        }
        ops[n] = v;
        n += 1;
    }
    Some(())
}

fn dict_has(b: &[u8], key: u16) -> bool {
    let mut found = false;
    let _ = dict(b, |op, _| found |= op == key);
    found
}

/// The Type 2 charstring interpreter state; it writes straight into the sink through `xf`.
struct Charstring<'a, S: Sink> {
    d: &'a [u8],
    cff: &'a Cff,
    xf: &'a [f32; 6],
    sink: &'a mut S,
    stack: [f32; 48],
    n: usize,
    x: f32,
    y: f32,
    open: bool,
    nstems: usize,
    width_done: bool,
    done: bool,
}

impl<S: Sink> Charstring<'_, S> {
    #[inline]
    fn pt(&self, x: f32, y: f32) -> [f32; 2] {
        xf_pt(self.xf, x, y)
    }

    /// The first stack-clearing operator may carry the advance width as an extra leading operand: when
    /// `has_width` (the operand count says so), drop it. The advances come from `hmtx`.
    fn width(&mut self, has_width: bool) {
        if !self.width_done {
            self.width_done = true;
            if has_width && self.n > 0 {
                self.stack.copy_within(1..self.n, 0);
                self.n -= 1;
            }
        }
    }

    fn move_by(&mut self, dx: f32, dy: f32) {
        if self.open {
            self.sink.close();
        }
        self.x += dx;
        self.y += dy;
        let p = self.pt(self.x, self.y);
        self.sink.move_to(p[0], p[1]);
        self.open = true;
    }

    #[inline]
    fn line_by(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        let p = self.pt(self.x, self.y);
        self.sink.line_to(p[0], p[1]);
    }

    #[inline]
    fn curve_by(&mut self, d: [f32; 6]) {
        let (x1, y1) = (self.x + d[0], self.y + d[1]);
        let (x2, y2) = (x1 + d[2], y1 + d[3]);
        let (x3, y3) = (x2 + d[4], y2 + d[5]);
        let (p1, p2, p3) = (self.pt(x1, y1), self.pt(x2, y2), self.pt(x3, y3));
        self.sink.curve_to(p1[0], p1[1], p2[0], p2[1], p3[0], p3[1]);
        (self.x, self.y) = (x3, y3);
    }

    fn run(&mut self, code: &[u8], depth: u32) -> Option<()> {
        if depth > 10 {
            return None;
        }
        let mut c = Cur { d: code, p: 0 };
        while !self.done {
            let Some(b0) = c.u8() else { return Some(()) };
            let v = match b0 {
                28 => c.i16()? as f32,
                32..=246 => b0 as f32 - 139.0,
                247..=250 => (b0 as f32 - 247.0) * 256.0 + c.u8()? as f32 + 108.0,
                251..=254 => -(b0 as f32 - 251.0) * 256.0 - c.u8()? as f32 - 108.0,
                255 => {
                    let hi = c.i16()? as i32;
                    (hi << 16 | c.u16()? as i32) as f32 * (1.0 / 65536.0)
                }
                _ => {
                    self.operator(b0, &mut c, depth)?;
                    continue;
                }
            };
            if self.n == self.stack.len() {
                return None;
            }
            self.stack[self.n] = v;
            self.n += 1;
        }
        Some(())
    }

    fn operator(&mut self, op: u8, c: &mut Cur<'_>, depth: u32) -> Option<()> {
        let n = self.n;
        let s = self.stack;
        match op {
            // hstem vstem hstemhm vstemhm
            1 | 3 | 18 | 23 => {
                self.width(n % 2 == 1);
                self.nstems += self.n / 2;
            }
            // hintmask cntrmask: pending operands are vstem hints; the mask bytes follow.
            19 | 20 => {
                self.width(n % 2 == 1);
                self.nstems += self.n / 2;
                c.p += self.nstems.div_ceil(8);
            }
            21 => {
                self.width(n > 2);
                let (a, b) = (self.stack[0], self.stack[1]);
                if self.n < 2 {
                    return None;
                }
                self.move_by(a, b);
            }
            22 => {
                self.width(n > 1);
                if self.n < 1 {
                    return None;
                }
                self.move_by(self.stack[0], 0.0);
            }
            4 => {
                self.width(n > 1);
                if self.n < 1 {
                    return None;
                }
                self.move_by(0.0, self.stack[0]);
            }
            _ if !self.open && !matches!(op, 10 | 11 | 14 | 29 | 12) => return None,
            // rlineto
            5 => {
                for p in s[..n & !1].as_chunks::<2>().0 {
                    self.line_by(p[0], p[1]);
                }
            }
            // hlineto vlineto: alternating axes
            6 | 7 => {
                let mut horiz = op == 6;
                for &v in &s[..n] {
                    if horiz {
                        self.line_by(v, 0.0);
                    } else {
                        self.line_by(0.0, v);
                    }
                    horiz = !horiz;
                }
            }
            // rrcurveto
            8 => {
                for p in s[..n / 6 * 6].as_chunks::<6>().0 {
                    self.curve_by([p[0], p[1], p[2], p[3], p[4], p[5]]);
                }
            }
            // rcurveline
            24 => {
                if n < 8 {
                    return None;
                }
                let k = (n - 2) / 6 * 6;
                for p in s[..k].as_chunks::<6>().0 {
                    self.curve_by([p[0], p[1], p[2], p[3], p[4], p[5]]);
                }
                self.line_by(s[k], s[k + 1]);
            }
            // rlinecurve
            25 => {
                if n < 8 {
                    return None;
                }
                let k = (n - 6) & !1;
                for p in s[..k].as_chunks::<2>().0 {
                    self.line_by(p[0], p[1]);
                }
                self.curve_by([s[k], s[k + 1], s[k + 2], s[k + 3], s[k + 4], s[k + 5]]);
            }
            // vvcurveto: [dx1] {dya dxb dyb dyc}+
            26 => {
                let (mut i, mut dx1) = (0, 0.0);
                if n % 4 == 1 {
                    dx1 = s[0];
                    i = 1;
                }
                while i + 4 <= n {
                    self.curve_by([dx1, s[i], s[i + 1], s[i + 2], 0.0, s[i + 3]]);
                    dx1 = 0.0;
                    i += 4;
                }
            }
            // hhcurveto: [dy1] {dxa dxb dyb dxc}+
            27 => {
                let (mut i, mut dy1) = (0, 0.0);
                if n % 4 == 1 {
                    dy1 = s[0];
                    i = 1;
                }
                while i + 4 <= n {
                    self.curve_by([s[i], dy1, s[i + 1], s[i + 2], s[i + 3], 0.0]);
                    dy1 = 0.0;
                    i += 4;
                }
            }
            // vhcurveto hvcurveto: curves alternate between a horizontal and a vertical start tangent; the
            // last one may carry a fifth operand for its far end.
            30 | 31 => {
                let mut horiz = op == 31;
                let mut i = 0;
                while i + 4 <= n {
                    let last = if n - i == 5 { s[i + 4] } else { 0.0 };
                    if horiz {
                        self.curve_by([s[i], 0.0, s[i + 1], s[i + 2], last, s[i + 3]]);
                    } else {
                        self.curve_by([0.0, s[i], s[i + 1], s[i + 2], s[i + 3], last]);
                    }
                    horiz = !horiz;
                    i += 4;
                }
            }
            10 | 29 => {
                if self.n == 0 {
                    return None;
                }
                self.n -= 1;
                let idx = &if op == 10 {
                    self.cff.subrs
                } else {
                    self.cff.gsubrs
                };
                let i = s[n - 1] as i32 + idx.bias();
                let code = idx.get(self.d, u32::try_from(i).ok()?)?;
                self.run(code, depth + 1)?;
                return Some(());
            }
            11 => {
                // Returns end this subroutine's loop through the cursor running dry.
                c.p = c.d.len();
                return Some(());
            }
            14 => {
                self.width(n == 1 || n == 5);
                if self.n != 0 {
                    // seac-style accented glyph: not supported.
                    return None;
                }
                self.done = true;
            }
            12 => match c.u8()? {
                // hflex
                34 if n >= 7 => {
                    self.curve_by([s[0], 0.0, s[1], s[2], s[3], 0.0]);
                    self.curve_by([s[4], 0.0, s[5], -s[2], s[6], 0.0]);
                }
                // flex
                35 if n >= 12 => {
                    self.curve_by([s[0], s[1], s[2], s[3], s[4], s[5]]);
                    self.curve_by([s[6], s[7], s[8], s[9], s[10], s[11]]);
                }
                // hflex1
                36 if n >= 9 => {
                    self.curve_by([s[0], s[1], s[2], s[3], s[4], 0.0]);
                    self.curve_by([s[5], 0.0, s[6], s[7], s[8], -(s[1] + s[3] + s[7])]);
                }
                // flex1
                37 if n >= 11 => {
                    let dx = s[0] + s[2] + s[4] + s[6] + s[8];
                    let dy = s[1] + s[3] + s[5] + s[7] + s[9];
                    self.curve_by([s[0], s[1], s[2], s[3], s[4], s[5]]);
                    let (lx, ly) = if dx.abs() > dy.abs() {
                        (s[10], -dy)
                    } else {
                        (-dx, s[10])
                    };
                    self.curve_by([s[6], s[7], s[8], s[9], lx, ly]);
                }
                _ => return None,
            },
            _ => return None,
        }
        self.n = 0;
        Some(())
    }
}
