//! The bitstream side of a data packet: coded block flags, macro block modes, motion vectors, block `qi`
//! indices, DCT tokens and DC prediction (Theora I sections 7.2 to 7.8), then the hand-off to
//! reconstruction and the loop filter.

use super::bits::BitReader;
use super::huff::{COEF, EOB, LUT_BITS, LUT_SIZE, SLOW, Tok, ZRUN, expand};
use super::tables::{DC_WEIGHTS, GROUP, MV_LUT, RFI, SCHEMES, ZZT};
use super::{Decoder, lf, recon};
use anvil_platform::bail;
use anvil_platform::error::Result;

/// Streams the bits of a run-length coded bit string (sections 7.2.1 and 7.2.2): a bit is only read from the
/// stream when the previous run is used up and one more bit is wanted.
struct Runs {
    bit: u32,
    left: u32,
    prev: u32,
    started: bool,
    long: bool,
}

impl Runs {
    fn new(long: bool) -> Self {
        Runs {
            bit: 0,
            left: 0,
            prev: 0,
            started: false,
            long,
        }
    }

    #[inline]
    fn next(&mut self, br: &mut BitReader) -> u32 {
        if self.left == 0 {
            self.run(br);
        }
        self.left -= 1;
        self.bit
    }

    /// The next run of equal bits, at most `max` long: `(bit, count)`.
    #[inline]
    fn take(&mut self, br: &mut BitReader, max: u32) -> (u32, u32) {
        if self.left == 0 {
            self.run(br);
        }
        let n = self.left.min(max);
        self.left -= n;
        (self.bit, n)
    }

    #[inline]
    fn run(&mut self, br: &mut BitReader) {
        if !self.started {
            self.bit = br.read(1);
            self.started = true;
        } else if self.long && self.prev == 4129 {
            self.bit = br.read(1);
        } else {
            self.bit ^= 1;
        }
        br.refill();
        let run = if self.long {
            const START: [u32; 7] = [1, 2, 4, 6, 10, 18, 34];
            const BITS: [u32; 7] = [0, 1, 1, 2, 3, 4, 12];
            let k = (br.peek(6) << 26).leading_ones();
            br.skip(if k == 6 { 6 } else { k + 1 });
            START[k as usize] + br.read(BITS[k as usize])
        } else {
            const START: [u32; 6] = [1, 3, 5, 7, 11, 15];
            const BITS: [u32; 6] = [1, 1, 1, 2, 2, 4];
            let k = (br.peek(5) << 27).leading_ones();
            br.skip(if k == 5 { 5 } else { k + 1 });
            START[k as usize] + br.read(BITS[k as usize])
        };
        self.left = run;
        self.prev = run;
    }
}

#[inline]
fn mv_component(br: &mut BitReader) -> i32 {
    br.refill();
    let e = MV_LUT[br.peek(8) as usize];
    br.skip(u32::from(e >> 8));
    i32::from(e & 0xff) - 32
}

/// One motion vector (section 7.5.1), in half luma pixels.
#[inline]
fn read_mv(br: &mut BitReader, direct: bool) -> [i32; 2] {
    if !direct {
        let x = mv_component(br);
        [x, mv_component(br)]
    } else {
        let mut v = [0; 2];
        for c in &mut v {
            let m = br.read(5) as i32;
            *c = if br.read(1) == 1 { -m } else { m };
        }
        v
    }
}

impl Decoder {
    /// Section 7.3, inter frames: fills `coded` and the coded block list (coded order).
    pub(super) fn read_coded_flags(&mut self, br: &mut BitReader) {
        let nsb = self.lay.nsb;
        let sb = &mut self.sb_state;
        // 0: no block coded, 1: all blocks coded, 2: partially coded.
        let mut runs = Runs::new(true);
        for s in &mut sb[..nsb] {
            *s = (runs.next(br) * 2) as u8;
        }
        let mut runs = Runs::new(true);
        for s in &mut sb[..nsb] {
            if *s == 0 {
                *s = runs.next(br) as u8;
            }
        }
        let mut runs = Runs::new(false);
        self.list.clear();
        let (order, start) = (&self.lay.order, &self.lay.sb_start);
        for (s, &state) in sb[..nsb].iter().enumerate() {
            let blocks = &order[start[s] as usize..start[s + 1] as usize];
            match state {
                0 => {}
                1 => {
                    for &f in blocks {
                        self.coded[f as usize] = 1;
                    }
                    self.list.extend_from_slice(blocks);
                }
                _ => {
                    let mut i = 0;
                    while i < blocks.len() {
                        let (bit, n) = runs.take(br, (blocks.len() - i) as u32);
                        let run = &blocks[i..i + n as usize];
                        if bit == 1 {
                            for &f in run {
                                self.coded[f as usize] = 1;
                            }
                            self.list.extend_from_slice(run);
                        }
                        i += n as usize;
                    }
                }
            }
        }
    }

