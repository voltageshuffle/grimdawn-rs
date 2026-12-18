//! A uniform grid over horizontal points (x, z) for neighbour queries (PORT: stands in for the engine's proximity
//! grid; it only narrows the candidates, the callers keep the engine's distance tests).
//!
//! [`Grid::near`] lists, by ascending index and once each, a superset of the points whose cell meets the square of
//! half side |range| around a position (exact in float arithmetic, rounding is monotone), so filtering with the
//! caller's own `d² < range²` / `d ≤ range` test gives the brute-force result and order.
//!
//! Layout: the cells hash into a power-of-two table of buckets (about two per point); [`Grid::rebuild`] counting-
//! sorts the point indices by bucket (O(n), ascending within a bucket), and a query walks the buckets of the cells in
//! range, clamped to the occupied cells. A bucket shared by two cells only adds candidates the caller's test drops.
//! The candidates come out in index order through a bitmap of the points (or a sort, when they are few).
use crate::prelude::*;
use anvil_platform::slice::SliceSort as _;

pub type V2 = [f32; 2];

/// Above this many points [`Grid::near`] orders its candidates by sorting instead of the bitmap.
const BITMAP_POINTS: usize = 64 * 256;
/// At most this many candidates are sorted rather than ordered through the bitmap.
const SORT_CANDIDATES: usize = 32;

#[derive(Clone, Default)]
pub struct Grid {
    cell: f32,
    /// Buckets − 1 (a power of two minus one).
    mask: u32,
    /// The occupied cells' bounds (inclusive), x then z.
    lo: [i32; 2],
    hi: [i32; 2],
    /// Bucket `b` holds `items[start[b]..start[b + 1]]`.
    start: Vec<u32>,
    /// Point indices grouped by bucket, ascending within each.
    items: Vec<u32>,
    /// Each point's cell (rebuild scratch).
    cells: Vec<[i32; 2]>,
}

impl Grid {
    /// A grid of `cell`-wide squares (`cell` > 0) over `points`, indexed in iteration order.
    pub fn new(cell: f32, points: impl IntoIterator<Item = V2>) -> Self {
        let mut g = Grid::default();
        g.rebuild(cell, points);
        g
    }

    /// [`Self::new`] over the same input, in place, reusing the allocations.
    pub fn rebuild(&mut self, cell: f32, points: impl IntoIterator<Item = V2>) {
        debug_assert!(cell > 0.0);
        self.cell = cell;
        let (mut lo, mut hi) = ([i32::MAX; 2], [i32::MIN; 2]);
        self.cells.clear();
        for p in points {
            let k = [Self::col(cell, p[0]), Self::col(cell, p[1])];
            lo = [lo[0].min(k[0]), lo[1].min(k[1])];
            hi = [hi[0].max(k[0]), hi[1].max(k[1])];
            self.cells.push(k);
        }
        let n = self.cells.len();
        self.lo = lo;
        self.hi = hi;
        let buckets = (n * 2).next_power_of_two().max(16);
        let mask = buckets as u32 - 1;
        self.mask = mask;
        self.start.clear();
        self.start.resize(buckets + 1, 0);
        for &[x, z] in &self.cells {
            self.start[(Self::hash(x, z) & mask) as usize + 1] += 1;
        }
        for b in 0..buckets {
            self.start[b + 1] += self.start[b];
        }
        self.items.clear();
        self.items.resize(n, 0);
        // Placed in index order, so each bucket is ascending: `start[b]` advances to the bucket's end, then the
        // starts shift back by one bucket.
        for (i, &[x, z]) in self.cells.iter().enumerate() {
            let s = &mut self.start[(Self::hash(x, z) & mask) as usize];
            self.items[*s as usize] = i as u32;
            *s += 1;
        }
        self.start.copy_within(0..buckets, 1);
        self.start[0] = 0;
    }

    #[inline]
    fn col(cell: f32, x: f32) -> i32 {
        // (`as` saturates, and NaN goes to 0.)
        (x / cell).floor() as i32
    }

    #[inline]
    fn hash(x: i32, z: i32) -> u32 {
        let h = (x as u32).wrapping_mul(0x9e37_79b1) ^ (z as u32).wrapping_mul(0x85eb_ca77);
        h ^ (h >> 15)
    }

    /// Fills `out` with the candidate neighbours of `pos` within `range`, by ascending index.
    pub fn near(&self, pos: V2, range: f32, out: &mut Vec<usize>) {
        out.clear();
        let n = self.items.len();
        if n == 0 {
            return;
        }
        let range = range.abs();
        // Clamped to the occupied cells.
        let x0 = Self::col(self.cell, pos[0] - range).max(self.lo[0]);
        let x1 = Self::col(self.cell, pos[0] + range).min(self.hi[0]);
        let z0 = Self::col(self.cell, pos[1] - range).max(self.lo[1]);
        let z1 = Self::col(self.cell, pos[1] + range).min(self.hi[1]);
        if x0 > x1 || z0 > z1 {
            return;
        }
        // More cells than buckets: every point is a candidate.
        if (x1 - x0 + 1) as u64 * (z1 - z0 + 1) as u64 > u64::from(self.mask) + 1 {
            out.extend(0..n);
            return;
        }
        for x in x0..=x1 {
            for z in z0..=z1 {
                let b = (Self::hash(x, z) & self.mask) as usize;
                // SAFETY: `b <= mask` and `start` has `mask + 2` entries.
                let s = unsafe { *self.start.get_unchecked(b) } as usize;
                // SAFETY: as above, `b + 1 <= mask + 1`.
                let e = unsafe { *self.start.get_unchecked(b + 1) } as usize;
                out.extend(self.items[s..e].iter().map(|&i| i as usize));
            }
        }
        if out.len() <= SORT_CANDIDATES || n > BITMAP_POINTS {
            out.unstable_sort();
            out.dedup();
            return;
        }
        let mut bits = [0u64; BITMAP_POINTS / 64];
        let words = n.div_ceil(64);
        for &i in out.iter() {
            bits[i >> 6] |= 1 << (i & 63);
        }
        out.clear();
        for (w, &word) in bits[..words].iter().enumerate() {
            let mut m = word;
            while m != 0 {
                out.push(w << 6 | m.trailing_zeros() as usize);
                m &= m - 1;
            }
        }
    }
}
