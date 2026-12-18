//! The game's random draws: one wyrand generator ([`Rng`]) per thread, for gameplay and presentation
//! randomness.
//!
//! Per thread, not one global generator: the engine's task pool would interleave a shared one in a
//! timing-dependent order. Unseeded, each thread starts from a clock-and-thread-index seed. Seeded determinism
//! holds only for the headless single-threaded `TestGame`.
//!
//! Range draws map one 64-bit word onto the span with a widening multiply (no rejection loop): the bias is below
//! `span / 2^64`, far under anything a game roll can show.
use anvil_platform::thread;
use anvil_platform::time::Instant;
use core::cell::Cell;
use core::ops::{Bound, RangeBounds};

/// A wyrand generator: one `u64` of state, advanced by an odd constant, output the folded product of the state
/// and a second constant.
#[derive(Clone, Copy)]
pub struct Rng(u64);

impl Rng {
    pub const fn with_seed(seed: u64) -> Self {
        Self(seed)
    }

    #[inline(always)]
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0xa076_1d64_78bd_642f);
        let p = (self.0 as u128).wrapping_mul((self.0 ^ 0xe703_7ed1_a0b4_28db) as u128);
        (p as u64) ^ ((p >> 64) as u64)
    }

    /// Uniform in `[0, 1)`: 24 random bits, every value exact in an `f32`.
    #[inline(always)]
    pub fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 * (1.0 / (1u32 << 24) as f32)
    }

    /// Uniform in `[0, span)`, `span` ≥ 1.
    #[inline(always)]
    fn below(&mut self, span: u64) -> u64 {
        ((self.next_u64() as u128 * span as u128) >> 64) as u64
    }
}

/// `pub fn $name(range)`: a uniform draw from a non-empty range of `$t`, its bounds widened to `i64` (`..` is the
/// whole type for the 32-bit and smaller types; a `usize` range must fit in an `i64`).
macro_rules! draw {
    ($name:ident, $t:ty) => {
        #[inline]
        pub fn $name(range: impl RangeBounds<$t>) -> $t {
            let lo = match range.start_bound() {
                Bound::Included(&v) => v as i64,
                Bound::Excluded(&v) => v as i64 + 1,
                Bound::Unbounded => <$t>::MIN as i64,
            };
            let hi = match range.end_bound() {
                Bound::Included(&v) => v as i64,
                Bound::Excluded(&v) => v as i64 - 1,
                Bound::Unbounded => <$t>::MAX as i64,
            };
            debug_assert!(lo <= hi);
            let span = (hi - lo + 1) as u64;
            (lo + with(|r| r.below(span)) as i64) as $t
        }
    };
}

/// The calling thread's generator state; 0 until the thread first draws (or is seeded).
#[thread_local]
static STATE: Cell<u64> = Cell::new(0);

/// The seed of a thread that was never seeded: the clock and the thread's index.
#[cold]
#[inline(never)]
fn fresh_seed() -> u64 {
    (Instant::now().as_nanos() ^ ((thread::index() as u64) << 32)).max(1)
}

/// Runs `f` on the thread's generator.
#[inline(always)]
fn with<T>(f: impl FnOnce(&mut Rng) -> T) -> T {
    let mut s = STATE.get();
    if s == 0 {
        s = fresh_seed();
    }
    let mut r = Rng(s);
    let out = f(&mut r);
    STATE.set(r.0);
    out
}

/// Seeds the calling thread's generator (seed 0 is the same as seed 1: a zero state means "not seeded").
pub fn seed(seed: u64) {
    STATE.set(seed.max(1));
}

pub fn f32() -> f32 {
    with(Rng::f32)
}

draw!(u8, u8);
draw!(u32, u32);
draw!(i32, i32);
draw!(usize, usize);

/// Swaps items `a` and `b` (equal is fine) of the slice starting at `base`.
///
/// # Safety
/// Both indices must be in bounds of the slice.
#[inline(always)]
unsafe fn swap_items<T>(base: *mut T, a: usize, b: usize) {
    // SAFETY: in bounds by the caller; `swap` allows the same item twice.
    unsafe { core::ptr::swap(base.wrapping_add(a), base.wrapping_add(b)) }
}

/// Fisher–Yates. Each index comes from half of a 64-bit word (a 32-bit widening multiply; the bias is below
/// `len / 2^32`), so a word serves two swaps.
pub fn shuffle<T>(slice: &mut [T]) {
    debug_assert!(slice.len() as u64 <= u64::from(u32::MAX));
    with(|r| {
        let base = slice.as_mut_ptr();
        let mut i = slice.len();
        while i > 1 {
            let word = r.next_u64();
            let j = (((word >> 32) * i as u64) >> 32) as usize;
            // SAFETY: `j < i <= len`.
            unsafe { swap_items(base, i - 1, j) };
            i -= 1;
            if i > 1 {
                let j = (((word & 0xffff_ffff) * i as u64) >> 32) as usize;
                // SAFETY: `j < i <= len`.
                unsafe { swap_items(base, i - 1, j) };
                i -= 1;
            }
        }
    });
}
