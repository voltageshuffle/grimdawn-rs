//! Baseline JPEG encoder for the images the tools and the dev screenshot write.
//!
//! Fixed qualities (the Annex K tables scaled to [`QUALITY`] for colour, [`ALPHA_QUALITY`] for the grayscale
//! alpha format, a mask whose soft edges tolerate more loss) and the Annex K Huffman tables, so the output
//! needs no statistics pass and the header is a constant. One sequential scan of 8x8 blocks, no
//! restart markers, JFIF. Formats: grayscale (the alpha byte of RGBA), and YCbCr from RGB or
//! RGBA (alpha ignored) with 4:4:4 or 4:2:0 chroma.
//!
//! The pipeline works on strips of one MCU row (8 or 16 pixel rows): the strip is converted to planar `f32`
//! (BT.601, level shifted, bottom and right edges replicated; 4:2:0 averages 2x2), then every block runs an
//! 8-lane AVX2 AAN DCT (a column pass, an 8x8 transpose, a second pass whose result stays transposed), is
//! quantised by one multiply with the reciprocal of `quant * aan scale` (the transposed layout is folded into
//! that table) and packed to `i16`. The non-zero coefficients are found with one compare-and-movemask, the mask
//! is permuted to zigzag order by eight byte-table lookups, and the entropy coder walks its set bits, so the
//! cost of a block follows its non-zero count, not 64.
//!
//! Data assumptions: smooth or textured 8-bit images where most high-frequency coefficients quantise to zero
//! (photographic textures, renders, screenshots). Single-pixel-wide high-contrast detail (text) is smeared at
//! this quality, more in 4:2:0 than in 4:4:4. The bit writer assumes a block fits in 4 KiB of output.
//!
//! Every function needs AVX2 and FMA (the workspace baseline, x86-64-v3).
#![allow(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "register-level kernels over raw row pointers; the invariants are on the entry points"
)]

use anvil_platform::vec::Vec;
use core::arch::x86_64::*;

/// Pixel layout of the input.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// `r g b`, three bytes per pixel.
    Rgb,
    /// `r g b a`, four bytes per pixel; alpha is dropped.
    Rgba,
    /// `r g b a`, four bytes per pixel; only alpha is encoded, as grayscale.
    Alpha,
}

/// Chroma resolution of colour output.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sampling {
    /// 4:4:4: full-resolution chroma (maps and anything with thin coloured lines).
    Full,
    /// 4:2:0: chroma at half width and height (photographic textures, screenshots).
    Half,
}

/// The quality the Annex K quantisation tables are scaled to for colour output.
pub const QUALITY: i32 = 90;
/// The quality of [`Format::Alpha`] output.
pub const ALPHA_QUALITY: i32 = 85;

const RGB: u8 = 1;
const RGBA: u8 = 2;
const ALPHA: u8 = 3;

/// JPEG bytes of `w` x `h` pixels (`w, h >= 1`, below 65536; `pixels` rows top to bottom, no padding).
/// `sampling` only matters for the colour formats.
pub fn encode(w: u32, h: u32, format: Format, sampling: Sampling, pixels: &[u8]) -> Vec<u8> {
    let bpp = match format {
        Format::Rgb => 3,
        Format::Rgba | Format::Alpha => 4,
    };
    assert!(
        w >= 1 && h >= 1 && w < 65536 && h < 65536 && pixels.len() >= w as usize * h as usize * bpp
    );
    let (w, h) = (w as usize, h as usize);
    // SAFETY: the assert above is the contract of `run`; AVX2 and FMA are the build baseline.
    unsafe {
        match (format, sampling) {
            (Format::Alpha, _) => run::<ALPHA, 0>(w, h, pixels),
            (Format::Rgb, Sampling::Full) => run::<RGB, 1>(w, h, pixels),
            (Format::Rgb, Sampling::Half) => run::<RGB, 2>(w, h, pixels),
            (Format::Rgba, Sampling::Full) => run::<RGBA, 1>(w, h, pixels),
            (Format::Rgba, Sampling::Half) => run::<RGBA, 2>(w, h, pixels),
        }
    }
}

// ---- tables -----------------------------------------------------------------------------------------------

const LUMA_BASE: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const CHROMA_BASE: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

/// Natural index (`row * 8 + column`) of each zigzag position.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Scale factors of the AAN DCT, `sqrt(2) cos(k pi / 16)` (1 for k = 0).
const AAN: [f32; 8] = [
    1.0,
    1.387_039_8,
    1.306_563,
    1.175_875_6,
    1.0,
    0.785_694_96,
    0.541_196_1,
    0.275_899_38,
];

