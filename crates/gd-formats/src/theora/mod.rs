//! Theora I video decoder (packet level), written from the Theora I specification (June 2017).
//!
//! The caller demuxes (Ogg, appendix A of the specification) and feeds packets: [`Decoder::decode_header`] for
//! the three header packets, then [`Decoder::decode_frame`] per data packet (a zero-length packet is a duplicate
//! frame). [`Decoder::picture_rgba`] converts the picture to RGBA and does nothing for a
//! [`FrameKind::Duplicate`], so the caller can keep what it showed.
//!
//! Layout. Planes are stored top row first (what consumers want), the block grid bottom row first (the format's
//! coordinate system): block `(bx, by)` of a plane covers stored rows `h - 8 * (by + 1) ..`, and the motion
//! vectors' vertical component is negated on the way. Blocks are addressed by one raster id (plane 0 raster, then
//! plane 1, then plane 2); the format's "coded order" (super block raster, Hilbert curve inside) is only the id
//! list `Layout::order`. Planes have no border: a motion vector that reaches outside the plane goes through a
//! clamped gather (cold), everything else reads the reference in place. Three frame buffers; a packet decodes
//! into the one that is neither previous nor golden, so an error leaves the picture as it was.
//!
//! Decode. Per packet: coded flags and modes, motion vectors, block `qi` indices, tokens, DC prediction,
//! reconstruction (motion compensation and iDCT in 16-bit lanes), loop filter. The tokens are decoded pass by
//! pass over the list of blocks still open (the format interleaves the blocks per token index) and dequantised on
//! the spot into the transposed coefficient layout the iDCT reads; one Huffman lookup resolves token, extra bits
//! and sign when they fit 10 bits. The iDCT, the half-pel predictor and the loop filter are bit exact to the
//! specification (including the "coefficient count < 2" DC-only shortcut, which is not the full transform
//! of a block with zeros, and the loop filter's block order, which is part of the result). The loop filter is
//! skipped for a zero limit. Reconstruction and the loop filter run on the calling thread;
//! [`Decoder::picture_rgba`] uses up to three threads for pictures from 512 K pixels.
//!
//! Output colour. BT.601 limited range (Rec. 470M and 470BG share the matrix; an undefined or reserved colour
//! space byte is read the same), chroma replicated to the luma grid (box filter, section 4.4), alpha 255, in
//! 16-bit fixed point.
//!
//! Limits and fail-closed behaviour. Only the 4:2:0 pixel format is decoded (4:2:2 and 4:4:4 are rejected at the
//! identification header, as are the reserved format and versions other than 3.2.x). A frame above `max_pixels`,
//! a zero frame rate, a picture region outside the frame, more than 384 base matrices, malformed quantiser
//! ranges, and Huffman trees over 32 codes or 32 bits fail the headers. A data packet with an out-of-range token
//! index, or a header packet, fails with an error; one that ends early is decoded with zero bits for the rest.
//! The comment header is checked for its type only. Run lengths that overshoot the number of flags they cover
//! (invalid streams) are not detected; the surplus is ignored. Nothing is post-processed.
//!
//! Time. Frame `n` (0-based, counted from the first data packet) ends at `(n + 1) * frd / frn` seconds
//! ([`Decoder::frame_time`]); [`Decoder::resync`] adopts a granule position.

mod bits;
mod color;
mod frame;
mod huff;
mod lf;
mod recon;
mod tables;

use anvil_platform::error::Result;
use anvil_platform::vec::Vec;
use anvil_platform::{bail, ensure};

use bits::BitReader;
use huff::Huff;

/// What a data packet did to the picture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    /// A key frame: every block coded without prediction; the golden and the previous frame.
    Intra,
    /// A predicted frame.
    Inter,
    /// No block changed (a zero-length packet, or a frame without coded blocks): the picture is the same.
    Duplicate,
}

/// The identification header fields the decoder uses (section 6.2).
#[derive(Default)]
struct Info {
    /// The coded frame size in pixels (multiples of 16).
    frame_width: u32,
    frame_height: u32,
    /// The displayed picture inside the frame; `pic_y` counts from the bottom of the frame.
    pic_width: u32,
    pic_height: u32,
    pic_x: u32,
    pic_y: u32,
    /// Frames per second as the fraction `fps_num / fps_den`.
    fps_num: u32,
    fps_den: u32,
    /// The granule position's key frame shift.
    kfg_shift: u8,
    /// The bitstream revision (3.2.`vrev`); below 1 granule positions count frame indices, not frames.
    vrev: u8,
}