    /// Section 7.4, inter frames: `mb_mode` per macro block raster.
    pub(super) fn read_modes(&mut self, br: &mut BitReader) {
        let scheme = br.read(3) as usize;
        let mut alpha = [0u8; 8];
        if scheme == 0 {
            for mode in 0..8u8 {
                alpha[br.read(3) as usize] = mode;
            }
        } else if scheme < 7 {
            alpha = SCHEMES[scheme - 1];
        }
        let bw = self.lay.planes[0].bw;
        for &[mb, f0] in &self.lay.mb_order {
            let (mb, f0) = (mb as usize, f0 as usize);
            let c = &self.coded;
            let any = c[f0] | c[f0 + 1] | c[f0 + bw] | c[f0 + bw + 1];
            self.mb_mode[mb] = if any == 0 {
                0
            } else if scheme == 7 {
                br.read(3) as u8
            } else {
                br.refill();
                let k = (br.peek(7) << 25).leading_ones();
                br.skip(if k == 7 { 7 } else { k + 1 });
                alpha[k as usize]
            };
        }
    }

    /// Section 7.5.2: per-block `mode` and `mv` (4:2:0).
    pub(super) fn read_mvs(&mut self, br: &mut BitReader) {
        let direct = br.read(1) == 1;
        let (mut last1, mut last2) = ([0i32; 2], [0i32; 2]);
        let bw = self.lay.planes[0].bw;
        let (cb, cr) = (self.lay.planes[1].base, self.lay.planes[2].base);
        for &[mb, f0] in &self.lay.mb_order {
            let (mb, f0) = (mb as usize, f0 as usize);
            let m = self.mb_mode[mb];
            if m == 0 {
                continue;
            }
            let luma = [f0, f0 + 1, f0 + bw, f0 + bw + 1];
            let chroma = [cb + mb, cr + mb];
            let mut mv = [0i32; 2];
            let mut own = [[0i32; 2]; 4];
            match m {
                7 => {
                    let mut last = [0; 2];
                    for (i, &f) in luma.iter().enumerate() {
                        if self.coded[f] != 0 {
                            own[i] = read_mv(br, direct);
                            last = own[i];
                        }
                    }
                    for c in 0..2 {
                        let s: i32 = own.iter().map(|v| v[c]).sum();
                        mv[c] = if s >= 0 {
                            (s + 2) >> 2
                        } else {
                            -((2 - s) >> 2)
                        };
                    }
                    last2 = last1;
                    last1 = last;
                }
                6 => mv = read_mv(br, direct),
                4 => {
                    mv = last2;
                    last2 = last1;
                    last1 = mv;
                }
                3 => mv = last1,
                2 => {
                    mv = read_mv(br, direct);
                    last2 = last1;
                    last1 = mv;
                }
                _ => {}
            }
            for (i, &f) in luma.iter().enumerate() {
                self.mode[f] = m;
                let v = if m == 7 { own[i] } else { mv };
                self.mv[f] = [v[0] as i8, v[1] as i8];
            }
            for f in chroma {
                self.mode[f] = m;
                self.mv[f] = [mv[0] as i8, mv[1] as i8];
            }
        }
    }

    /// Section 7.6: the `qi` index of every coded block (`qii`).
    pub(super) fn read_qii(&mut self, br: &mut BitReader) {
        if self.nqis == 1 {
            return;
        }
        for &f in &self.list {
            self.qii[f as usize] = 0;
        }
        for q in 0..self.nqis as u8 - 1 {
            let mut runs = Runs::new(true);
            for &f in &self.list {
                let qii = &mut self.qii[f as usize];
                if *qii == q {
                    *qii += runs.next(br) as u8;
                }
            }
        }
    }

    /// Selects each coded block's quantiser table: `frame_q[(qti * 3 + pli) * 3 + qii]`.
    pub(super) fn build_quant(&mut self) {
        for qii in 0..self.nqis {
            let qi = self.qis[qii] as usize;
            for qp in 0..6 {
                self.frame_q[qp * 3 + qii] = self.qz[qp * 64 + qi];
            }
        }
        let (p1, p2) = (self.lay.planes[1].base, self.lay.planes[2].base);
        for &f in &self.list {
            let f = f as usize;
            let pli = (f >= p1) as usize + (f >= p2) as usize;
            let qti = !self.intra && self.mode[f] != 1;
            let qii = if self.nqis == 1 {
                0
            } else {
                self.qii[f] as usize
            };
            self.qsel[f] = (((qti as usize) * 3 + pli) * 3 + qii) as u8;
        }
    }