/// The base table scaled to `quality` (50..=99), natural order.
const fn scaled(base: &[u8; 64], quality: i32) -> [u8; 64] {
    let scale = 200 - 2 * quality;
    let mut t = [0u8; 64];
    let mut i = 0;
    while i < 64 {
        let v = (base[i] as i32 * scale + 50) / 100;
        t[i] = if v < 1 {
            1
        } else if v > 255 {
            255
        } else {
            v as u8
        };
        i += 1;
    }
    t
}

const QUANT_LUMA: [u8; 64] = scaled(&LUMA_BASE, QUALITY);
const QUANT_CHROMA: [u8; 64] = scaled(&CHROMA_BASE, QUALITY);
const QUANT_ALPHA: [u8; 64] = scaled(&LUMA_BASE, ALPHA_QUALITY);

#[repr(C, align(32))]
struct Recip([f32; 64]);

/// `1 / (quant * 8 * aan[u] * aan[v])` for the coefficient of horizontal frequency `u`, vertical `v`, stored at
/// `u * 8 + v`: the layout the DCT leaves a block in (vector `u`, lane `v`).
const fn recip(q: &[u8; 64]) -> Recip {
    let mut t = [0f32; 64];
    let mut u = 0;
    while u < 8 {
        let mut v = 0;
        while v < 8 {
            t[u * 8 + v] = 1.0 / (q[v * 8 + u] as f32 * 8.0 * AAN[u] * AAN[v]);
            v += 1;
        }
        u += 1;
    }
    Recip(t)
}

static RECIP_LUMA: Recip = recip(&QUANT_LUMA);
static RECIP_ALPHA: Recip = recip(&QUANT_ALPHA);
static RECIP_CHROMA: Recip = recip(&QUANT_CHROMA);

/// Zigzag position of each `i16` slot of a packed block. `_mm256_packs_epi32(c[2j], c[2j + 1])` puts the lanes of
/// the vectors `c[u]` (lane = vertical frequency `v`) at slots `16 j + [c[2j][0..4], c[2j+1][0..4],
/// c[2j][4..8], c[2j+1][4..8]]`.
const SLOT_ZIGZAG: [u8; 64] = {
    let mut inv = [0u8; 64];
    let mut z = 0;
    while z < 64 {
        inv[ZIGZAG[z] as usize] = z as u8;
        z += 1;
    }
    let mut t = [0u8; 64];
    let mut i = 0;
    while i < 64 {
        let (j, k) = (i / 16, i % 16);
        let u = 2 * j + (k / 4) % 2;
        let v = (k % 4) + 4 * (k / 8);
        t[i] = inv[v * 8 + u];
        i += 1;
    }
    t
};

/// Packed slot of each zigzag position.
const ZIGZAG_SLOT: [u8; 64] = {
    let mut t = [0u8; 64];
    let mut i = 0;
    while i < 64 {
        t[SLOT_ZIGZAG[i] as usize] = i as u8;
        i += 1;
    }
    t
};

/// Zigzag-order mask of the slots whose bit is set in byte `k` of a slot mask (so a block's non-zero
/// slots become its non-zero zigzag positions by eight lookups).
static ZMASK: [[u64; 256]; 8] = {
    let mut t = [[0u64; 256]; 8];
    let mut k = 0;
    while k < 8 {
        let mut b = 0;
        while b < 256 {
            let mut j = 0;
            while j < 8 {
                if b >> j & 1 != 0 {
                    t[k][b] |= 1u64 << SLOT_ZIGZAG[8 * k + j];
                }
                j += 1;
            }
            b += 1;
        }
        k += 1;
    }
    t
};