/// One plane of the picture region: `height` rows of `width` bytes, `stride` apart, top row first.
#[derive(Clone, Copy)]
pub(crate) struct Plane<'a> {
    pub data: &'a [u8],
    pub width: usize,
    pub height: usize,
    pub stride: usize,
}

/// The cropped Y'CbCr picture (4:2:0: chroma planes are `(w + 1) / 2` by `(h + 1) / 2` of the picture, aligned
/// to the frame's chroma grid, so chroma column 0 is the frame column `pic_x / 2`).
#[derive(Clone, Copy)]
pub(crate) struct Planes<'a> {
    pub y: Plane<'a>,
    pub cb: Plane<'a>,
    pub cr: Plane<'a>,
    /// Whether the picture's first column / row is the second of a chroma pair (odd offsets).
    pub odd_x: bool,
    pub odd_y: bool,
}

/// Geometry of one color plane.
#[derive(Clone, Copy, Default)]
pub(crate) struct Geom {
    /// Pixels.
    pub w: usize,
    pub h: usize,
    /// Blocks.
    pub bw: usize,
    pub bh: usize,
    /// Id of the plane's first block.
    pub base: usize,
    pub sbw: usize,
    pub sbh: usize,
}

#[derive(Default)]
pub(crate) struct Layout {
    pub planes: [Geom; 3],
    pub nblocks: usize,
    pub nsb: usize,
    pub nmb: usize,
    /// Block ids in coded order.
    pub order: Vec<u32>,
    /// `order[sb_start[s]..sb_start[s + 1]]` are the blocks of super block `s`.
    pub sb_start: Vec<u32>,
    /// Macro blocks in coded order: the raster (`y * mb_w + x`) and the id of the lower-left luma block.
    pub mb_order: Vec<[u32; 2]>,
}

pub(crate) struct FrameBuf {
    pub planes: [Vec<u8>; 3],
}

pub struct Decoder {
    max_pixels: u64,
    /// 0 awaiting the identification header, 1 the comment, 2 the setup, 3 ready for data packets.
    stage: u8,
    info: Info,
    lflims: [u8; 64],
    /// `[qti * 3 + pli][qi]`: the DC quantiser.
    qdc: [[u16; 64]; 6],
    /// `[(qti * 3 + pli) * 64 + qi]`: the quantisers in zig-zag order, entry 0 = 1 (DC is dequantised after
    /// prediction).
    qz: Vec<[u16; 64]>,
    huff: Option<Huff>,
    lay: Layout,
    frames: [FrameBuf; 3],
    prev: usize,
    golden: usize,
    /// Frames decoded so far (the next frame's 0-based index).
    frame_no: i64,
    // Per-packet state (sized once at the setup header).
    intra: bool,
    nqis: usize,
    qis: [u8; 3],
    coded: Vec<u8>,
    list: Vec<u32>,
    sb_state: Vec<u8>,
    mb_mode: Vec<u8>,
    mode: Vec<u8>,
    mv: Vec<[i8; 2]>,
    qii: Vec<u8>,
    qsel: Vec<u8>,
    tis: Vec<u8>,
    ncoef: Vec<u8>,
    /// The DC token value per block id, then the DC after prediction (not yet dequantised).
    dc: Vec<i16>,
    /// Per block id: 0 uncoded, else the reference frame (0 none, 1 previous, 2 golden) plus one.
    rf: Vec<u8>,
    /// 64 `i16` per block id, transposed and dequantised, DC slot unused; all zero between packets.
    coef: Vec<i16>,
    frame_q: [[u16; 64]; 18],
}

fn ilog(v: u32) -> u32 {
    32 - v.leading_zeros()
}

