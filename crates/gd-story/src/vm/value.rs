//! [`Val`], the VM's 8-byte value: a NaN-boxed double. Every bit pattern below [`NIL`] is a number (Lua 5.1 has
//! only doubles; the hardware's default NaN, `0xFFF8_0000_0000_0000` or `0x7FF8_..`, stays below it); the tags
//! above it carry a 48-bit payload:
//!
//! | tag (bits 48..64) | payload |
//! |---|---|
//! | `0xFFF9` nil | 0 |
//! | `0xFFFA` boolean | 0 / 1 |
//! | `0xFFFB` string | `u32` handle into the string arena (interned: equal strings, equal handles) |
//! | `0xFFFC` table | `u32` handle |
//! | `0xFFFD` Lua function | `u32` closure handle |
//! | `0xFFFE` native function | the [`NativeFn`](super::NativeFn) pointer (user-space code addresses fit 47 bits) |
//! | `0xFFFF` host object | `u32` object id (scripts' `type` says `userdata`) |
//!
//! Raw equality is bit equality except for numbers (`0 == -0`, `NaN ~= NaN`): [`Val::raw_eq`].

pub const NIL: u64 = 0xFFF9 << 48;
pub const FALSE: u64 = 0xFFFA << 48;
pub const TRUE: u64 = FALSE | 1;
pub const T_NIL: u16 = 0xFFF9;
pub const T_BOOL: u16 = 0xFFFA;
pub const T_STR: u16 = 0xFFFB;
pub const T_TABLE: u16 = 0xFFFC;
pub const T_FUNC: u16 = 0xFFFD;
pub const T_NATIVE: u16 = 0xFFFE;
pub const T_OBJ: u16 = 0xFFFF;
const PAYLOAD: u64 = (1 << 48) - 1;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Val(pub u64);

impl Val {
    pub const NIL: Self = Self(NIL);
    pub const FALSE: Self = Self(FALSE);
    pub const TRUE: Self = Self(TRUE);

    #[inline(always)]
    pub fn num(n: f64) -> Self {
        Self(n.to_bits())
    }
    #[inline(always)]
    pub fn bool(b: bool) -> Self {
        Self(FALSE | b as u64)
    }
    #[inline(always)]
    pub fn str(h: u32) -> Self {
        Self(((T_STR as u64) << 48) | h as u64)
    }
    #[inline(always)]
    pub fn table(h: u32) -> Self {
        Self(((T_TABLE as u64) << 48) | h as u64)
    }
    #[inline(always)]
    pub fn func(h: u32) -> Self {
        Self(((T_FUNC as u64) << 48) | h as u64)
    }
    #[inline(always)]
    pub fn native(f: super::NativeFn) -> Self {
        let p = f as usize as u64;
        debug_assert!(p <= PAYLOAD);
        Self(((T_NATIVE as u64) << 48) | p)
    }
    #[inline(always)]
    pub fn obj(id: u32) -> Self {
        Self(((T_OBJ as u64) << 48) | id as u64)
    }

    #[inline(always)]
    pub fn is_num(self) -> bool {
        self.0 < NIL
    }
    #[inline(always)]
    pub fn tag(self) -> u16 {
        (self.0 >> 48) as u16
    }
    #[inline(always)]
    pub fn is_nil(self) -> bool {
        self.0 == NIL
    }
    #[inline(always)]
    pub fn truthy(self) -> bool {
        self.0 != NIL && self.0 != FALSE
    }
    #[inline(always)]
    pub fn as_num(self) -> f64 {
        debug_assert!(self.is_num());
        f64::from_bits(self.0)
    }
    #[inline(always)]
    pub fn get_num(self) -> Option<f64> {
        self.is_num().then(|| f64::from_bits(self.0))
    }
    /// The `u32` handle / id of a string, table, function or object.
    #[inline(always)]
    pub fn handle(self) -> u32 {
        self.0 as u32
    }
    #[inline(always)]
    pub fn as_native(self) -> super::NativeFn {
        debug_assert!(self.tag() == T_NATIVE);
        // SAFETY: the payload was made from a `NativeFn` by `Val::native`.
        unsafe { core::mem::transmute::<usize, super::NativeFn>((self.0 & PAYLOAD) as usize) }
    }
    #[inline(always)]
    pub fn is_tag(self, t: u16) -> bool {
        self.tag() == t
    }

    /// Lua's raw equality (`rawequal`, table keys after normalisation).
    #[inline(always)]
    pub fn raw_eq(self, o: Self) -> bool {
        if self.is_num() && o.is_num() {
            f64::from_bits(self.0) == f64::from_bits(o.0)
        } else {
            self.0 == o.0
        }
    }

    /// Index into [`TYPE_NAMES`].
    #[inline]
    pub fn type_index(self) -> usize {
        if self.is_num() {
            return 2;
        }
        match self.tag() {
            T_NIL => 0,
            T_BOOL => 1,
            T_STR => 3,
            T_TABLE => 4,
            T_FUNC | T_NATIVE => 5,
            _ => 6,
        }
    }

    pub fn type_name(self) -> &'static str {
        TYPE_NAMES[self.type_index()]
    }
}

/// What `type` returns, by [`Val::type_index`].
pub const TYPE_NAMES: [&str; 7] = [
    "nil", "boolean", "number", "string", "table", "function", "userdata",
];