const DC_LUMA_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_CHROMA_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const AC_LUMA_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125];
const AC_LUMA_VALS: [u8; 162] = [
    1, 2, 3, 0, 4, 17, 5, 18, 33, 49, 65, 6, 19, 81, 97, 7, 34, 113, 20, 50, 129, 145, 161, 8, 35,
    66, 177, 193, 21, 82, 209, 240, 36, 51, 98, 114, 130, 9, 10, 22, 23, 24, 25, 26, 37, 38, 39,
    40, 41, 42, 52, 53, 54, 55, 56, 57, 58, 67, 68, 69, 70, 71, 72, 73, 74, 83, 84, 85, 86, 87, 88,
    89, 90, 99, 100, 101, 102, 103, 104, 105, 106, 115, 116, 117, 118, 119, 120, 121, 122, 131,
    132, 133, 134, 135, 136, 137, 138, 146, 147, 148, 149, 150, 151, 152, 153, 154, 162, 163, 164,
    165, 166, 167, 168, 169, 170, 178, 179, 180, 181, 182, 183, 184, 185, 186, 194, 195, 196, 197,
    198, 199, 200, 201, 202, 210, 211, 212, 213, 214, 215, 216, 217, 218, 225, 226, 227, 228, 229,
    230, 231, 232, 233, 234, 241, 242, 243, 244, 245, 246, 247, 248, 249, 250,
];
const AC_CHROMA_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119];
const AC_CHROMA_VALS: [u8; 162] = [
    0, 1, 2, 3, 17, 4, 5, 33, 49, 6, 18, 65, 81, 7, 97, 113, 19, 34, 50, 129, 8, 20, 66, 145, 161,
    177, 193, 9, 35, 51, 82, 240, 21, 98, 114, 209, 10, 22, 36, 52, 225, 37, 241, 23, 24, 25, 26,
    38, 39, 40, 41, 42, 53, 54, 55, 56, 57, 58, 67, 68, 69, 70, 71, 72, 73, 74, 83, 84, 85, 86, 87,
    88, 89, 90, 99, 100, 101, 102, 103, 104, 105, 106, 115, 116, 117, 118, 119, 120, 121, 122, 130,
    131, 132, 133, 134, 135, 136, 137, 138, 146, 147, 148, 149, 150, 151, 152, 153, 154, 162, 163,
    164, 165, 166, 167, 168, 169, 170, 178, 179, 180, 181, 182, 183, 184, 185, 186, 194, 195, 196,
    197, 198, 199, 200, 201, 202, 210, 211, 212, 213, 214, 215, 216, 217, 218, 226, 227, 228, 229,
    230, 231, 232, 233, 234, 242, 243, 244, 245, 246, 247, 248, 249, 250,
];

/// Huffman code of each symbol: `code | len << 16` (0 for symbols the table lacks), by canonical assignment.
const fn codes<const N: usize, const S: usize>(bits: &[u8; 16], vals: &[u8; N]) -> [u32; S] {
    let mut t = [0u32; S];
    let (mut code, mut k) = (0u32, 0);
    let mut len = 1;
    while len <= 16 {
        let mut n = 0;
        while n < bits[len - 1] {
            t[vals[k] as usize] = code | (len as u32) << 16;
            code += 1;
            k += 1;
            n += 1;
        }
        code <<= 1;
        len += 1;
    }
    t
}

struct Huff {
    dc: [u32; 16],
    ac: [u32; 256],
}

static HUFF_LUMA: Huff = Huff {
    dc: codes(&DC_LUMA_BITS, &DC_VALS),
    ac: codes(&AC_LUMA_BITS, &AC_LUMA_VALS),
};
static HUFF_CHROMA: Huff = Huff {
    dc: codes(&DC_CHROMA_BITS, &DC_VALS),
    ac: codes(&AC_CHROMA_BITS, &AC_CHROMA_VALS),
};

// ---- header -----------------------------------------------------------------------------------------------

fn marker(out: &mut Vec<u8>, m: u8, body: &[u8]) {
    out.extend_from_slice(&[0xFF, m]);
    out.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
    out.extend_from_slice(body);
}

fn dqt(out: &mut Vec<u8>, id: u8, q: &[u8; 64]) {
    let mut body = [0u8; 65];
    body[0] = id;
    for z in 0..64 {
        body[1 + z] = q[ZIGZAG[z] as usize];
    }
    marker(out, 0xDB, &body);
}

fn dht(out: &mut Vec<u8>, class_id: u8, bits: &[u8; 16], vals: &[u8]) {
    let mut body = Vec::with_capacity(17 + vals.len());
    body.push(class_id);
    body.extend_from_slice(bits);
    body.extend_from_slice(vals);
    marker(out, 0xC4, &body);
}