impl Decoder {
    /// A decoder awaiting its header packets; frames above `max_pixels` pixels are rejected.
    pub fn new(max_pixels: u64) -> Self {
        let empty = || FrameBuf {
            planes: [Vec::new(), Vec::new(), Vec::new()],
        };
        Decoder {
            max_pixels,
            stage: 0,
            info: Info::default(),
            lflims: [0; 64],
            qdc: [[0; 64]; 6],
            qz: Vec::new(),
            huff: None,
            lay: Layout::default(),
            frames: [empty(), empty(), empty()],
            prev: 0,
            golden: 0,
            frame_no: 0,
            intra: false,
            nqis: 1,
            qis: [0; 3],
            coded: Vec::new(),
            list: Vec::new(),
            sb_state: Vec::new(),
            mb_mode: Vec::new(),
            mode: Vec::new(),
            mv: Vec::new(),
            qii: Vec::new(),
            qsel: Vec::new(),
            tis: Vec::new(),
            ncoef: Vec::new(),
            dc: Vec::new(),
            rf: Vec::new(),
            coef: Vec::new(),
            frame_q: [[0; 64]; 18],
        }
    }

    /// Whether the three headers are in and data packets can be decoded.
    pub fn is_ready(&self) -> bool {
        self.stage == 3
    }

    /// Feeds the next header packet; [`Decoder::is_ready`] once the third one (setup) is in. An identification
    /// header (type `0x80`) starts a new stream at any time.
    pub fn decode_header(&mut self, packet: &[u8]) -> Result<()> {
        ensure!(
            packet.len() >= 7 && packet[0] & 0x80 != 0 && &packet[1..7] == b"theora",
            "not a theora header packet"
        );
        let kind = packet[0];
        if kind == 0x80 {
            self.stage = 0;
        }
        let want = [0x80, 0x81, 0x82].get(self.stage as usize).copied();
        ensure!(Some(kind) == want, "theora header packet out of order");
        let r = match kind {
            0x80 => self.read_id(&packet[7..]),
            0x81 => Ok(()),
            _ => self.read_setup(&packet[7..]),
        };
        if r.is_err() {
            self.stage = 0;
        }
        r?;
        self.stage += 1;
        Ok(())
    }

    fn read_id(&mut self, data: &[u8]) -> Result<()> {
        let mut br = BitReader::new(data);
        let (vmaj, vmin, vrev) = (br.read(8), br.read(8), br.read(8));
        ensure!((vmaj, vmin) == (3, 2), "theora version ", vmaj, ".", vmin);
        let fmbw = br.read(16);
        let fmbh = br.read(16);
        let (pic_width, pic_height, pic_x, pic_y) =
            (br.read(24), br.read(24), br.read(8), br.read(8));
        let (fps_num, fps_den) = (br.read(32), br.read(32));
        // Pixel aspect ratio (2 x 24 bits), colour space (8), nominal bit rate (24), quality (6): unused.
        br.read(24);
        br.read(24);
        br.read(8);
        br.read(24);
        br.read(6);
        let info = Info {
            frame_width: fmbw * 16,
            frame_height: fmbh * 16,
            pic_width,
            pic_height,
            pic_x,
            pic_y,
            fps_num,
            fps_den,
            kfg_shift: br.read(5) as u8,
            vrev: vrev as u8,
        };
        let pf = br.read(2);
        let reserved = br.read(3);
        ensure!(!br.overrun(), "truncated identification header");
        ensure!(fmbw > 0 && fmbh > 0, "empty frame");
        ensure!(
            u64::from(info.frame_width) * u64::from(info.frame_height) <= self.max_pixels,
            "frame ",
            info.frame_width,
            "x",
            info.frame_height,
            " over the pixel cap"
        );
        ensure!(
            info.pic_width > 0
                && info.pic_height > 0
                && info.pic_x + info.pic_width <= info.frame_width
                && info.pic_y + info.pic_height <= info.frame_height,
            "picture region outside the frame"
        );
        ensure!(info.fps_num > 0 && info.fps_den > 0, "zero frame rate");
        ensure!(reserved == 0, "reserved identification bits set");
        match pf {
            0 => {}
            1 => bail!("reserved pixel format"),
            _ => bail!("unsupported pixel format (only 4:2:0 is decoded)"),
        }
        self.info = info;
        self.build_layout(fmbw as usize, fmbh as usize);
        Ok(())
    }

