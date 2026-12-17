//! Y'CbCr 4:2:0 to RGBA (BT.601, 16..235 / 16..240 ranges). 16 pixels per step in `i16` lanes: luma and chroma
//! are scaled so that one `mulhi` per term gives the 8-bit-per-channel sum with 6 fractional bits
//! (`Y' = (Y - 16) << 6` times 1.16438, `Cb/Cr - 128` as `<< 8` times the coefficient / 4); no term or sum of the
//! legal 0..255 codes overflows except the final channel sums, where a saturating add only clips what the clamping
//! pack clips anyway. The result is `>> 6`. Two rows share the chroma terms. The scalar path (picture edges, odd
//! offsets) runs the same arithmetic.
#![allow(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "register-level kernel over raw row pointers; the invariants are on `convert`"
)]

use super::Planes;
use core::arch::x86_64::*;

// Fixed-point constants (x 2^16 for `mulhi`); see the module doc for the scalings.
const K_Y: i32 = 10773; // 255 / 219 - 1
const K_RV: i32 = 26149; // 1.59603 * 64 * 256
const K_BU: i32 = -32486; // 2.01723 * 64 * 256 - 65536 (the term is `u + mulhi(u, K_BU)`)
const K_GU: i32 = 6419; // 0.39176 * 64 * 256
const K_GV: i32 = 13320; // 0.81297 * 64 * 256

#[inline(always)]
fn sat(v: i32) -> i32 {
    v.clamp(-32768, 32767)
}

/// One pixel with the vector code's arithmetic.
#[inline(always)]
fn pixel(y: u8, cb: u8, cr: u8) -> [u8; 4] {
    let mulhi = |a: i32, k: i32| (a * k) >> 16;
    let ys = (i32::from(y) - 16) << 6;
    let yt = ys + mulhi(ys, K_Y) + 32;
    let u = (i32::from(cb) - 128) << 8;
    let v = (i32::from(cr) - 128) << 8;
    let rv = mulhi(v, K_RV);
    let bu = u + mulhi(u, K_BU);
    let gs = mulhi(u, K_GU) + mulhi(v, K_GV);
    let ch = |x: i32| (sat(x) >> 6).clamp(0, 255) as u8;
    [ch(yt + rv), ch(yt - gs), ch(yt + bu), 255]
}

/// Chroma lanes of 16 pixels from eight samples: `(u, v)` scaled `<< 8`, each sample twice.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn chroma16(cb: *const u8, cr: *const u8) -> (__m256i, __m256i) {
    let c128 = _mm256_set1_epi16(128);
    let up = |p: *const u8| {
        let c = unsafe { _mm_loadl_epi64(p.cast()) };
        let w = _mm256_cvtepu8_epi16(_mm_unpacklo_epi8(c, c));
        _mm256_slli_epi16::<8>(_mm256_sub_epi16(w, c128))
    };
    (up(cb), up(cr))
}

/// Eight packed pixels' worth of a channel to 16 bytes.
#[inline]
#[target_feature(enable = "avx2")]
fn pack16(v: __m256i) -> __m128i {
    let p = _mm256_packus_epi16(v, v);
    _mm256_castsi256_si128(_mm256_permute4x64_epi64::<0x08>(p))
}

/// Sixteen pixels of one row: `y` 16 luma samples, the chroma terms, `out` 64 bytes.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn row16(y: *const u8, rv: __m256i, gs: __m256i, bu: __m256i, out: *mut u8) {
    unsafe {
        let ys = _mm256_slli_epi16::<6>(_mm256_sub_epi16(
            _mm256_cvtepu8_epi16(_mm_loadu_si128(y.cast())),
            _mm256_set1_epi16(16),
        ));
        let yt = _mm256_add_epi16(
            _mm256_add_epi16(ys, _mm256_mulhi_epi16(ys, _mm256_set1_epi16(K_Y as i16))),
            _mm256_set1_epi16(32),
        );
        let r = pack16(_mm256_srai_epi16::<6>(_mm256_adds_epi16(yt, rv)));
        let g = pack16(_mm256_srai_epi16::<6>(_mm256_subs_epi16(yt, gs)));
        let b = pack16(_mm256_srai_epi16::<6>(_mm256_adds_epi16(yt, bu)));
        let a = _mm_set1_epi8(-1);
        let rg_lo = _mm_unpacklo_epi8(r, g);
        let rg_hi = _mm_unpackhi_epi8(r, g);
        let ba_lo = _mm_unpacklo_epi8(b, a);
        let ba_hi = _mm_unpackhi_epi8(b, a);
        let o = out.cast::<__m128i>();
        _mm_storeu_si128(o, _mm_unpacklo_epi16(rg_lo, ba_lo));
        _mm_storeu_si128(o.add(1), _mm_unpackhi_epi16(rg_lo, ba_lo));
        _mm_storeu_si128(o.add(2), _mm_unpacklo_epi16(rg_hi, ba_hi));
        _mm_storeu_si128(o.add(3), _mm_unpackhi_epi16(rg_hi, ba_hi));
    }
}