/// The headers up to and including the SOS marker segment.
fn header(w: usize, h: usize, mode: u8) -> Vec<u8> {
    let mut o = Vec::with_capacity(700);
    o.extend_from_slice(&[0xFF, 0xD8]);
    marker(
        &mut o,
        0xE0,
        &[b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0],
    );
    dqt(
        &mut o,
        0,
        if mode == 0 { &QUANT_ALPHA } else { &QUANT_LUMA },
    );
    if mode != 0 {
        dqt(&mut o, 1, &QUANT_CHROMA);
    }
    let mut sof = Vec::with_capacity(18);
    sof.push(8);
    sof.extend_from_slice(&(h as u16).to_be_bytes());
    sof.extend_from_slice(&(w as u16).to_be_bytes());
    if mode == 0 {
        sof.extend_from_slice(&[1, 1, 0x11, 0]);
    } else {
        let luma = if mode == 2 { 0x22 } else { 0x11 };
        sof.extend_from_slice(&[3, 1, luma, 0, 2, 0x11, 1, 3, 0x11, 1]);
    }
    marker(&mut o, 0xC0, &sof);
    dht(&mut o, 0x00, &DC_LUMA_BITS, &DC_VALS);
    dht(&mut o, 0x10, &AC_LUMA_BITS, &AC_LUMA_VALS);
    if mode != 0 {
        dht(&mut o, 0x01, &DC_CHROMA_BITS, &DC_VALS);
        dht(&mut o, 0x11, &AC_CHROMA_BITS, &AC_CHROMA_VALS);
    }
    if mode == 0 {
        marker(&mut o, 0xDA, &[1, 1, 0x00, 0, 63, 0]);
    } else {
        marker(&mut o, 0xDA, &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);
    }
    o
}

// ---- entropy coder ----------------------------------------------------------------------------------------

/// Bit sink: MSB-first. Every `put` stores the accumulator left-aligned as one unaligned big-endian 64-bit
/// word at `pos` and advances by the whole bytes; the partial byte is rewritten by the next store. No `0xFF`
/// stuffing happens here: [`stuff`] inserts the zero bytes in one vector pass over the finished scan. Writes go
/// into the vector's spare capacity ([`Bits::ensure`] keeps 4 KiB free).
struct Bits {
    buf: Vec<u8>,
    pos: usize,
    acc: u64,
    n: u32,
}

impl Bits {
    #[inline(always)]
    fn ensure(&mut self) {
        if self.buf.capacity() - self.pos < 4096 {
            self.grow();
        }
    }

    #[cold]
    fn grow(&mut self) {
        // SAFETY: `buf[..pos]` is initialised.
        unsafe { self.buf.set_len(self.pos) };
        self.buf.reserve(self.buf.capacity() / 2 + 65536);
    }

    /// Appends the low `len` bits of `code` (`2 <= len <= 26`: every Huffman code is at least 2 bits).
    #[inline(always)]
    fn put(&mut self, code: u32, len: u32) {
        debug_assert!((2..=26).contains(&len) && self.n < 8);
        self.acc = (self.acc << len) | u64::from(code);
        let n = self.n + len;
        // SAFETY: `ensure` left room for the block's output plus this 8-byte store.
        unsafe {
            let p = self.buf.as_mut_ptr().add(self.pos);
            p.cast::<u64>()
                .write_unaligned((self.acc << (64 - n)).to_be());
        }
        self.pos += (n >> 3) as usize;
        self.n = n & 7;
    }

    /// Pads with 1 bits to a byte boundary and returns the finished file: the scan stuffed, EOI appended.
    /// `start` is the offset of the scan data.
    fn finish(mut self, start: usize) -> Vec<u8> {
        self.ensure();
        if self.n > 0 {
            let pad = 8 - self.n;
            // SAFETY: `ensure` left room.
            unsafe {
                *self.buf.as_mut_ptr().add(self.pos) =
                    ((self.acc << pad) as u8) | ((1u8 << pad) - 1);
            }
            self.pos += 1;
        }
        // SAFETY: `buf[..pos]` is initialised.
        unsafe { self.buf.set_len(self.pos) };
        // SAFETY: AVX2 is the build baseline.
        let mut out = unsafe { stuff(self.buf, start) };
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }
}

/// `buf` with a zero byte inserted after every `0xFF` at or after `start`.
#[target_feature(enable = "avx2")]
fn stuff(buf: Vec<u8>, start: usize) -> Vec<u8> {
    let n = buf.len();
    let p = buf.as_ptr();
    let ff = _mm256_set1_epi8(-1);
    // SAFETY: every 32-byte load is within `buf`.
    let hits = |i: usize| unsafe {
        _mm256_movemask_epi8(_mm256_cmpeq_epi8(_mm256_loadu_si256(p.add(i).cast()), ff)) as u32
    };
    let mut count = 0usize;
    let mut i = start;
    while i + 32 <= n {
        count += hits(i).count_ones() as usize;
        i += 32;
    }
    count += buf[i..].iter().filter(|&&b| b == 0xFF).count();
    if count == 0 {
        return buf;
    }
    let mut out = Vec::with_capacity(n + count + 2);
    out.extend_from_slice(&buf[..start]);
    let mut seg = start;
    let mut i = start;
    while i + 32 <= n {
        let mut m = hits(i);
        while m != 0 {
            let at = i + m.trailing_zeros() as usize + 1;
            m &= m - 1;
            out.extend_from_slice(&buf[seg..at]);
            out.push(0);
            seg = at;
        }
        i += 32;
    }
    for (k, &b) in buf[i..].iter().enumerate() {
        if b == 0xFF {
            out.extend_from_slice(&buf[seg..i + k + 1]);
            out.push(0);
            seg = i + k + 1;
        }
    }
    out.extend_from_slice(&buf[seg..]);
    out
}

