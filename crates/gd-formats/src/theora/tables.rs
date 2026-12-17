//! Constant tables of the format (Theora I sections 2.3, 2.6, 7.4, 7.5.1, 7.8).

/// The natural index (`row * 8 + col`) of zig-zag index `k` (figure 2.8).
const fn zigzag() -> [u8; 64] {
    let mut t = [0u8; 64];
    let mut k = 1;
    let mut d = 1;
    while d < 15 {
        let mut i = 0;
        while i <= d {
            // Odd diagonals run down-left from the top row, even ones up-right from the left column.
            let r = if d % 2 == 1 { i } else { d - i };
            let c = d - r;
            if r < 8 && c < 8 {
                t[k] = (r * 8 + c) as u8;
                k += 1;
            }
            i += 1;
        }
        d += 1;
    }
    t
}

/// Where zig-zag index `k` lives in a block's coefficient array: the array holds the dequantised block
/// transposed (`col * 8 + row`), so the iDCT's row pass reads eight lanes of the same column index.
pub const ZZT: [u8; 64] = {
    let z = zigzag();
    let mut t = [0u8; 64];
    let mut k = 0;
    while k < 64 {
        let n = z[k] as usize;
        t[k] = ((n % 8) * 8 + n / 8) as u8;
        k += 1;
    }
    t
};

/// The natural index of zig-zag index `k`.
pub const ZZ: [u8; 64] = zigzag();

/// Block `(x, y)` (y up) of a super block in Hilbert-curve order (figure 2.4).
pub const HILBERT: [(u8, u8); 16] = [
    (0, 0),
    (1, 0),
    (1, 1),
    (0, 1),
    (0, 2),
    (0, 3),
    (1, 3),
    (1, 2),
    (2, 2),
    (2, 3),
    (3, 3),
    (3, 2),
    (3, 1),
    (2, 1),
    (2, 0),
    (3, 0),
];

/// Macro block `(x, y)` (y up) of a super block in coded order (figure 2.6).
pub const MB_HILBERT: [(u8, u8); 4] = [(0, 0), (0, 1), (1, 1), (1, 0)];

/// Mode alphabets of the schemes 1..=6 (table 7.19): the coding mode of each Huffman rank.
pub const SCHEMES: [[u8; 8]; 6] = [
    [3, 4, 2, 0, 1, 5, 6, 7],
    [3, 4, 0, 2, 1, 5, 6, 7],
    [3, 2, 4, 0, 1, 5, 6, 7],
    [3, 2, 0, 4, 1, 5, 6, 7],
    [0, 3, 4, 2, 1, 5, 6, 7],
    [0, 5, 3, 4, 2, 1, 6, 7],
];

/// Reference frame of each coding mode (table 7.46): 0 none, 1 previous, 2 golden.
pub const RFI: [u8; 8] = [1, 0, 1, 1, 1, 2, 2, 1];

/// DC predictor weights `[L, DL, D, DR]` and the shift of the divisor, by the mask of usable neighbours
/// (bit 0 L, 1 DL, 2 D, 3 DR; table 7.47).
pub const DC_WEIGHTS: [([i32; 4], u32); 16] = [
    ([0, 0, 0, 0], 0),
    ([1, 0, 0, 0], 0),
    ([0, 1, 0, 0], 0),
    ([1, 0, 0, 0], 0),
    ([0, 0, 1, 0], 0),
    ([1, 0, 1, 0], 1),
    ([0, 0, 1, 0], 0),
    ([29, -26, 29, 0], 5),
    ([0, 0, 0, 1], 0),
    ([75, 0, 0, 53], 7),
    ([0, 1, 0, 1], 1),
    ([75, 0, 0, 53], 7),
    ([0, 0, 1, 0], 0),
    ([75, 0, 0, 53], 7),
    ([0, 3, 10, 3], 4),
    ([29, -26, 29, 0], 5),
];

/// Huffman table group of each token index (table 7.42).
pub const GROUP: [u8; 64] = {
    let mut t = [4u8; 64];
    t[0] = 0;
    let mut i = 1;
    while i < 64 {
        t[i] = match i {
            1..=5 => 1,
            6..=14 => 2,
            15..=27 => 3,
            _ => 4,
        };
        i += 1;
    }
    t
};

/// Motion vector component codes (table 7.23), by the next 8 bits: `value + 32` in the low byte, the code
/// length in the high byte.
pub const MV_LUT: [u16; 256] = {
    let mut t = [0u16; 256];
    let mut w: i32 = 0;
    while w < 256 {
        let top = w >> 5;
        let (v, len): (i32, u32) = match top {
            0 => (0, 3),
            1 => (1, 3),
            2 => (-1, 3),
            3 | 4 => {
                // 011s: 2, 100s: 3
                let mag = if top == 3 { 2 } else { 3 };
                let s = (w >> 4) & 1;
                (if s == 0 { mag } else { -mag }, 4)
            }
            5 => {
                // 101 mm s: 4..=7
                let mag = 4 + ((w >> 3) & 3);
                (if (w >> 2) & 1 == 0 { mag } else { -mag }, 6)
            }
            6 => {
                // 110 mmm s: 8..=15
                let mag = 8 + ((w >> 2) & 7);
                (if (w >> 1) & 1 == 0 { mag } else { -mag }, 7)
            }
            _ => {
                // 111 mmmm s: 16..=31
                let mag = 16 + ((w >> 1) & 15);
                (if w & 1 == 0 { mag } else { -mag }, 8)
            }
        };
        t[w as usize] = ((len as u16) << 8) | (v + 32) as u16;
        w += 1;
    }
    t
};
