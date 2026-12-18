//! BC1 (DXT1, with 1-bit alpha), BC2 (DXT3) and BC3 (DXT5) block decoders, straight to RGBA8.
//!
//! Layout per the S3TC/BCn specification: BC1 blocks are 8 bytes (two RGB565 endpoints + 16 2-bit
//! selectors), BC2/BC3 are 16 bytes (8 bytes of alpha + a BC1-style colour block that always uses
//! the 4-colour mode). Blocks are decoded into a 16-pixel `u32` array (RGBA byte order, alpha in
//! the top byte) and stored as whole rows into the destination, with no intermediate image.
//!
//! Decisions:
//! - RGB565 expands by bit replication (`v << 3 | v >> 2`, `v << 2 | v >> 4`).
//! - The 1/3 and 2/3 palette entries are `(2a + b) / 3` and `(a + 2b) / 3`, truncating, per channel.
//!   BC1 three-colour mode (`c0 <= c1`) uses `(a + b) / 2` and a transparent-black fourth entry.
//! - BC3 alpha uses `((7 - k) * a0 + k * a1) / 7` (or `/ 5` plus 0 and 255 when `a0 <= a1`).
//! - BC2 alpha is the 4-bit value times 17.
//! - Sizes are the only validation: the source must hold every block, the output every pixel.
//!   Sizes that are not multiples of four are cropped from the last block row/column.

/// A block-compressed format this module decodes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Bc1,
    Bc2,
    Bc3,
}

impl Format {
    /// Bytes per 4x4 block.
    pub const fn block_bytes(self) -> usize {
        match self {
            Format::Bc1 => 8,
            _ => 16,
        }
    }
}

#[inline(always)]
fn expand565(c: u16) -> [u32; 3] {
    let (r, g, b) = ((c >> 11) as u32 & 31, (c >> 5) as u32 & 63, c as u32 & 31);
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}

#[inline(always)]
fn pack(r: u32, g: u32, b: u32, a: u32) -> u32 {
    r | g << 8 | b << 16 | a << 24
}

/// Colour palette of a block; `four` forces the 4-colour mode (BC2/BC3).
#[inline(always)]
fn palette(blk: &[u8], four: bool) -> [u32; 4] {
    let c0 = u16::from_le_bytes([blk[0], blk[1]]);
    let c1 = u16::from_le_bytes([blk[2], blk[3]]);
    let [r0, g0, b0] = expand565(c0);
    let [r1, g1, b1] = expand565(c1);
    let mix = |a: u32, b: u32| (2 * a + b) / 3;
    if four || c0 > c1 {
        [
            pack(r0, g0, b0, 255),
            pack(r1, g1, b1, 255),
            pack(mix(r0, r1), mix(g0, g1), mix(b0, b1), 255),
            pack(mix(r1, r0), mix(g1, g0), mix(b1, b0), 255),
        ]
    } else {
        [
            pack(r0, g0, b0, 255),
            pack(r1, g1, b1, 255),
            pack((r0 + r1) / 2, (g0 + g1) / 2, (b0 + b1) / 2, 255),
            0,
        ]
    }
}

#[inline(always)]
fn block<const F: u8>(blk: &[u8], px: &mut [u32; 16]) {
    match F {
        0 => {
            let pal = palette(blk, false);
            let sel = u32::from_le_bytes([blk[4], blk[5], blk[6], blk[7]]);
            for (i, p) in px.iter_mut().enumerate() {
                *p = pal[(sel >> (2 * i)) as usize & 3];
            }
        }
        1 => {
            let pal = palette(&blk[8..], true);
            let sel = u32::from_le_bytes([blk[12], blk[13], blk[14], blk[15]]);
            let al = u64::from_le_bytes([
                blk[0], blk[1], blk[2], blk[3], blk[4], blk[5], blk[6], blk[7],
            ]);
            for (i, p) in px.iter_mut().enumerate() {
                let a = (al >> (4 * i)) as u32 & 15;
                *p = pal[(sel >> (2 * i)) as usize & 3] & 0x00FF_FFFF | (a * 17) << 24;
            }
        }
        _ => {
            let pal = palette(&blk[8..], true);
            let sel = u32::from_le_bytes([blk[12], blk[13], blk[14], blk[15]]);
            let (a0, a1) = (blk[0] as u32, blk[1] as u32);
            let mut ap = [a0, a1, 0, 0, 0, 0, 0, 0];
            if a0 > a1 {
                for k in 1..7 {
                    ap[k + 1] = ((7 - k as u32) * a0 + k as u32 * a1) / 7;
                }
            } else {
                for k in 1..5 {
                    ap[k + 1] = ((5 - k as u32) * a0 + k as u32 * a1) / 5;
                }
                ap[6] = 0;
                ap[7] = 255;
            }
            let al = u64::from_le_bytes([blk[2], blk[3], blk[4], blk[5], blk[6], blk[7], 0, 0]);
            for (i, p) in px.iter_mut().enumerate() {
                let a = ap[(al >> (3 * i)) as usize & 7];
                *p = pal[(sel >> (2 * i)) as usize & 3] & 0x00FF_FFFF | a << 24;
            }
        }
    }
}

fn run<const F: u8>(src: &[u8], w: usize, h: usize, bb: usize, out: &mut [u8]) {
    let bx = w.div_ceil(4);
    let mut px = [0u32; 16];
    for (by, blocks) in src.chunks_exact(bx * bb).take(h.div_ceil(4)).enumerate() {
        let y0 = by * 4;
        let rows = (h - y0).min(4);
        let band = &mut out[y0 * w * 4..(y0 + rows) * w * 4];
        for (x, blk) in blocks.chunks_exact(bb).enumerate() {
            block::<F>(blk, &mut px);
            let cols = (w - x * 4).min(4);
            if cols == 4 {
                for r in 0..rows {
                    let dst = &mut band[(r * w + x * 4) * 4..][..16];
                    for (d, p) in dst
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(&px[r * 4..r * 4 + 4])
                    {
                        d.copy_from_slice(&p.to_le_bytes());
                    }
                }
                continue;
            }
            for r in 0..rows {
                let dst = &mut band[(r * w + x * 4) * 4..][..cols * 4];
                for (d, p) in dst
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(&px[r * 4..r * 4 + cols])
                {
                    d.copy_from_slice(&p.to_le_bytes());
                }
            }
        }
    }
}

/// Decode a `w` x `h` image (rows top to bottom) into `out` as straight RGBA8.
pub fn decode_rgba8(
    fmt: Format,
    src: &[u8],
    w: usize,
    h: usize,
    out: &mut [u8],
) -> Result<(), &'static str> {
    let bb = fmt.block_bytes();
    if src.len() < w.div_ceil(4) * h.div_ceil(4) * bb {
        return Err("not enough block data");
    }
    if out.len() < w * h * 4 {
        return Err("output buffer too small");
    }
    if w == 0 {
        // No blocks per row: `run`'s row chunks would be empty.
        return Ok(());
    }
    match fmt {
        Format::Bc1 => run::<0>(src, w, h, bb, out),
        Format::Bc2 => run::<1>(src, w, h, bb, out),
        Format::Bc3 => run::<2>(src, w, h, bb, out),
    }
    Ok(())
}