struct Enc {
    bits: Bits,
    pred: [i32; 3],
}

impl Enc {
    /// Codes one quantised block: `buf` in packed-slot order, `nz` the mask of its non-zero slots.
    #[inline(always)]
    fn block<const C: usize>(&mut self, buf: &[i16; 64], nz: u64) {
        let t = if C == 0 { &HUFF_LUMA } else { &HUFF_CHROMA };
        let dc = i32::from(buf[0]);
        let diff = dc - self.pred[C];
        self.pred[C] = dc;
        let size = 32 - diff.unsigned_abs().leading_zeros();
        let e = t.dc[(size & 15) as usize];
        let bits = (diff + (diff >> 31)) as u32 & ((1u32 << size) - 1);
        self.bits
            .put(((e & 0xFFFF) << size) | bits, (e >> 16) + size);

        let m = (nz & !1).to_le_bytes();
        let mut zmask = 0u64;
        for k in 0..8 {
            zmask |= ZMASK[k][m[k] as usize];
        }
        let mut prev = 0u32;
        while zmask != 0 {
            let z = zmask.trailing_zeros();
            zmask &= zmask - 1;
            let mut run = z - prev - 1;
            prev = z;
            while run >= 16 {
                let e = t.ac[0xF0];
                self.bits.put(e & 0xFFFF, e >> 16);
                run -= 16;
            }
            let v = i32::from(buf[ZIGZAG_SLOT[z as usize] as usize]);
            let size = 32 - v.unsigned_abs().leading_zeros();
            let e = t.ac[((run << 4 | size) & 0xFF) as usize];
            let bits = (v + (v >> 31)) as u32 & ((1u32 << size) - 1);
            self.bits
                .put(((e & 0xFFFF) << size) | bits, (e >> 16) + size);
        }
        if prev != 63 {
            let e = t.ac[0];
            self.bits.put(e & 0xFFFF, e >> 16);
        }
    }
}

// ---- DCT --------------------------------------------------------------------------------------------------

/// The AAN 1-D DCT across the eight vectors (eight transforms at once).
#[inline]
#[target_feature(enable = "avx2,fma")]
fn dct8(d: [__m256; 8]) -> [__m256; 8] {
    let c = _mm256_set1_ps;
    let t0 = _mm256_add_ps(d[0], d[7]);
    let t7 = _mm256_sub_ps(d[0], d[7]);
    let t1 = _mm256_add_ps(d[1], d[6]);
    let t6 = _mm256_sub_ps(d[1], d[6]);
    let t2 = _mm256_add_ps(d[2], d[5]);
    let t5 = _mm256_sub_ps(d[2], d[5]);
    let t3 = _mm256_add_ps(d[3], d[4]);
    let t4 = _mm256_sub_ps(d[3], d[4]);

    let e0 = _mm256_add_ps(t0, t3);
    let e3 = _mm256_sub_ps(t0, t3);
    let e1 = _mm256_add_ps(t1, t2);
    let e2 = _mm256_sub_ps(t1, t2);
    let o0 = _mm256_add_ps(e0, e1);
    let o4 = _mm256_sub_ps(e0, e1);
    let z1 = _mm256_mul_ps(_mm256_add_ps(e2, e3), c(0.707_106_77));
    let o2 = _mm256_add_ps(e3, z1);
    let o6 = _mm256_sub_ps(e3, z1);

    let a = _mm256_add_ps(t4, t5);
    let b = _mm256_add_ps(t5, t6);
    let cc = _mm256_add_ps(t6, t7);
    let z5 = _mm256_mul_ps(_mm256_sub_ps(a, cc), c(0.382_683_43));
    let z2 = _mm256_fmadd_ps(a, c(0.541_196_1), z5);
    let z4 = _mm256_fmadd_ps(cc, c(1.306_563), z5);
    let z3 = _mm256_mul_ps(b, c(0.707_106_77));
    let z11 = _mm256_add_ps(t7, z3);
    let z13 = _mm256_sub_ps(t7, z3);
    [
        o0,
        _mm256_add_ps(z11, z4),
        o2,
        _mm256_sub_ps(z13, z2),
        o4,
        _mm256_add_ps(z13, z2),
        o6,
        _mm256_sub_ps(z11, z4),
    ]
}