/// Converts `N` (1 or 2) rows sharing one chroma row: `w` pixels from `y[k]` into `out[k]`; `cb`/`cr` point at
/// the chroma samples of the first pixel, `odd` says that pixel is the second of its chroma pair.
///
/// # Safety
/// Every pointer is valid for its row (`w` luma samples, `(w + odd + 1) / 2` chroma samples, `4 * w` output
/// bytes).
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn convert<const N: usize>(
    y: [*const u8; N],
    cb: *const u8,
    cr: *const u8,
    out: [*mut u8; N],
    w: usize,
    odd: usize,
) {
    let mut i = 0;
    if odd == 1 {
        for k in 0..N {
            unsafe {
                out[k]
                    .cast::<[u8; 4]>()
                    .write_unaligned(pixel(*y[k], *cb, *cr))
            };
        }
        i = 1;
    }
    while i + 16 <= w {
        unsafe {
            let c = (i + odd) / 2;
            let (u, v) = chroma16(cb.add(c), cr.add(c));
            let bu = _mm256_add_epi16(u, _mm256_mulhi_epi16(u, _mm256_set1_epi16(K_BU as i16)));
            let rv = _mm256_mulhi_epi16(v, _mm256_set1_epi16(K_RV as i16));
            let gs = _mm256_add_epi16(
                _mm256_mulhi_epi16(u, _mm256_set1_epi16(K_GU as i16)),
                _mm256_mulhi_epi16(v, _mm256_set1_epi16(K_GV as i16)),
            );
            for k in 0..N {
                row16(y[k].add(i), rv, gs, bu, out[k].add(i * 4));
            }
        }
        i += 16;
    }
    while i < w {
        unsafe {
            let c = (i + odd) / 2;
            for k in 0..N {
                out[k].add(i * 4).cast::<[u8; 4]>().write_unaligned(pixel(
                    *y[k].add(i),
                    *cb.add(c),
                    *cr.add(c),
                ));
            }
        }
        i += 1;
    }
}

/// Picture rows `r0..r1` into `out` (whose first byte is row `r0`).
fn rows(p: &Planes, r0: usize, r1: usize, out: &mut [u8], stride: usize) {
    let w = p.y.width;
    let (odd_x, odd_y) = (usize::from(p.odd_x), usize::from(p.odd_y));
    let ptrs = |r: usize| {
        let c = (r + odd_y) / 2;
        (
            p.y.data[r * p.y.stride..][..w].as_ptr(),
            p.cb.data[c * p.cb.stride..][..p.cb.width].as_ptr(),
            p.cr.data[c * p.cr.stride..][..p.cr.width].as_ptr(),
        )
    };
    let dst = out.as_mut_ptr();
    let mut r = r0;
    // SAFETY: row `r` has `w` luma samples and the chroma row has `(w + odd_x + 1) / 2` (cropped planes); `out`
    // holds the rows `r0..r1` (`rows` is only called through `rgba`, which checked its length).
    unsafe {
        if (r + odd_y) % 2 == 1 && r < r1 {
            let (y, cb, cr) = ptrs(r);
            convert::<1>([y], cb, cr, [dst.add((r - r0) * stride)], w, odd_x);
            r += 1;
        }
        while r + 1 < r1 {
            let (y0, cb, cr) = ptrs(r);
            let y1 = p.y.data[(r + 1) * p.y.stride..][..w].as_ptr();
            convert::<2>(
                [y0, y1],
                cb,
                cr,
                [dst.add((r - r0) * stride), dst.add((r + 1 - r0) * stride)],
                w,
                odd_x,
            );
            r += 2;
        }
        if r < r1 {
            let (y, cb, cr) = ptrs(r);
            convert::<1>([y], cb, cr, [dst.add((r - r0) * stride)], w, odd_x);
        }
    }
}

/// Pixels below which the conversion stays on the calling thread (a thread start outweighs the work).
const PARALLEL_MIN: usize = 1 << 19;
/// Most threads one conversion uses (it is memory bound beyond that).
const MAX_THREADS: usize = 3;

pub fn rgba(p: &Planes, out: &mut [u8], stride: usize) {
    let (w, h) = (p.y.width, p.y.height);
    assert!(stride >= w * 4 && out.len() >= (h - 1) * stride + w * 4);
    let n = if w * h >= PARALLEL_MIN {
        anvil_platform::thread::available_parallelism().min(MAX_THREADS)
    } else {
        1
    };
    if n == 1 {
        return rows(p, 0, h, out, stride);
    }
    // Bands of whole chroma row pairs, so no two threads convert the same chroma row.
    let odd_y = usize::from(p.odd_y);
    let band = (h.div_ceil(n) + 1) & !1;
    anvil_platform::thread::scope(|s| {
        let mut rest = out;
        let mut r0 = 0;
        while r0 < h {
            let r1 = if r0 == 0 { band - odd_y } else { r0 + band }.min(h);
            let (cur, tail) = if r1 == h {
                (core::mem::take(&mut rest), &mut [][..])
            } else {
                rest.split_at_mut((r1 - r0) * stride)
            };
            rest = tail;
            if r1 == h {
                rows(p, r0, r1, cur, stride);
            } else {
                let p = *p;
                s.spawn("theora-rgba", move || rows(&p, r0, r1, cur, stride));
            }
            r0 = r1;
        }
    });
}
