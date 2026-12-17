//! The 80 DCT token Huffman codes (Theora I sections 6.4.4 and 7.7) as 10-bit lookup tables that resolve a whole
//! token: code, extra bits, sign and value in one load whenever they fit the window.

use super::bits::BitReader;
use anvil_platform::bail;
use anvil_platform::error::Result;
use anvil_platform::vec::Vec;

pub const LUT_BITS: u32 = 10;
pub const LUT_SIZE: usize = 1 << LUT_BITS;

// Entry layout: bits 0..5 bits consumed, 5..8 kind, 8..16 run (or the token for `SLOW`), 16..32 value.
/// The code is longer than the window: walk the tree.
pub const LONG: u32 = 0;
/// The code fits, its extra bits do not: expand the token the long way.
pub const SLOW: u32 = 1;
/// `run` zeros, then the coefficient `value` (an `i16`).
pub const COEF: u32 = 2;
/// A pure run of `value` zeros.
pub const ZRUN: u32 = 3;
/// An end-of-block run of `value` blocks (0 only from token 6: every remaining block).
pub const EOB: u32 = 4;

pub enum Tok {
    Coef { run: u32, val: i32 },
    Zrun(u32),
    Eob(u32),
}

#[inline(always)]
fn signed(sign: u32, mag: u32) -> i32 {
    if sign == 0 { mag as i32 } else { -(mag as i32) }
}

/// Expands `token` (0..32), reading its extra bits through `rd` in stream order (sections 7.7.1, 7.7.2).
#[inline(always)]
pub fn expand(token: u32, mut rd: impl FnMut(u32) -> u32) -> Tok {
    let coef = |run, val| Tok::Coef { run, val };
    match token {
        0 => Tok::Eob(1),
        1 => Tok::Eob(2),
        2 => Tok::Eob(3),
        3 => Tok::Eob(4 + rd(2)),
        4 => Tok::Eob(8 + rd(3)),
        5 => Tok::Eob(16 + rd(4)),
        6 => Tok::Eob(rd(12)),
        7 => Tok::Zrun(1 + rd(3)),
        8 => Tok::Zrun(1 + rd(6)),
        9 => coef(0, 1),
        10 => coef(0, -1),
        11 => coef(0, 2),
        12 => coef(0, -2),
        13..=16 => {
            let s = rd(1);
            coef(0, signed(s, token - 10))
        }
        17 => {
            let s = rd(1);
            coef(0, signed(s, 7 + rd(1)))
        }
        18 => {
            let s = rd(1);
            coef(0, signed(s, 9 + rd(2)))
        }
        19 => {
            let s = rd(1);
            coef(0, signed(s, 13 + rd(3)))
        }
        20 => {
            let s = rd(1);
            coef(0, signed(s, 21 + rd(4)))
        }
        21 => {
            let s = rd(1);
            coef(0, signed(s, 37 + rd(5)))
        }
        22 => {
            let s = rd(1);
            coef(0, signed(s, 69 + rd(9)))
        }
        23..=27 => {
            let s = rd(1);
            coef(token - 22, signed(s, 1))
        }
        28 => {
            let s = rd(1);
            coef(6 + rd(2), signed(s, 1))
        }
        29 => {
            let s = rd(1);
            coef(10 + rd(3), signed(s, 1))
        }
        30 => {
            let s = rd(1);
            coef(1, signed(s, 2 + rd(1)))
        }
        _ => {
            let s = rd(1);
            let m = 2 + rd(1);
            coef(2 + rd(1), signed(s, m))
        }
    }
}

/// A leaf reference in a node's child slot: `LEAF | token`; anything else is a node index of the table.
const LEAF: u16 = 0x8000;

pub struct Huff {
    /// `80 * LUT_SIZE` entries.
    pub lut: Vec<u32>,
    /// Internal nodes of all tables (`[child for bit 0, child for bit 1]`), table-local indices.
    nodes: Vec<[u16; 2]>,
    base: [u32; 80],
    /// The root reference: `LEAF | token` for a one-code table, else the node index 0.
    root: [u16; 80],
}

fn parse_tree(
    br: &mut BitReader,
    nodes: &mut Vec<[u16; 2]>,
    base: usize,
    leaves: &mut u32,
    depth: u32,
) -> Result<u16> {
    if depth > 32 {
        bail!("huffman code over 32 bits");
    }
    if br.read(1) == 1 {
        if *leaves == 32 {
            bail!("huffman table over 32 codes");
        }
        *leaves += 1;
        return Ok(LEAF | br.read(5) as u16);
    }
    let at = nodes.len() - base;
    nodes.push([0, 0]);
    let l = parse_tree(br, nodes, base, leaves, depth + 1)?;
    let r = parse_tree(br, nodes, base, leaves, depth + 1)?;
    nodes[base + at] = [l, r];
    Ok(at as u16)
}

/// The remaining window bits, read in stream order by [`expand`].
struct Win {
    bits: u32,
    left: u32,
    fail: bool,
}

impl Win {
    fn read(&mut self, n: u32) -> u32 {
        if n > self.left {
            self.fail = true;
            return 0;
        }
        self.left -= n;
        (self.bits >> self.left) & ((1 << n) - 1)
    }
}

impl Huff {
    /// Reads the 80 trees of the setup header.
    pub fn parse(br: &mut BitReader) -> Result<Self> {
        let mut nodes = Vec::new();
        let mut base = [0u32; 80];
        let mut root = [0u16; 80];
        for t in 0..80 {
            base[t] = nodes.len() as u32;
            let mut leaves = 0;
            root[t] = parse_tree(br, &mut nodes, base[t] as usize, &mut leaves, 0)?;
        }
        let mut lut = anvil_platform::vec![0u32; 80 * LUT_SIZE];
        for t in 0..80 {
            for w in 0..LUT_SIZE as u32 {
                lut[t * LUT_SIZE + w as usize] = Self::entry(&nodes, base[t], root[t], w);
            }
        }
        Ok(Huff {
            lut,
            nodes,
            base,
            root,
        })
    }

    fn entry(nodes: &[[u16; 2]], base: u32, root: u16, w: u32) -> u32 {
        let mut r = root;
        let mut d = 0;
        while r & LEAF == 0 {
            if d == LUT_BITS {
                return LONG;
            }
            let bit = (w >> (LUT_BITS - 1 - d)) & 1;
            r = nodes[base as usize + r as usize][bit as usize];
            d += 1;
        }
        let token = u32::from(r & 0x1f);
        let rest = LUT_BITS - d;
        let mut win = Win {
            bits: w & ((1 << rest) - 1),
            left: rest,
            fail: false,
        };
        let tok = expand(token, |n| win.read(n));
        if win.fail {
            return d | (SLOW << 5) | (token << 8);
        }
        let used = d + (rest - win.left);
        let (kind, run, value) = match tok {
            Tok::Coef { run, val } => (COEF, run, val as i16 as u16 as u32),
            Tok::Zrun(n) => (ZRUN, 0, n),
            Tok::Eob(n) => (EOB, 0, n),
        };
        used | (kind << 5) | (run << 8) | (value << 16)
    }

    /// Walks the tree of table `t` along the 32 bits `w` (left-aligned): the token and the code length.
    #[inline(never)]
    pub fn walk(&self, t: usize, w: u32) -> (u32, u32) {
        let base = self.base[t] as usize;
        let mut r = self.root[t];
        let mut n = 0;
        while r & LEAF == 0 {
            let bit = (w >> (31 - n)) & 1;
            r = self.nodes[base + r as usize][bit as usize];
            n += 1;
        }
        (u32::from(r & 0x1f), n)
    }
}