#[inline]
#[target_feature(enable = "avx2")]
fn transpose8(r: [__m256; 8]) -> [__m256; 8] {
    let t0 = _mm256_unpacklo_ps(r[0], r[1]);
    let t1 = _mm256_unpackhi_ps(r[0], r[1]);
    let t2 = _mm256_unpacklo_ps(r[2], r[3]);
    let t3 = _mm256_unpackhi_ps(r[2], r[3]);
    let t4 = _mm256_unpacklo_ps(r[4], r[5]);
    let t5 = _mm256_unpackhi_ps(r[4], r[5]);
    let t6 = _mm256_unpacklo_ps(r[6], r[7]);
    let t7 = _mm256_unpackhi_ps(r[6], r[7]);
    let u0 = _mm256_shuffle_ps::<0x44>(t0, t2);
    let u1 = _mm256_shuffle_ps::<0xEE>(t0, t2);
    let u2 = _mm256_shuffle_ps::<0x44>(t1, t3);
    let u3 = _mm256_shuffle_ps::<0xEE>(t1, t3);
    let u4 = _mm256_shuffle_ps::<0x44>(t4, t6);
    let u5 = _mm256_shuffle_ps::<0xEE>(t4, t6);
    let u6 = _mm256_shuffle_ps::<0x44>(t5, t7);
    let u7 = _mm256_shuffle_ps::<0xEE>(t5, t7);
    [
        _mm256_permute2f128_ps::<0x20>(u0, u4),
        _mm256_permute2f128_ps::<0x20>(u1, u5),
        _mm256_permute2f128_ps::<0x20>(u2, u6),
        _mm256_permute2f128_ps::<0x20>(u3, u7),
        _mm256_permute2f128_ps::<0x31>(u0, u4),
        _mm256_permute2f128_ps::<0x31>(u1, u5),
        _mm256_permute2f128_ps::<0x31>(u2, u6),
        _mm256_permute2f128_ps::<0x31>(u3, u7),
    ]
}

/// DCT + quantisation of the 8x8 block at `src` (row stride `stride` floats); `buf` receives the packed `i16`
/// coefficients, the result the mask of its non-zero slots.
#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn dct_quant(src: *const f32, stride: usize, recip: &Recip, buf: &mut [i16; 64]) -> u64 {
    unsafe {
        let mut r = [_mm256_setzero_ps(); 8];
        for (i, v) in r.iter_mut().enumerate() {
            *v = _mm256_loadu_ps(src.add(i * stride));
        }
        let r = transpose8(dct8(r));
        let c = dct8(r);
        let k = recip.0.as_ptr();
        let mut q = [_mm256_setzero_si256(); 8];
        for (i, v) in q.iter_mut().enumerate() {
            *v = _mm256_cvtps_epi32(_mm256_mul_ps(c[i], _mm256_load_ps(k.add(i * 8))));
        }
        let p = [
            _mm256_packs_epi32(q[0], q[1]),
            _mm256_packs_epi32(q[2], q[3]),
            _mm256_packs_epi32(q[4], q[5]),
            _mm256_packs_epi32(q[6], q[7]),
        ];
        let o = buf.as_mut_ptr().cast::<__m256i>();
        for (i, v) in p.iter().enumerate() {
            _mm256_storeu_si256(o.add(i), *v);
        }
        let z = _mm256_setzero_si256();
        // Bytes come out as halves [p0.lo, p1.lo, p0.hi, p1.hi]; swap the middle quads to get slot order.
        let lo = _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi16(
            _mm256_cmpeq_epi16(p[0], z),
            _mm256_cmpeq_epi16(p[1], z),
        ));
        let hi = _mm256_permute4x64_epi64::<0xD8>(_mm256_packs_epi16(
            _mm256_cmpeq_epi16(p[2], z),
            _mm256_cmpeq_epi16(p[3], z),
        ));
        let zero = u64::from(_mm256_movemask_epi8(lo) as u32)
            | u64::from(_mm256_movemask_epi8(hi) as u32) << 32;
        !zero
    }
}

// ---- colour conversion ------------------------------------------------------------------------------------