    /// Sizes everything that depends on the frame size, and sets the references to mid grey.
    fn build_layout(&mut self, mb_w: usize, mb_h: usize) {
        let dims = [(mb_w * 2, mb_h * 2), (mb_w, mb_h), (mb_w, mb_h)];
        let mut lay = Layout {
            nmb: mb_w * mb_h,
            ..Layout::default()
        };
        let (mut base, mut sb_base) = (0, 0usize);
        for (p, &(bw, bh)) in dims.iter().enumerate() {
            let (sbw, sbh) = (bw.div_ceil(4), bh.div_ceil(4));
            lay.planes[p] = Geom {
                w: bw * 8,
                h: bh * 8,
                bw,
                bh,
                base,
                sbw,
                sbh,
            };
            base += bw * bh;
            sb_base += sbw * sbh;
        }
        lay.nblocks = base;
        lay.nsb = sb_base;
        lay.order.reserve(base);
        lay.sb_start.reserve(sb_base + 1);
        for g in &lay.planes {
            for sby in 0..g.sbh {
                for sbx in 0..g.sbw {
                    lay.sb_start.push(lay.order.len() as u32);
                    for &(hx, hy) in &tables::HILBERT {
                        let (x, y) = (sbx * 4 + hx as usize, sby * 4 + hy as usize);
                        if x < g.bw && y < g.bh {
                            lay.order.push((g.base + y * g.bw + x) as u32);
                        }
                    }
                }
            }
        }
        lay.sb_start.push(lay.order.len() as u32);
        let g = lay.planes[0];
        for sby in 0..g.sbh {
            for sbx in 0..g.sbw {
                for &(hx, hy) in &tables::MB_HILBERT {
                    let (x, y) = (sbx * 2 + hx as usize, sby * 2 + hy as usize);
                    if x < mb_w && y < mb_h {
                        lay.mb_order
                            .push([(y * mb_w + x) as u32, (y * 2 * g.bw + x * 2) as u32]);
                    }
                }
            }
        }
        let n = lay.nblocks;
        for f in &mut self.frames {
            for (p, g) in lay.planes.iter().enumerate() {
                f.planes[p] = anvil_platform::vec![128u8; g.w * g.h];
            }
        }
        self.prev = 0;
        self.golden = 0;
        self.frame_no = 0;
        self.coded = anvil_platform::vec![0; n];
        self.list = Vec::with_capacity(n);
        self.sb_state = anvil_platform::vec![0; lay.nsb];
        self.mb_mode = anvil_platform::vec![0; lay.nmb];
        self.mode = anvil_platform::vec![0; n];
        self.mv = anvil_platform::vec![[0; 2]; n];
        self.qii = anvil_platform::vec![0; n];
        self.qsel = anvil_platform::vec![0; n];
        self.tis = anvil_platform::vec![0; n];
        self.ncoef = anvil_platform::vec![0; n];
        self.dc = anvil_platform::vec![0; n];
        self.rf = anvil_platform::vec![0; n];
        self.coef = anvil_platform::vec![0; n * 64];
        self.lay = lay;
    }