    /// The reference frame (plus one) of every coded block; 0 for the others.
    pub(super) fn build_refs(&mut self) {
        if self.intra {
            self.rf.fill(1);
        } else {
            self.rf.fill(0);
            for &f in &self.list {
                self.rf[f as usize] = RFI[self.mode[f as usize] as usize] + 1;
            }
        }
    }

    /// Section 7.7.3: the tokens of every coded block, dequantised into `coef` (DC raw into `dc`: prediction
    /// comes first), `ncoef` the coefficient counts.
    #[allow(
        clippy::multiple_unsafe_ops_per_block,
        reason = "the token loop's pointer accesses share one invariant (block ids below `nblocks`), stated once"
    )]
    pub(super) fn read_tokens(&mut self, br: &mut BitReader) -> Result<()> {
        let Some(huff) = &self.huff else {
            bail!("no huffman tables");
        };
        let nl = self.lay.planes[1].base as u32;
        let list = &mut self.list;
        for &f in list.iter() {
            self.tis[f as usize] = 0;
            self.dc[f as usize] = 0;
        }
        let nblocks = self.lay.nblocks;
        debug_assert!(list.iter().all(|&f| (f as usize) < nblocks));
        let (tis, ncoef, qsel, dc) = (
            self.tis.as_mut_ptr(),
            self.ncoef.as_mut_ptr(),
            self.qsel.as_ptr(),
            self.dc.as_mut_ptr(),
        );
        let coef = self.coef.as_mut_ptr();
        let mut eobs = 0u32;
        let (mut hl, mut hc) = (0usize, 0usize);
        let mut len = list.len();
        for (ti, &group) in GROUP.iter().enumerate() {
            if ti < 2 {
                hl = br.read(4) as usize;
                hc = br.read(4) as usize;
            }
            if len == 0 {
                break;
            }
            let g = group as usize * 16;
            let (tl, tc) = (g + hl, g + hc);
            let lut_l = &huff.lut[tl * LUT_SIZE..(tl + 1) * LUT_SIZE];
            let lut_c = &huff.lut[tc * LUT_SIZE..(tc + 1) * LUT_SIZE];
            let mut w = 0;
            let mut r = 0;
            while r < len {
                // SAFETY: `r < len <= list.len()`; every id in the list is below `nblocks`, the length of
                // `tis`, `ncoef`, `qsel`, `dc` and (times 64) `coef`; `w <= r`.
                unsafe {
                    let f = *list.get_unchecked(r);
                    r += 1;
                    let fi = f as usize;
                    if *tis.add(fi) as usize != ti {
                        *list.get_unchecked_mut(w) = f;
                        w += 1;
                        continue;
                    }
                    *ncoef.add(fi) = ti as u8;
                    if eobs > 0 {
                        eobs -= 1;
                        continue;
                    }
                    br.refill();
                    let (lut, tab) = if f < nl { (lut_l, tl) } else { (lut_c, tc) };
                    let e = *lut.get_unchecked(br.peek(LUT_BITS) as usize);
                    let kind = (e >> 5) & 7;
                    let (kind, run, val) = if kind >= COEF {
                        br.skip(e & 31);
                        (kind, (e >> 8) & 0xff, (e as i32) >> 16)
                    } else {
                        let (token, n) = if kind == SLOW {
                            ((e >> 8) & 0xff, e & 31)
                        } else {
                            huff.walk(tab, br.peek(32))
                        };
                        br.skip(n);
                        match expand(token, |n| br.read(n)) {
                            Tok::Coef { run, val } => (COEF, run, val),
                            Tok::Zrun(n) => (ZRUN, 0, n as i32),
                            Tok::Eob(n) => (EOB, 0, n as i32),
                        }
                    };
                    match kind {
                        COEF => {
                            let idx = ti + run as usize;
                            if idx > 63 {
                                bail!("coefficient index past 63");
                            }
                            if idx == 0 {
                                *dc.add(fi) = val as i16;
                            } else {
                                let q = self
                                    .frame_q
                                    .get_unchecked(*qsel.add(fi) as usize)
                                    .get_unchecked(idx);
                                *coef.add(fi * 64 + ZZT[idx] as usize) =
                                    (val * i32::from(*q)) as i16;
                            }
                            *ncoef.add(fi) = idx as u8 + 1;
                            if idx < 63 {
                                *tis.add(fi) = idx as u8 + 1;
                                *list.get_unchecked_mut(w) = f;
                                w += 1;
                            }
                        }
                        ZRUN => {
                            let nt = ti + val as usize;
                            if nt > 64 {
                                bail!("zero run past coefficient 63");
                            }
                            if nt < 64 {
                                *tis.add(fi) = nt as u8;
                                *list.get_unchecked_mut(w) = f;
                                w += 1;
                            }
                        }
                        _ => {
                            let n = if val == 0 {
                                (w + 1 + (len - r)) as u32
                            } else {
                                val as u32
                            };
                            eobs = n - 1;
                        }
                    }
                }
            }
            len = w;
        }
        Ok(())
    }

    /// Section 7.8: adds the predicted DC to every coded block's DC residual, plane by plane in raster order.
    pub(super) fn undo_dc_prediction(&mut self) {
        let rf = &self.rf;
        let dc = &mut self.dc;
        for g in self.lay.planes {
            let mut last = [0i32; 3];
            for by in 0..g.bh {
                let row = g.base + by * g.bw;
                for bx in 0..g.bw {
                    let f = row + bx;
                    let r = rf[f];
                    if r == 0 {
                        continue;
                    }
                    // L, DL, D, DR; a neighbour counts when coded with the same reference frame.
                    let up = f.wrapping_sub(g.bw);
                    let mut mask = 0;
                    let mut v = [0i32; 4];
                    if bx > 0 {
                        if rf[f - 1] == r {
                            mask |= 1;
                            v[0] = i32::from(dc[f - 1]);
                        }
                        if by > 0 && rf[up - 1] == r {
                            mask |= 2;
                            v[1] = i32::from(dc[up - 1]);
                        }
                    }
                    if by > 0 {
                        if rf[up] == r {
                            mask |= 4;
                            v[2] = i32::from(dc[up]);
                        }
                        if bx + 1 < g.bw && rf[up + 1] == r {
                            mask |= 8;
                            v[3] = i32::from(dc[up + 1]);
                        }
                    }
                    let pred = if mask == 0 {
                        last[r as usize - 1]
                    } else {
                        let (wt, sh) = DC_WEIGHTS[mask];
                        let s = wt[0] * v[0] + wt[1] * v[1] + wt[2] * v[2] + wt[3] * v[3];
                        // Division by 2^sh truncating toward zero.
                        let mut p = (s + ((s >> 31) & ((1 << sh) - 1))) >> sh;
                        if mask & 7 == 7 {
                            if (p - v[2]).abs() > 128 {
                                p = v[2];
                            } else if (p - v[0]).abs() > 128 {
                                p = v[0];
                            } else if (p - v[1]).abs() > 128 {
                                p = v[1];
                            }
                        }
                        p
                    };
                    let d = (i32::from(dc[f]) + pred) as i16;
                    dc[f] = d;
                    last[r as usize - 1] = i32::from(d);
                }
            }
        }
    }

    /// Section 7.9: every block of frame buffer `cur`.
    pub(super) fn reconstruct(&mut self, cur: usize) {
        let mut dcq = [0u16; 6];
        for (p, d) in dcq.iter_mut().enumerate() {
            *d = self.qdc[p][self.qis[0] as usize];
        }
        let planes = self.lay.planes;
        let mut cur_p = [core::ptr::null_mut(); 3];
        let mut prev_p = [core::ptr::null(); 3];
        let mut gold_p = [core::ptr::null(); 3];
        for p in 0..3 {
            cur_p[p] = self.frames[cur].planes[p].as_mut_ptr();
            prev_p[p] = self.frames[self.prev].planes[p].as_ptr();
            gold_p[p] = self.frames[self.golden].planes[p].as_ptr();
        }
        let job = recon::Job {
            planes,
            cur: cur_p,
            prev: prev_p,
            gold: gold_p,
            coded: self.coded.as_ptr(),
            mode: self.mode.as_ptr(),
            mv: self.mv.as_ptr(),
            dc: self.dc.as_ptr(),
            coef: self.coef.as_mut_ptr(),
            ncoef: self.ncoef.as_ptr(),
            dcq,
            intra: self.intra,
        };
        for p in 0..3 {
            // SAFETY: the pointers are the live buffers of `self`; `cur` differs from `prev` and `golden`;
            // `coded`, `mode`, `mv`, `ncoef` and `dc` have one entry per block id, `coef` 64 per block id.
            unsafe { job.run(p) };
        }
    }

    /// Section 7.10 on frame buffer `cur`.
    pub(super) fn filter_loop(&mut self, cur: usize) {
        let lim = self.lflims[self.qis[0] as usize];
        if lim == 0 {
            return;
        }
        let planes = self.lay.planes;
        for p in 0..3 {
            let job = lf::Job {
                g: planes[p],
                plane: self.frames[cur].planes[p].as_mut_ptr(),
                coded: self.coded.as_ptr(),
                lim: i16::from(lim),
            };
            // SAFETY: `plane` is the live plane buffer of the geometry `g`; `coded` has one entry per block id.
            unsafe { job.run() };
        }
    }
}