/// Converts eight pixels at `p` and stores Y (and Cb, Cr for colour formats) at index 0 of each output.
#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn group<const F: u8>(p: *const u8, y: *mut f32, cb: *mut f32, cr: *mut f32) {
    unsafe {
        let c = _mm256_set1_ps;
        let off = c(-128.0);
        if F == ALPHA {
            let v = _mm256_srli_epi32::<24>(_mm256_loadu_si256(p.cast()));
            _mm256_storeu_ps(y, _mm256_add_ps(_mm256_cvtepi32_ps(v), off));
            return;
        }
        let px = if F == RGB {
            let v = _mm256_inserti128_si256::<1>(
                _mm256_castsi128_si256(_mm_loadu_si128(p.cast())),
                _mm_loadu_si128(p.add(12).cast()),
            );
            let m = _mm_setr_epi8(0, 1, 2, -1, 3, 4, 5, -1, 6, 7, 8, -1, 9, 10, 11, -1);
            _mm256_shuffle_epi8(v, _mm256_broadcastsi128_si256(m))
        } else {
            _mm256_loadu_si256(p.cast())
        };
        let ff = _mm256_set1_epi32(0xFF);
        let r = _mm256_cvtepi32_ps(_mm256_and_si256(px, ff));
        let g = _mm256_cvtepi32_ps(_mm256_and_si256(_mm256_srli_epi32::<8>(px), ff));
        let b = _mm256_cvtepi32_ps(_mm256_and_si256(_mm256_srli_epi32::<16>(px), ff));
        let yv = _mm256_fmadd_ps(
            r,
            c(0.299),
            _mm256_fmadd_ps(g, c(0.587), _mm256_fmadd_ps(b, c(0.114), off)),
        );
        let cbv = _mm256_fmadd_ps(
            b,
            c(0.5),
            _mm256_fmadd_ps(g, c(-0.331_264), _mm256_mul_ps(r, c(-0.168_736))),
        );
        let crv = _mm256_fmadd_ps(
            r,
            c(0.5),
            _mm256_fmadd_ps(g, c(-0.418_688), _mm256_mul_ps(b, c(-0.081_312))),
        );
        _mm256_storeu_ps(y, yv);
        _mm256_storeu_ps(cb, cbv);
        _mm256_storeu_ps(cr, crv);
    }
}

/// One pixel row `row` of the image into `y` (and `cb`, `cr` for colour formats): `pw` samples, the last pixel
/// replicated past `w`.
#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn convert_row<const F: u8>(
    pixels: &[u8],
    row: usize,
    w: usize,
    pw: usize,
    y: *mut f32,
    cb: *mut f32,
    cr: *mut f32,
) {
    unsafe {
        let bpp = if F == RGB { 3 } else { 4 };
        let start = row * w * bpp;
        let base = pixels.as_ptr().add(start);
        // RGB reads 28 bytes for 8 pixels: stay inside the buffer, the rest goes through the padded tail.
        let readable = pixels.len() - start;
        let mut i = 0;
        while i + 8 <= w && (F != RGB || i * 3 + 28 <= readable) {
            group::<F>(base.add(i * bpp), y.add(i), cb.add(i), cr.add(i));
            i += 8;
        }
        while i < w {
            let mut tmp = [0u8; 32];
            let n = (w - i).min(8) * bpp;
            core::ptr::copy_nonoverlapping(base.add(i * bpp), tmp.as_mut_ptr(), n);
            group::<F>(tmp.as_ptr(), y.add(i), cb.add(i), cr.add(i));
            i += 8;
        }
        let fill = |d: *mut f32| {
            let last = d.add(w - 1).read();
            for x in w..pw {
                d.add(x).write(last);
            }
        };
        fill(y);
        if F != ALPHA {
            fill(cb);
            fill(cr);
        }
    }
}

/// `out[x] = mean of the 2x2 samples (a, b rows) at 2x, 2x + 1`, for `x < cw` (a multiple of 8).
#[inline]
#[target_feature(enable = "avx2,fma")]
unsafe fn halve(a: *const f32, b: *const f32, out: *mut f32, cw: usize) {
    unsafe {
        let q = _mm256_set1_ps(0.25);
        let mut x = 0;
        while x < cw {
            let s0 = _mm256_add_ps(_mm256_loadu_ps(a.add(2 * x)), _mm256_loadu_ps(b.add(2 * x)));
            let s1 = _mm256_add_ps(
                _mm256_loadu_ps(a.add(2 * x + 8)),
                _mm256_loadu_ps(b.add(2 * x + 8)),
            );
            // hadd leaves quads [s0 0-1, s1 0-1, s0 2-3, s1 2-3].
            let h = _mm256_castpd_ps(_mm256_permute4x64_pd::<0xD8>(_mm256_castps_pd(
                _mm256_hadd_ps(s0, s1),
            )));
            _mm256_storeu_ps(out.add(x), _mm256_mul_ps(h, q));
            x += 8;
        }
    }
}