    fn read_setup(&mut self, data: &[u8]) -> Result<()> {
        let mut br = BitReader::new(data);
        // Loop filter limits (6.4.1).
        let nbits = br.read(3);
        for l in &mut self.lflims {
            *l = br.read(nbits) as u8;
        }
        // Quantisation parameters (6.4.2).
        let mut ac = [0u32; 64];
        let mut dc = [0u32; 64];
        let nbits = br.read(4) + 1;
        for v in &mut ac {
            *v = br.read(nbits);
        }
        let nbits = br.read(4) + 1;
        for v in &mut dc {
            *v = br.read(nbits);
        }
        let nbms = br.read(9) as usize + 1;
        ensure!(nbms <= 384, nbms, " base matrices");
        let mut bms = anvil_platform::vec![[0u8; 64]; nbms];
        for m in &mut bms {
            for v in m.iter_mut() {
                *v = br.read(8) as u8;
            }
        }
        let bmi_bits = ilog(nbms as u32 - 1);
        // Per (qti, pli): quant range sizes and base matrix indices.
        let mut nqrs = [[0usize; 3]; 2];
        let mut sizes = [[[0u32; 63]; 3]; 2];
        let mut bmis = [[[0usize; 64]; 3]; 2];
        for qti in 0..2 {
            for pli in 0..3 {
                let newqr = if qti > 0 || pli > 0 { br.read(1) } else { 1 };
                if newqr == 0 {
                    let rpqr = if qti > 0 { br.read(1) } else { 0 };
                    let (qtj, plj) = if rpqr == 1 {
                        (qti - 1, pli)
                    } else {
                        ((3 * qti + pli - 1) / 3, (pli + 2) % 3)
                    };
                    nqrs[qti][pli] = nqrs[qtj][plj];
                    sizes[qti][pli] = sizes[qtj][plj];
                    bmis[qti][pli] = bmis[qtj][plj];
                } else {
                    let mut qri = 0;
                    let mut qi = 0u32;
                    let bmi = br.read(bmi_bits) as usize;
                    ensure!(bmi < nbms, "base matrix index out of range");
                    bmis[qti][pli][0] = bmi;
                    loop {
                        let size = br.read(ilog(62 - qi)) + 1;
                        sizes[qti][pli][qri] = size;
                        qi += size;
                        ensure!(qi <= 63, "quant ranges past qi 63");
                        qri += 1;
                        let bmi = br.read(bmi_bits) as usize;
                        ensure!(bmi < nbms, "base matrix index out of range");
                        bmis[qti][pli][qri] = bmi;
                        if qi == 63 {
                            break;
                        }
                    }
                    nqrs[qti][pli] = qri;
                }
            }
        }
        ensure!(!br.overrun(), "truncated setup header");
        // The quantisation matrices (6.4.3).
        self.qz = anvil_platform::vec![[0u16; 64]; 6 * 64];
        for qti in 0..2 {
            for pli in 0..3 {
                let p = qti * 3 + pli;
                let n = nqrs[qti][pli];
                for qi in 0..64u32 {
                    let (mut start, mut qri) = (0, 0);
                    while qri + 1 < n && qi >= start + sizes[qti][pli][qri] {
                        start += sizes[qti][pli][qri];
                        qri += 1;
                    }
                    let size = sizes[qti][pli][qri];
                    let end = start + size;
                    let (bm_a, bm_b) = (&bms[bmis[qti][pli][qri]], &bms[bmis[qti][pli][qri + 1]]);
                    for ci in 0..64 {
                        let bm = (2 * (end - qi) * u32::from(bm_a[ci])
                            + 2 * (qi - start) * u32::from(bm_b[ci])
                            + size)
                            / (2 * size);
                        let qmin = match (qti, ci) {
                            (0, 0) => 16,
                            (0, _) => 8,
                            (_, 0) => 32,
                            _ => 16,
                        };
                        let scale = if ci == 0 {
                            dc[qi as usize]
                        } else {
                            ac[qi as usize]
                        };
                        let q = (scale * bm / 100 * 4).clamp(qmin, 4096);
                        if ci == 0 {
                            self.qdc[p][qi as usize] = q as u16;
                        }
                        let zz = tables::ZZ
                            .iter()
                            .position(|&n| n as usize == ci)
                            .unwrap_or(0);
                        self.qz[p * 64 + qi as usize][zz] = if ci == 0 { 1 } else { q as u16 };
                    }
                }
            }
        }
        // Huffman tables (6.4.4).
        let huff = Huff::parse(&mut br)?;
        ensure!(!br.overrun(), "truncated setup header");
        self.huff = Some(huff);
        Ok(())
    }

    /// Seconds at the end of the last decoded frame.
    pub fn frame_time(&self) -> f64 {
        self.frame_no as f64 * f64::from(self.info.fps_den) / f64::from(self.info.fps_num)
    }

    /// The 0-based index of the frame a granule position labels (appendix A.2.3).
    fn granule_frame(&self, gp: i64) -> i64 {
        let shift = u32::from(self.info.kfg_shift).min(62);
        let key = gp >> shift;
        key + (gp - (key << shift)) - i64::from(self.info.vrev >= 1)
    }

    /// Adopts the granule position of the packet just decoded as the frame count.
    pub fn resync(&mut self, gp: i64) {
        if gp >= 0 {
            self.frame_no = self.granule_frame(gp) + 1;
        }
    }

