//! The bytecode: one `u32` per instruction, `op | a << 8 | b << 16 | c << 24`; `bx` is the upper 16 bits
//! unsigned, `sbx` the same bits signed; a jump (`JMP`, `JMPBACK`, and the word after every compare or test) is
//! `op | sj << 8`, a signed 24-bit offset from the word after it.
//!
//! Registers `R[x]` are the frame's slots (at most [`MAX_REGS`]); `K[x]` the function's constants. A compare or test
//! is followed by a jump word: when the condition equals `a` the jump is taken, else the word is skipped. Compiled
//! conditional jumps only go forward; loops go back only through `JMPBACK`, `FORLOOP` and `TFORLOOP`, which (with
//! every Lua call) spend the instruction budget.

pub const MAX_REGS: usize = 250;

macro_rules! ops {
    ($($(#[$m:meta])* $name:ident),* $(,)?) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[derive(Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub enum Op { $($(#[$m])* $name),* }
        pub const OP_COUNT: usize = [$(Op::$name),*].len();
        impl Op {
            #[inline(always)]
            pub fn from_u8(b: u8) -> Self {
                debug_assert!((b as usize) < OP_COUNT);
                // SAFETY: every emitted opcode is an `Op`.
                unsafe { core::mem::transmute::<u8, Op>(b) }
            }
        }
    };
}

ops! {
    /// R[a] = R[b]
    MOVE,
    /// R[a] = K[bx]
    LOADK,
    /// R[a] = sbx
    LOADI,
    /// R[a ..= a + b] = nil
    LOADNIL,
    /// R[a] = b != 0; if c != 0 skip the next word
    LOADBOOL,
    /// R[a] = Up[b]
    GETUPVAL,
    /// Up[b] = R[a]
    SETUPVAL,
    /// R[a] = G[K[bx]]
    GETGLOBAL,
    /// G[K[bx]] = R[a]
    SETGLOBAL,
    /// R[a] = R[b][R[c]]
    GETTABLE,
    /// R[a] = R[b][K[c]] (a string)
    GETFIELD,
    /// R[a][R[b]] = R[c]
    SETTABLE,
    /// R[a][K[b]] = R[c] (a string)
    SETFIELD,
    /// R[a] = {} sized for b array and c hash entries
    NEWTABLE,
    /// R[a + 1] = R[b]; R[a] = R[b][K[c]]
    SELF,
    ADD, SUB, MUL, DIV, MOD, POW,
    /// R[a] = R[b] op K[c]
    ADDK, SUBK, MULK, DIVK, MODK, POWK,
    /// R[a] = K[b] op R[c]
    KADD, KSUB, KMUL, KDIV, KMOD, KPOW,
    UNM, NOT, LEN,
    /// R[a] = R[b] .. ... .. R[c]
    CONCAT,
    JMP,
    /// A back edge: spends budget.
    JMPBACK,
    /// (R[b] == R[c]) == a
    EQ, LT, LE,
    /// (R[b] == K[c]) == a, R[b] < K[c], R[b] <= K[c], R[b] > K[c], R[b] >= K[c]
    EQK, LTK, LEK, GTK, GEK,
    /// truthy(R[a]) == b
    TEST,
    /// call R[a] with b - 1 arguments (b = 0: up to top), keep c - 1 results (c = 0: all, top set)
    CALL,
    TAILCALL,
    /// return R[a .. a + b - 1] (b = 0: up to top)
    RETURN,
    FORPREP, FORLOOP,
    /// R[a + 3 .. a + 2 + c] = R[a](R[a + 1], R[a + 2])
    TFORCALL,
    /// if R[a + 3] ~= nil { R[a + 2] = R[a + 3]; jump sbx }
    TFORLOOP,
    /// R[a][next word + i] = R[a + 1 + i] for i < b (b = 0: up to top)
    SETLIST,
    /// R[a] = closure of child proto bx
    CLOSURE,
    /// close the upvalues of R[a..]
    CLOSE,
    /// R[a .. a + b - 2] = varargs (b = 0: all, top set)
    VARARG,
}

#[inline(always)]
pub const fn abc(op: Op, a: u32, b: u32, c: u32) -> u32 {
    op as u32 | a << 8 | b << 16 | c << 24
}

#[inline(always)]
pub const fn abx(op: Op, a: u32, bx: u32) -> u32 {
    op as u32 | a << 8 | bx << 16
}

#[inline(always)]
pub const fn asbx(op: Op, a: u32, sbx: i32) -> u32 {
    op as u32 | a << 8 | ((sbx as u32) << 16)
}

#[inline(always)]
pub const fn jump(op: Op, sj: i32) -> u32 {
    op as u32 | ((sj as u32) << 8)
}

#[inline(always)]
pub const fn op(i: u32) -> Op {
    // SAFETY: see `Op::from_u8`.
    unsafe { core::mem::transmute::<u8, Op>(i as u8) }
}

#[inline(always)]
pub const fn a(i: u32) -> usize {
    ((i >> 8) & 0xFF) as usize
}

#[inline(always)]
pub const fn b(i: u32) -> usize {
    ((i >> 16) & 0xFF) as usize
}

#[inline(always)]
pub const fn c(i: u32) -> usize {
    (i >> 24) as usize
}

#[inline(always)]
pub const fn bx(i: u32) -> usize {
    (i >> 16) as usize
}

#[inline(always)]
pub const fn sbx(i: u32) -> isize {
    (i as i32 >> 16) as isize
}

#[inline(always)]
pub const fn sj(i: u32) -> isize {
    (i as i32 >> 8) as isize
}

pub const MAX_SJ: i32 = (1 << 23) - 1;