// ---- driver -----------------------------------------------------------------------------------------------

/// `mode`: 0 grayscale, 1 4:4:4, 2 4:2:0. `pixels` holds at least `w * h` pixels of format `F`.
#[target_feature(enable = "avx2,fma")]
unsafe fn run<const F: u8, const M: u8>(w: usize, h: usize, pixels: &[u8]) -> Vec<u8> {
    unsafe {
        let mcu = if M == 2 { 16 } else { 8 };
        let pw = (w + mcu - 1) & !(mcu - 1);
        let cw = if M == 2 { pw / 2 } else { pw };
        let bpp = if F == RGB { 3 } else { 4 };
        let head = header(w, h, M);
        let mut buf = Vec::with_capacity(head.len() + w * h * bpp / 4 + 4096);
        buf.extend_from_slice(&head);
        let pos = buf.len();
        let mut enc = Enc {
            bits: Bits {
                buf,
                pos,
                acc: 0,
                n: 0,
            },
            pred: [0; 3],
        };

        let mut yp = anvil_platform::vec![0f32; mcu * pw];
        let (mut cbp, mut crp, mut tmp) = (Vec::new(), Vec::new(), Vec::new());
        if M != 0 {
            cbp = anvil_platform::vec![0f32; 8 * cw];
            crp = anvil_platform::vec![0f32; 8 * cw];
        }
        if M == 2 {
            tmp = anvil_platform::vec![0f32; 4 * pw];
        }
        let (yb, cbb, crb, tb) = (
            yp.as_mut_ptr(),
            cbp.as_mut_ptr(),
            crp.as_mut_ptr(),
            tmp.as_mut_ptr(),
        );
        let mut coef = [0i16; 64];
        let luma = if M == 0 { &RECIP_ALPHA } else { &RECIP_LUMA };

        let mut sy = 0;
        while sy < h {
            // Fill the strip.
            let row = |r: usize| (sy + r).min(h - 1);
            match M {
                0 => {
                    for r in 0..mcu {
                        convert_row::<F>(pixels, row(r), w, pw, yb.add(r * pw), yb, yb);
                    }
                }
                1 => {
                    for r in 0..8 {
                        convert_row::<F>(
                            pixels,
                            row(r),
                            w,
                            pw,
                            yb.add(r * pw),
                            cbb.add(r * pw),
                            crb.add(r * pw),
                        );
                    }
                }
                _ => {
                    for k in 0..8 {
                        convert_row::<F>(
                            pixels,
                            row(2 * k),
                            w,
                            pw,
                            yb.add(2 * k * pw),
                            tb,
                            tb.add(pw),
                        );
                        convert_row::<F>(
                            pixels,
                            row(2 * k + 1),
                            w,
                            pw,
                            yb.add((2 * k + 1) * pw),
                            tb.add(2 * pw),
                            tb.add(3 * pw),
                        );
                        halve(tb, tb.add(2 * pw), cbb.add(k * cw), cw);
                        halve(tb.add(pw), tb.add(3 * pw), crb.add(k * cw), cw);
                    }
                }
            }
            // Code the strip.
            for mx in 0..pw / mcu {
                enc.bits.ensure();
                if M == 2 {
                    let y0 = yb.add(mx * 16);
                    let nz = dct_quant(y0, pw, &RECIP_LUMA, &mut coef);
                    enc.block::<0>(&coef, nz);
                    let nz = dct_quant(y0.add(8), pw, &RECIP_LUMA, &mut coef);
                    enc.block::<0>(&coef, nz);
                    let nz = dct_quant(y0.add(8 * pw), pw, &RECIP_LUMA, &mut coef);
                    enc.block::<0>(&coef, nz);
                    let nz = dct_quant(y0.add(8 * pw + 8), pw, &RECIP_LUMA, &mut coef);
                    enc.block::<0>(&coef, nz);
                } else {
                    let nz = dct_quant(yb.add(mx * 8), pw, luma, &mut coef);
                    enc.block::<0>(&coef, nz);
                }
                if M != 0 {
                    let nz = dct_quant(cbb.add(mx * 8), cw, &RECIP_CHROMA, &mut coef);
                    enc.block::<1>(&coef, nz);
                    let nz = dct_quant(crb.add(mx * 8), cw, &RECIP_CHROMA, &mut coef);
                    enc.block::<2>(&coef, nz);
                }
            }
            sy += mcu;
        }
        enc.bits.finish(pos)
    }
}