    /// Decodes one data packet into the next picture. On error the displayed picture and the references
    /// are unchanged.
    pub fn decode_frame(&mut self, packet: &[u8]) -> Result<FrameKind> {
        ensure!(self.stage == 3, "theora headers incomplete");
        if packet.is_empty() {
            self.frame_no += 1;
            return Ok(FrameKind::Duplicate);
        }
        match self.decode_data(packet) {
            Ok(kind) => {
                self.frame_no += 1;
                Ok(kind)
            }
            Err(e) => {
                self.coef.fill(0);
                Err(e)
            }
        }
    }

    fn decode_data(&mut self, packet: &[u8]) -> Result<FrameKind> {
        let mut br = BitReader::new(packet);
        ensure!(br.read(1) == 0, "not a theora data packet");
        let inter = br.read(1) == 1;
        self.qis[0] = br.read(6) as u8;
        self.nqis = 1;
        if br.read(1) == 1 {
            self.qis[1] = br.read(6) as u8;
            self.nqis = 2;
            if br.read(1) == 1 {
                self.qis[2] = br.read(6) as u8;
                self.nqis = 3;
            }
        }
        if !inter {
            ensure!(br.read(3) == 0, "reserved frame header bits set");
        }
        self.intra = !inter;
        if inter {
            self.coded.fill(0);
            self.read_coded_flags(&mut br);
            if self.list.is_empty() {
                return Ok(FrameKind::Duplicate);
            }
            self.mode.fill(0);
            self.mv.fill([0; 2]);
            self.read_modes(&mut br);
            self.read_mvs(&mut br);
        } else {
            self.coded.fill(1);
            self.list.clear();
            self.list.extend_from_slice(&self.lay.order);
        }
        self.build_refs();
        self.read_qii(&mut br);
        self.build_quant();
        self.read_tokens(&mut br)?;
        self.undo_dc_prediction();
        let cur = (0..3)
            .find(|&i| i != self.prev && i != self.golden)
            .unwrap_or(0);
        self.reconstruct(cur);
        self.filter_loop(cur);
        self.prev = cur;
        if self.intra {
            self.golden = cur;
        }
        Ok(if self.intra {
            FrameKind::Intra
        } else {
            FrameKind::Inter
        })
    }

    /// The displayed picture (the last decoded frame) as cropped Y'CbCr planes.
    fn planes(&self) -> Planes<'_> {
        let i = &self.info;
        let f = &self.frames[self.prev];
        let [g0, g1, g2] = self.lay.planes;
        let (px, pw, ph) = (
            i.pic_x as usize,
            i.pic_width as usize,
            i.pic_height as usize,
        );
        // Picture row 0 is the top: stored row `frame_h - pic_y - pic_h`.
        let py = g0.h - i.pic_y as usize - ph;
        fn crop(
            g: Geom,
            buf: &[u8],
            sub: usize,
            (px, py, pw, ph): (usize, usize, usize, usize),
        ) -> Plane<'_> {
            let (x0, y0) = (px / sub, py / sub);
            let (w, h) = ((px + pw).div_ceil(sub) - x0, (py + ph).div_ceil(sub) - y0);
            Plane {
                data: &buf[y0 * g.w + x0..],
                width: w,
                height: h,
                stride: g.w,
            }
        }
        let r = (px, py, pw, ph);
        Planes {
            y: crop(g0, &f.planes[0], 1, r),
            cb: crop(g1, &f.planes[1], 2, r),
            cr: crop(g2, &f.planes[2], 2, r),
            odd_x: px % 2 == 1,
            odd_y: py % 2 == 1,
        }
    }

    /// The picture size in pixels.
    pub fn picture_size(&self) -> (u32, u32) {
        (self.info.pic_width, self.info.pic_height)
    }

    /// Writes the picture as 8-bit RGBA (alpha 255), `pic_height` rows of `pic_width * 4` bytes, `stride` bytes
    /// apart. `out` must hold the last row (`(h - 1) * stride + w * 4` bytes).
    pub fn picture_rgba(&self, out: &mut [u8], stride: usize) {
        color::rgba(&self.planes(), out, stride);
    }
}
