//! Block reconstruction (Theora I sections 7.9.1 to 7.9.4): the predictor (constant 128, whole or half pixel
//! motion compensation), the dequantised iDCT and the clamped sum, eight pixels (one row of a block) per
//! 128-bit register. The iDCT works on `i16` lanes with wrapping adds and `mulhi` for the 16-bit
//! constants, which is exactly the specification's truncating arithmetic.
#![allow(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "register-level kernels over raw plane pointers; the invariants are on `Job` and `run`"
)]

use super::Geom;
use super::tables::RFI;
use core::arch::x86_64::*;

/// One packet's reconstruction inputs. All pointers are live for the job; `cur` is a buffer distinct from `prev`
/// and `gold`; `coded`, `mode`, `mv`, `ncoef` have an entry per block id and `coef` 64 per block id.
pub struct Job {
    pub planes: [Geom; 3],
    pub cur: [*mut u8; 3],
    pub prev: [*const u8; 3],
    pub gold: [*const u8; 3],
    pub coded: *const u8,
    pub mode: *const u8,
    pub mv: *const [i8; 2],
    pub dc: *const i16,
    pub coef: *mut i16,
    pub ncoef: *const u8,
    /// The DC quantiser of the packet's first `qi`, by `qti * 3 + pli`.
    pub dcq: [u16; 6],
    pub intra: bool,
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn load8(p: *const u8) -> __m128i {
    unsafe { _mm_loadl_epi64(p.cast()) }
}

#[inline]
#[target_feature(enable = "avx2")]
unsafe fn store8(p: *mut u8, v: __m128i) {
    unsafe { _mm_storel_epi64(p.cast(), v) }
}

/// `x * C >> 16` for the unsigned constant `C`.
#[inline]
#[target_feature(enable = "avx2")]
fn mulc<const C: i32>(x: __m128i) -> __m128i {
    if C < 32768 {
        _mm_mulhi_epi16(x, _mm_set1_epi16(C as i16))
    } else {
        // x * C = x * (C - 65536) + (x << 16)
        _mm_add_epi16(_mm_mulhi_epi16(x, _mm_set1_epi16((C - 65536) as i16)), x)
    }
}

/// The 1D inverse DCT of section 7.9.3.1 on eight lanes at once: `y[i]` holds coefficient `i` of each lane.
#[inline]
#[target_feature(enable = "avx2")]
fn idct8(y: [__m128i; 8]) -> [__m128i; 8] {
    const C1: i32 = 64277;
    const C2: i32 = 60547;
    const C3: i32 = 54491;
    const C4: i32 = 46341;
    const C5: i32 = 36410;
    const C6: i32 = 25080;
    const C7: i32 = 12785;
    let add = _mm_add_epi16;
    let sub = _mm_sub_epi16;
    let t0 = mulc::<C4>(add(y[0], y[4]));
    let t1 = mulc::<C4>(sub(y[0], y[4]));
    let t2 = sub(mulc::<C6>(y[2]), mulc::<C2>(y[6]));
    let t3 = add(mulc::<C2>(y[2]), mulc::<C6>(y[6]));
    let t4 = sub(mulc::<C7>(y[1]), mulc::<C1>(y[7]));
    let t5 = sub(mulc::<C3>(y[5]), mulc::<C5>(y[3]));
    let t6 = add(mulc::<C5>(y[5]), mulc::<C3>(y[3]));
    let t7 = add(mulc::<C1>(y[1]), mulc::<C7>(y[7]));
    let r = add(t4, t5);
    let t5 = mulc::<C4>(sub(t4, t5));
    let t4 = r;
    let r = add(t7, t6);
    let t6 = mulc::<C4>(sub(t7, t6));
    let t7 = r;
    let r = add(t0, t3);
    let t3 = sub(t0, t3);
    let t0 = r;
    let r = add(t1, t2);
    let t2 = sub(t1, t2);
    let t1 = r;
    let r = add(t6, t5);
    let t5 = sub(t6, t5);
    let t6 = r;
    [
        add(t0, t7),
        add(t1, t6),
        add(t2, t5),
        add(t3, t4),
        sub(t3, t4),
        sub(t2, t5),
        sub(t1, t6),
        sub(t0, t7),
    ]
}

#[inline]
#[target_feature(enable = "avx2")]
fn transpose8(r: [__m128i; 8]) -> [__m128i; 8] {
    let a0 = _mm_unpacklo_epi16(r[0], r[1]);
    let a1 = _mm_unpackhi_epi16(r[0], r[1]);
    let a2 = _mm_unpacklo_epi16(r[2], r[3]);
    let a3 = _mm_unpackhi_epi16(r[2], r[3]);
    let a4 = _mm_unpacklo_epi16(r[4], r[5]);
    let a5 = _mm_unpackhi_epi16(r[4], r[5]);
    let a6 = _mm_unpacklo_epi16(r[6], r[7]);
    let a7 = _mm_unpackhi_epi16(r[6], r[7]);
    let b0 = _mm_unpacklo_epi32(a0, a2);
    let b1 = _mm_unpackhi_epi32(a0, a2);
    let b2 = _mm_unpacklo_epi32(a1, a3);
    let b3 = _mm_unpackhi_epi32(a1, a3);
    let b4 = _mm_unpacklo_epi32(a4, a6);
    let b5 = _mm_unpackhi_epi32(a4, a6);
    let b6 = _mm_unpacklo_epi32(a5, a7);
    let b7 = _mm_unpackhi_epi32(a5, a7);
    [
        _mm_unpacklo_epi64(b0, b4),
        _mm_unpackhi_epi64(b0, b4),
        _mm_unpacklo_epi64(b1, b5),
        _mm_unpackhi_epi64(b1, b5),
        _mm_unpacklo_epi64(b2, b6),
        _mm_unpackhi_epi64(b2, b6),
        _mm_unpacklo_epi64(b3, b7),
        _mm_unpackhi_epi64(b3, b7),
    ]
}

/// The residual rows (row `r` counted from the bottom of the block) of the block whose transposed dequantised
/// AC coefficients are at `coef` (slot 0 holds zero and takes `dc`), and zeroes the coefficients.
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn idct_block(coef: *mut i16, dc: i16) -> [__m128i; 8] {
    let z = _mm_setzero_si128();
    let mut v = [z; 8];
    for (c, v) in v.iter_mut().enumerate() {
        unsafe {
            *v = _mm_loadu_si128(coef.add(c * 8).cast());
            _mm_storeu_si128(coef.add(c * 8).cast(), z);
        }
    }
    v[0] = _mm_insert_epi16::<0>(v[0], i32::from(dc));
    // Row pass (lanes are rows), transpose, column pass; the final `(x + 8) >> 4` is a rounding multiply.
    let mut x = idct8(transpose8(idct8(v)));
    let k = _mm_set1_epi16(2048);
    for r in &mut x {
        *r = _mm_mulhrs_epi16(*r, k);
    }
    x
}

/// `pred + res` clamped to a byte, row by row; stored row `j` (top first) takes residual row `7 - j`. `M`: 0 the
/// constant 128, 1 the block at `p1`, 2 the floor average of the blocks at `p1` and `p2` (row stride `ps`).
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn store<const M: u8>(
    dst: *mut u8,
    stride: usize,
    p1: *const u8,
    p2: *const u8,
    ps: usize,
    res: &[__m128i; 8],
) {
    let ones = _mm_set1_epi8(1);
    for j in 0..8 {
        let pred = unsafe {
            match M {
                0 => _mm_set1_epi8(-128),
                1 => load8(p1.add(j * ps)),
                _ => {
                    let a = load8(p1.add(j * ps));
                    let b = load8(p2.add(j * ps));
                    _mm_sub_epi8(_mm_avg_epu8(a, b), _mm_and_si128(_mm_xor_si128(a, b), ones))
                }
            }
        };
        let s = _mm_adds_epi16(_mm_cvtepu8_epi16(pred), res[7 - j]);
        unsafe { store8(dst.add(j * stride), _mm_packus_epi16(s, s)) };
    }
}

/// Eight rows of `n` bytes.
#[inline(always)]
unsafe fn copy_rows(src: *const u8, dst: *mut u8, stride: usize, n: usize) {
    unsafe {
        if n == stride {
            core::ptr::copy_nonoverlapping(src, dst, 8 * stride);
        } else {
            for r in 0..8 {
                core::ptr::copy_nonoverlapping(src.add(r * stride), dst.add(r * stride), n);
            }
        }
    }
}

/// The pixel offsets of a motion vector component `v` (the units of `k` per pixel; whole pixels truncated
/// toward zero, and away from zero for the second tap of a half-pel predictor).
#[inline(always)]
fn taps(v: i32, k: i32) -> (i32, i32) {
    let away = if v >= 0 {
        (v + k - 1) / k
    } else {
        -((k - 1 - v) / k)
    };
    (v / k, away)
}

/// The 8 x 8 block at `(x, y)` of the `w x h` plane with the coordinates clamped into it (section 7.9.1.2).
#[cold]
#[inline(never)]
unsafe fn gather(plane: *const u8, w: usize, h: usize, x: i32, y: i32, out: &mut [u8; 64]) {
    for j in 0..8 {
        let ry = (y + j as i32).clamp(0, h as i32 - 1) as usize;
        for i in 0..8 {
            let rx = (x + i as i32).clamp(0, w as i32 - 1) as usize;
            out[j * 8 + i] = unsafe { *plane.add(ry * w + rx) };
        }
    }
}

impl Job {
    /// Reconstructs plane `pli`: coded blocks predicted and reconstructed, uncoded ones copied from the previous
    /// frame.
    ///
    /// # Safety
    /// The pointers of the job are valid for the whole frame.
    #[target_feature(enable = "avx2")]
    pub unsafe fn run(&self, pli: usize) {
        let g = &self.planes[pli];
        let stride = g.w;
        let (cur, prev) = (self.cur[pli], self.prev[pli]);
        for by in 0..g.bh {
            let top = g.h - 8 - 8 * by;
            let row = top * stride;
            let fb = g.base + by * g.bw;
            let mut bx = 0;
            while bx < g.bw {
                unsafe {
                    if *self.coded.add(fb + bx) == 0 {
                        let s = bx;
                        while bx < g.bw && *self.coded.add(fb + bx) == 0 {
                            bx += 1;
                        }
                        copy_rows(
                            prev.add(row + s * 8),
                            cur.add(row + s * 8),
                            stride,
                            (bx - s) * 8,
                        );
                    } else {
                        self.block(pli, bx, top, fb + bx, cur.add(row + bx * 8));
                        bx += 1;
                    }
                }
            }
        }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn block(&self, pli: usize, bx: usize, top: usize, f: usize, dst: *mut u8) {
        let g = &self.planes[pli];
        let stride = g.w;
        unsafe {
            let mode = if self.intra { 1 } else { *self.mode.add(f) } as usize;
            let c = self.coef.add(f * 64);
            let dc = i32::from(*self.dc.add(f));
            let dcm = i32::from(self.dcq[usize::from(mode != 1) * 3 + pli]);
            let res = if *self.ncoef.add(f) < 2 {
                [_mm_set1_epi16(((dc * dcm + 15) >> 5) as i16); 8]
            } else {
                idct_block(c, (dc * dcm) as i16)
            };
            if mode == 1 {
                store::<0>(dst, stride, dst, dst, 0, &res);
                return;
            }
            let refp = if RFI[mode] == 1 {
                self.prev[pli]
            } else {
                self.gold[pli]
            };
            let mv = *self.mv.add(f);
            // Half luma pixels; chroma planes are subsampled in both axes, so the same units are
            // quarter pixels there. The plane's vertical axis points down.
            let k = if pli == 0 { 2 } else { 4 };
            let (vx, vy) = (i32::from(mv[0]), -i32::from(mv[1]));
            let (x0, y0) = ((bx * 8) as i32, top as i32);
            let ((x1, x2), (y1, y2)) = (taps(vx, k), taps(vy, k));
            let (x1, x2, y1, y2) = (x0 + x1, x0 + x2, y0 + y1, y0 + y2);
            let (wl, hl) = ((g.w - 8) as u32, (g.h - 8) as u32);
            let inside =
                (x1 as u32) <= wl && (x2 as u32) <= wl && (y1 as u32) <= hl && (y2 as u32) <= hl;
            let same = x1 == x2 && y1 == y2;
            if inside {
                let p1 = refp.add(y1 as usize * stride + x1 as usize);
                if same {
                    store::<1>(dst, stride, p1, p1, stride, &res);
                } else {
                    let p2 = refp.add(y2 as usize * stride + x2 as usize);
                    store::<2>(dst, stride, p1, p2, stride, &res);
                }
            } else {
                let mut t1 = [0u8; 64];
                gather(refp, g.w, g.h, x1, y1, &mut t1);
                if same {
                    store::<1>(dst, stride, t1.as_ptr(), t1.as_ptr(), 8, &res);
                } else {
                    let mut t2 = [0u8; 64];
                    gather(refp, g.w, g.h, x2, y2, &mut t2);
                    store::<2>(dst, stride, t1.as_ptr(), t2.as_ptr(), 8, &res);
                }
            }
        }
    }
}
