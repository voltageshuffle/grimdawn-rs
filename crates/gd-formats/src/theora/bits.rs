//! MSB-first bit reader over one packet (Theora I section 5). Reads past the end return zero bits; the caller
//! asks [`BitReader::overrun`] once after a whole structure and rejects the packet.

pub struct BitReader<'a> {
    data: &'a [u8],
    /// The next byte to load; counts past `data.len()` for the virtual zero bytes.
    pos: usize,
    /// Valid bits, left-aligned (bits below `cnt` may already hold the next stream bits: refills OR in the
    /// same values again).
    buf: u64,
    cnt: u32,
}

impl<'a> BitReader<'a> {
    #[inline]
    pub fn new(data: &'a [u8]) -> Self {
        let mut r = BitReader {
            data,
            pos: 0,
            buf: 0,
            cnt: 0,
        };
        r.refill();
        r
    }

    /// Tops the buffer up to at least 56 valid bits.
    #[inline(always)]
    pub fn refill(&mut self) {
        if self.pos + 8 <= self.data.len() {
            // SAFETY: `pos + 8 <= len` was just checked.
            let p = unsafe { self.data.as_ptr().add(self.pos) };
            // SAFETY: as above, eight bytes are readable at `p`.
            let w = u64::from_be(unsafe { p.cast::<u64>().read_unaligned() });
            self.buf |= w >> self.cnt;
            let take = (63 - self.cnt) >> 3;
            self.pos += take as usize;
            self.cnt += take << 3;
        } else {
            self.refill_tail();
        }
    }

    #[cold]
    #[inline(never)]
    fn refill_tail(&mut self) {
        while self.cnt < 56 {
            let b = self.data.get(self.pos).copied().unwrap_or(0);
            self.buf |= u64::from(b) << (56 - self.cnt);
            self.cnt += 8;
            self.pos += 1;
        }
    }

    /// The next `n <= 32` bits without consuming them; the caller refilled (at least 32 valid bits).
    #[inline(always)]
    pub fn peek(&self, n: u32) -> u32 {
        debug_assert!(n <= 32 && self.cnt >= n);
        ((self.buf >> (63 - n)) >> 1) as u32
    }

    #[inline(always)]
    pub fn skip(&mut self, n: u32) {
        debug_assert!(self.cnt >= n);
        self.buf <<= n;
        self.cnt -= n;
    }

    /// Reads `n <= 32` bits.
    #[inline(always)]
    pub fn read(&mut self, n: u32) -> u32 {
        if self.cnt < n {
            self.refill();
        }
        let v = self.peek(n);
        self.skip(n);
        v
    }

    /// Whether more bits were consumed than the packet holds.
    #[inline]
    pub fn overrun(&self) -> bool {
        self.pos * 8 - self.cnt as usize > self.data.len() * 8
    }
}
