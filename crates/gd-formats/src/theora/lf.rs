//! The loop filter (Theora I section 7.10) in the specification's block order: per coded block in raster
//! order its left edge, its bottom edge, then its right and top edges where the neighbour is not coded (those
//! edges are the neighbour's own left/bottom edges otherwise). Edges overlap at block corners, so the order
//! is part of the result; each edge is eight pixels in lanes. The plane is stored top row first: the
//! spec's "up" (increasing y) is a decreasing row here, so the four taps `p0..p3` of a horizontal edge are
//! rows `e + 1, e, e - 1, e - 2`.
#![allow(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "register-level kernels over raw plane pointers; the invariants are on `Job`"
)]

use super::Geom;
use core::arch::x86_64::*;

/// The planes' geometry and pointers; `coded` has an entry per block id, `plane` is `g.w * g.h` bytes.
pub struct Job {
    pub g: Geom,
    pub plane: *mut u8,
    pub coded: *const u8,
    /// `LFLIMS[qi0]`, nonzero.
    pub lim: i16,
}

/// The loop filter response `lflim(r, l)` of section 7.10 for eight `i16` lanes: `sign(r) * max(0, l - ||r| - l|)`.
#[inline]
#[target_feature(enable = "avx2")]
fn lflim16(r: __m128i, l: __m128i) -> __m128i {
    let a = _mm_abs_epi16(r);
    let t = _mm_max_epi16(
        _mm_setzero_si128(),
        _mm_sub_epi16(l, _mm_abs_epi16(_mm_sub_epi16(a, l))),
    );
    _mm_sign_epi16(t, r)
}

#[inline]
#[target_feature(enable = "avx2")]
fn lflim32(r: __m256i, l: __m256i) -> __m256i {
    let a = _mm256_abs_epi32(r);
    let t = _mm256_max_epi32(
        _mm256_setzero_si256(),
        _mm256_sub_epi32(l, _mm256_abs_epi32(_mm256_sub_epi32(a, l))),
    );
    _mm256_sign_epi32(t, r)
}

/// An edge between rows: eight columns from `col`, the taps at rows `e + 1, e, e - 1, e - 2`; `e` and `e - 1`
/// change.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn hedge(col: *mut u8, stride: usize, e: usize, l: __m128i) {
    unsafe {
        let row = |r: usize| _mm_cvtepu8_epi16(_mm_loadl_epi64(col.add(r * stride).cast()));
        let (p0, p1, p2, p3) = (row(e + 1), row(e), row(e - 1), row(e - 2));
        let d = _mm_sub_epi16(p2, p1);
        let s = _mm_add_epi16(_mm_sub_epi16(p0, p3), _mm_add_epi16(d, _mm_add_epi16(d, d)));
        let r = _mm_srai_epi16(_mm_add_epi16(s, _mm_set1_epi16(4)), 3);
        let f = lflim16(r, l);
        let n1 = _mm_packus_epi16(_mm_add_epi16(p1, f), p1);
        let n2 = _mm_packus_epi16(_mm_sub_epi16(p2, f), p2);
        _mm_storel_epi64(col.add(e * stride).cast(), n1);
        _mm_storel_epi64(col.add((e - 1) * stride).cast(), n2);
    }
}

/// An edge between columns: eight rows from `p`, which points at the tap `p0`; `p1` and `p2` change.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn vedge(p: *mut u8, stride: usize, l: __m256i) {
    unsafe {
        let ld = |r: usize| p.add(r * stride).cast::<i32>().read_unaligned();
        let v = _mm256_setr_epi32(ld(0), ld(1), ld(2), ld(3), ld(4), ld(5), ld(6), ld(7));
        let m = _mm256_set1_epi32(0xff);
        let a = _mm256_and_si256(v, m);
        let b = _mm256_and_si256(_mm256_srli_epi32::<8>(v), m);
        let c = _mm256_and_si256(_mm256_srli_epi32::<16>(v), m);
        let d = _mm256_srli_epi32::<24>(v);
        let t = _mm256_sub_epi32(c, b);
        let s = _mm256_add_epi32(
            _mm256_sub_epi32(a, d),
            _mm256_add_epi32(t, _mm256_add_epi32(t, t)),
        );
        let r = _mm256_srai_epi32::<3>(_mm256_add_epi32(s, _mm256_set1_epi32(4)));
        let f = lflim32(r, l);
        let zero = _mm256_setzero_si256();
        let lim = _mm256_set1_epi32(255);
        let b2 = _mm256_min_epi32(_mm256_max_epi32(_mm256_add_epi32(b, f), zero), lim);
        let c2 = _mm256_min_epi32(_mm256_max_epi32(_mm256_sub_epi32(c, f), zero), lim);
        let o = _mm256_or_si256(
            _mm256_or_si256(a, _mm256_slli_epi32::<8>(b2)),
            _mm256_or_si256(_mm256_slli_epi32::<16>(c2), _mm256_slli_epi32::<24>(d)),
        );
        let mut out = [0i32; 8];
        _mm256_storeu_si256(out.as_mut_ptr().cast(), o);
        for (r, v) in out.iter().enumerate() {
            p.add(r * stride).cast::<i32>().write_unaligned(*v);
        }
    }
}

impl Job {
    /// # Safety
    /// The pointers of the job are valid.
    #[target_feature(enable = "avx2")]
    pub unsafe fn run(&self) {
        let g = &self.g;
        let stride = g.w;
        let l16 = _mm_set1_epi16(self.lim);
        let l32 = _mm256_set1_epi32(i32::from(self.lim));
        for by in 0..g.bh {
            let top = g.h - 8 - 8 * by;
            for bx in 0..g.bw {
                let f = g.base + by * g.bw + bx;
                unsafe {
                    if *self.coded.add(f) == 0 {
                        continue;
                    }
                    let x = bx * 8;
                    let at = self.plane.add(top * stride + x);
                    if bx > 0 {
                        vedge(at.sub(2), stride, l32);
                    }
                    if by > 0 {
                        hedge(self.plane.add(x), stride, top + 8, l16);
                    }
                    if bx + 1 < g.bw && *self.coded.add(f + 1) == 0 {
                        vedge(at.add(6), stride, l32);
                    }
                    if by + 1 < g.bh && *self.coded.add(f + g.bw) == 0 {
                        hedge(self.plane.add(x), stride, top, l16);
                    }
                }
            }
        }
    }
}
