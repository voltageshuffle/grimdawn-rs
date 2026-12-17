//! Source → bytecode. The lexer reads Lua 5.1 plus Grim Dawn's tokens: the game's scripts are LuaJIT 2.0.4
//! (`x64/lua51.dll`) with a modified lexer (`lex_scan`) that reads `!` as `not`, `!=` as `~=`, `&&` as `and`,
//! `||` as `or`, `//` as a line comment (to `\r`/`\n`) and `/* ... */` as a block comment.
//!
//! The parser compiles statements directly; each statement's expressions are first parsed into a small tree (`Expr`
//! nodes in an arena reset per statement), then emitted top-down with registers allocated as a stack above the
//! active locals (local `i` lives in register `i`).
//!
//! Blocks track whether an inner function captured one of their locals: such a block emits `CLOSE` at its end, and
//! a loop that holds a captured local anywhere inside closes at its exit label too (where `break`s land).
use super::heap::{LocVar, Proto};
use super::op::{self, MAX_REGS, MAX_SJ, Op, abc, abx, asbx, jump};
use super::value::Val;
use super::{Error, Lua, Result};
use crate::prelude::*;
use anvil_platform::collections::HashMap;
use anvil_platform::text;

// ---------------------------------------------------------------- lexer

#[derive(Clone, Copy, PartialEq)]
enum Tok {
    Eof,
    Name(u32),
    Str(u32),
    Num(f64),
    And,
    Break,
    Do,
    Else,
    Elseif,
    End,
    False,
    For,
    Function,
    If,
    In,
    Local,
    Nil,
    Not,
    Or,
    Repeat,
    Return,
    Then,
    True,
    Until,
    While,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    Hash,
    EqEq,
    Ne,
    Le,
    Ge,
    Lt,
    Gt,
    Assign,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Colon,
    Comma,
    Dot,
    Concat,
    Dots,
}

fn tok_text(t: Tok) -> &'static str {
    use Tok::*;
    match t {
        Eof => "<eof>",
        Name(_) | Str(_) | Num(_) => "",
        And => "and",
        Break => "break",
        Do => "do",
        Else => "else",
        Elseif => "elseif",
        End => "end",
        False => "false",
        For => "for",
        Function => "function",
        If => "if",
        In => "in",
        Local => "local",
        Nil => "nil",
        Not => "not",
        Or => "or",
        Repeat => "repeat",
        Return => "return",
        Then => "then",
        True => "true",
        Until => "until",
        While => "while",
        Plus => "+",
        Minus => "-",
        Star => "*",
        Slash => "/",
        Percent => "%",
        Caret => "^",
        Hash => "#",
        EqEq => "==",
        Ne => "~=",
        Le => "<=",
        Ge => ">=",
        Lt => "<",
        Gt => ">",
        Assign => "=",
        LParen => "(",
        RParen => ")",
        LBrace => "{",
        RBrace => "}",
        LBracket => "[",
        RBracket => "]",
        Semi => ";",
        Colon => ":",
        Comma => ",",
        Dot => ".",
        Concat => "..",
        Dots => "...",
    }
}

struct Lex<'s> {
    src: &'s [u8],
    pos: usize,
    line: u32,
    tok: Tok,
    /// The current token's line and source start.
    tok_line: u32,
    tok_start: usize,
    tok_end: usize,
    /// The previous token's line (for the ambiguous-call check).
    prev_line: u32,
    ahead: Option<(Tok, u32, usize, usize)>,
    buf: Vec<u8>,
}

impl<'s> Lex<'s> {
    fn new(src: &'s [u8]) -> Self {
        // A first line starting with `#` (a shebang) is skipped, as `luaL_loadfile` does.
        let mut pos = 0;
        if src.first() == Some(&b'#') {
            while pos < src.len() && src[pos] != b'\n' {
                pos += 1;
            }
        }
        Self {
            src,
            pos,
            line: 1,
            tok: Tok::Eof,
            tok_line: 1,
            tok_start: 0,
            tok_end: 0,
            prev_line: 1,
            ahead: None,
            buf: Vec::new(),
        }
    }

    #[inline(always)]
    fn at(&self, i: usize) -> u8 {
        self.src.get(i).copied().unwrap_or(0)
    }

    /// Skips one line break (`\n`, `\r`, `\r\n` or `\n\r`) at `pos`.
    fn newline(&mut self) {
        let c = self.at(self.pos);
        self.pos += 1;
        let d = self.at(self.pos);
        if (d == b'\n' || d == b'\r') && d != c {
            self.pos += 1;
        }
        self.line += 1;
    }

    /// The level of a long bracket `[==[` at `pos`, or `None`.
    fn long_level(&self, at: usize) -> Option<usize> {
        let mut j = at + 1;
        while self.at(j) == b'=' {
            j += 1;
        }
        (self.at(j) == b'[').then_some(j - at - 1)
    }

    /// Reads a long string/comment whose opening bracket starts at `pos`; returns its contents in `buf`.
    fn long_string(&mut self, level: usize, keep: bool) -> core::result::Result<(), &'static str> {
        self.pos += level + 2;
        if matches!(self.at(self.pos), b'\n' | b'\r') {
            self.newline();
        }
        self.buf.clear();
        loop {
            if self.pos >= self.src.len() {
                return Err(if keep {
                    "unfinished long string"
                } else {
                    "unfinished long comment"
                });
            }
            match self.src[self.pos] {
                b']' => {
                    let mut j = self.pos + 1;
                    while self.at(j) == b'=' {
                        j += 1;
                    }
                    if self.at(j) == b']' && j - self.pos - 1 == level {
                        self.pos = j + 1;
                        return Ok(());
                    }
                    if keep {
                        self.buf.push(b']');
                    }
                    self.pos += 1;
                }
                b'\n' | b'\r' => {
                    self.newline();
                    if keep {
                        self.buf.push(b'\n');
                    }
                }
                c => {
                    if keep {
                        self.buf.push(c);
                    }
                    self.pos += 1;
                }
            }
        }
    }

    fn quoted(&mut self, q: u8) -> core::result::Result<(), &'static str> {
        self.pos += 1;
        self.buf.clear();
        loop {
            let c = self.at(self.pos);
            if self.pos >= self.src.len() || c == b'\n' || c == b'\r' {
                return Err("unfinished string");
            }
            if c == q {
                self.pos += 1;
                return Ok(());
            }
            if c != b'\\' {
                self.buf.push(c);
                self.pos += 1;
                continue;
            }
            self.pos += 1;
            let e = self.at(self.pos);
            let out = match e {
                b'a' => 7,
                b'b' => 8,
                b'f' => 12,
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'v' => 11,
                b'\n' | b'\r' => {
                    self.newline();
                    self.buf.push(b'\n');
                    continue;
                }
                b'0'..=b'9' => {
                    let mut v = 0u32;
                    let mut n = 0;
                    while n < 3 && self.at(self.pos).is_ascii_digit() {
                        v = v * 10 + (self.at(self.pos) - b'0') as u32;
                        self.pos += 1;
                        n += 1;
                    }
                    if v > 255 {
                        return Err("escape sequence too large");
                    }
                    self.buf.push(v as u8);
                    continue;
                }
                _ if self.pos >= self.src.len() => return Err("unfinished string"),
                c => c,
            };
            self.buf.push(out);
            self.pos += 1;
        }
    }

    /// Scans the next token.
    fn scan(&mut self, lua: &mut Lua) -> core::result::Result<Tok, String> {
        loop {
            self.tok_start = self.pos;
            if self.pos >= self.src.len() {
                return Ok(Tok::Eof);
            }
            let c = self.src[self.pos];
            let d = self.at(self.pos + 1);
            let t = match c {
                b'\n' | b'\r' => {
                    self.newline();
                    continue;
                }
                b' ' | b'\t' | 11 | 12 => {
                    self.pos += 1;
                    continue;
                }
                b'-' if d == b'-' => {
                    self.pos += 2;
                    if self.at(self.pos) == b'['
                        && let Some(level) = self.long_level(self.pos)
                    {
                        self.long_string(level, false).map_err(String::from)?;
                    } else {
                        while self.pos < self.src.len()
                            && !matches!(self.src[self.pos], b'\n' | b'\r')
                        {
                            self.pos += 1;
                        }
                    }
                    continue;
                }
                b'/' if d == b'/' => {
                    while self.pos < self.src.len() && !matches!(self.src[self.pos], b'\n' | b'\r')
                    {
                        self.pos += 1;
                    }
                    continue;
                }
                b'/' if d == b'*' => {
                    self.pos += 2;
                    while self.pos < self.src.len()
                        && !(self.src[self.pos] == b'*' && self.at(self.pos + 1) == b'/')
                    {
                        if matches!(self.src[self.pos], b'\n' | b'\r') {
                            self.newline();
                        } else {
                            self.pos += 1;
                        }
                    }
                    self.pos = (self.pos + 2).min(self.src.len());
                    continue;
                }
                b'[' => match self.long_level(self.pos) {
                    Some(level) => {
                        self.long_string(level, true).map_err(String::from)?;
                        Tok::Str(
                            lua.heap
                                .intern_fixed(&self.buf)
                                .map_err(|e| e.to_string())?,
                        )
                    }
                    None => {
                        self.pos += 1;
                        Tok::LBracket
                    }
                },
                b'"' | b'\'' => {
                    self.quoted(c).map_err(String::from)?;
                    Tok::Str(
                        lua.heap
                            .intern_fixed(&self.buf)
                            .map_err(|e| e.to_string())?,
                    )
                }
                b'0'..=b'9' => self.number()?,
                b'.' if d.is_ascii_digit() => self.number()?,
                b'.' => {
                    if d == b'.' {
                        if self.at(self.pos + 2) == b'.' {
                            self.pos += 3;
                            Tok::Dots
                        } else {
                            self.pos += 2;
                            Tok::Concat
                        }
                    } else {
                        self.pos += 1;
                        Tok::Dot
                    }
                }
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    let s = self.pos;
                    while self.at(self.pos).is_ascii_alphanumeric() || self.at(self.pos) == b'_' {
                        self.pos += 1;
                    }
                    let w = &self.src[s..self.pos];
                    match w {
                        b"and" => Tok::And,
                        b"break" => Tok::Break,
                        b"do" => Tok::Do,
                        b"else" => Tok::Else,
                        b"elseif" => Tok::Elseif,
                        b"end" => Tok::End,
                        b"false" => Tok::False,
                        b"for" => Tok::For,
                        b"function" => Tok::Function,
                        b"if" => Tok::If,
                        b"in" => Tok::In,
                        b"local" => Tok::Local,
                        b"nil" => Tok::Nil,
                        b"not" => Tok::Not,
                        b"or" => Tok::Or,
                        b"repeat" => Tok::Repeat,
                        b"return" => Tok::Return,
                        b"then" => Tok::Then,
                        b"true" => Tok::True,
                        b"until" => Tok::Until,
                        b"while" => Tok::While,
                        _ => Tok::Name(lua.heap.intern_fixed(w).map_err(|e| e.to_string())?),
                    }
                }
                _ => {
                    let (t, n) = match (c, d) {
                        (b'=', b'=') => (Tok::EqEq, 2),
                        (b'~', b'=') | (b'!', b'=') => (Tok::Ne, 2),
                        (b'<', b'=') => (Tok::Le, 2),
                        (b'>', b'=') => (Tok::Ge, 2),
                        (b'&', b'&') => (Tok::And, 2),
                        (b'|', b'|') => (Tok::Or, 2),
                        (b'!', _) => (Tok::Not, 1),
                        (b'=', _) => (Tok::Assign, 1),
                        (b'<', _) => (Tok::Lt, 1),
                        (b'>', _) => (Tok::Gt, 1),
                        (b'+', _) => (Tok::Plus, 1),
                        (b'-', _) => (Tok::Minus, 1),
                        (b'*', _) => (Tok::Star, 1),
                        (b'/', _) => (Tok::Slash, 1),
                        (b'%', _) => (Tok::Percent, 1),
                        (b'^', _) => (Tok::Caret, 1),
                        (b'#', _) => (Tok::Hash, 1),
                        (b'(', _) => (Tok::LParen, 1),
                        (b')', _) => (Tok::RParen, 1),
                        (b'{', _) => (Tok::LBrace, 1),
                        (b'}', _) => (Tok::RBrace, 1),
                        (b']', _) => (Tok::RBracket, 1),
                        (b';', _) => (Tok::Semi, 1),
                        (b':', _) => (Tok::Colon, 1),
                        (b',', _) => (Tok::Comma, 1),
                        _ => {
                            self.pos += 1;
                            return Err("unexpected symbol".into());
                        }
                    };
                    self.pos += n;
                    t
                }
            };
            return Ok(t);
        }
    }

    fn number(&mut self) -> core::result::Result<Tok, String> {
        let s = self.pos;
        while self.at(self.pos).is_ascii_digit() || self.at(self.pos) == b'.' {
            self.pos += 1;
        }
        if matches!(self.at(self.pos), b'e' | b'E') {
            self.pos += 1;
            if matches!(self.at(self.pos), b'+' | b'-') {
                self.pos += 1;
            }
        }
        while self.at(self.pos).is_ascii_alphanumeric() || self.at(self.pos) == b'_' {
            self.pos += 1;
        }
        super::num::parse_num(&self.src[s..self.pos])
            .map(Tok::Num)
            .ok_or_else(|| "malformed number".into())
    }
}

// ---------------------------------------------------------------- expressions

#[derive(Clone, Copy, PartialEq)]
enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy)]
enum Expr {
    Nil,
    True,
    False,
    Vararg,
    Num(f64),
    Str(u32),
    Local(u8),
    Upval(u8),
    Global(u32),
    Index(u32, u32),
    /// Function, first argument in `exl`, argument count.
    Call(u32, u32, u32),
    /// Object, method name (string), first argument in `exl`, argument count.
    Method(u32, u32, u32, u32),
    /// Child prototype index.
    Func(u32),
    Bin(Bin, u32, u32),
    Not(u32),
    Neg(u32),
    Len(u32),
    And(u32, u32),
    Or(u32, u32),
    /// Items as (key or `NONE`, value) pairs in `exl`: first pair, count.
    Table(u32, u32),
    Paren(u32),
}

const NONE: u32 = u32::MAX;
const NO_JUMP: i32 = -1;
const UNARY: u8 = 8;

/// A comparison or arithmetic operand: a register or a constant index (<= 255).
#[derive(Clone, Copy)]
enum Rk {
    R(usize),
    K(usize),
}

// ---------------------------------------------------------------- function state

struct Active {
    name: u32,
    block: u32,
    locvar: u32,
}

struct Block {
    nactive: usize,
    is_loop: bool,
    /// A local of this block is an upvalue of an inner function.
    captured: bool,
    /// A local of a block nested in this one is.
    inner: bool,
    breaks: i32,
}

#[derive(Default)]
struct Fs {
    code: Vec<u32>,
    lines: Vec<u32>,
    k: Vec<Val>,
    kmap: HashMap<u64, u32>,
    protos: Vec<u32>,
    upvals: Vec<(bool, u8)>,
    upnames: Vec<u32>,
    actives: Vec<Active>,
    blocks: Vec<Block>,
    locvars: Vec<LocVar>,
    nparams: u8,
    vararg: bool,
    free: usize,
    nregs: usize,
    ex_mark: usize,
    exl_mark: usize,
}

struct Compiler<'a, 's> {
    lua: &'a mut Lua,
    lex: Lex<'s>,
    source: u32,
    chunk: String,
    fs: Vec<Fs>,
    ex: Vec<Expr>,
    exline: Vec<u32>,
    exl: Vec<u32>,
    tmp: Vec<u32>,
    /// The line emitted instructions get.
    line: u32,
    hidden: [u32; 6],
}

/// Compiles `src` (chunk name `name`) into a function value.
pub fn compile(lua: &mut Lua, src: &[u8], name: &[u8]) -> Result<Val> {
    let source = lua.heap.intern_fixed(name)?;
    let chunk = super::exec::chunk_id(name);
    let mut hidden = [0; 6];
    for (h, n) in hidden.iter_mut().zip([
        "(for index)",
        "(for limit)",
        "(for step)",
        "(for generator)",
        "(for state)",
        "(for control)",
    ]) {
        *h = lua.heap.intern_fixed(n.as_bytes())?;
    }
    let mut c = Compiler {
        lua,
        lex: Lex::new(src),
        source,
        chunk,
        fs: Vec::new(),
        ex: Vec::new(),
        exline: Vec::new(),
        exl: Vec::new(),
        tmp: Vec::new(),
        line: 1,
        hidden,
    };
    c.next()?;
    c.open_func();
    c.fs_mut().vararg = true;
    c.block()?;
    if c.lex.tok != Tok::Eof {
        return Err(c.err("'<eof>' expected"));
    }
    let p = c.close_func()?;
    let f = c.lua.heap.new_closure(p, Vec::new())?;
    Ok(Val::func(f))
}

impl Compiler<'_, '_> {
    // ---- tokens ----

    fn next(&mut self) -> Result<()> {
        self.lex.prev_line = self.lex.tok_line;
        if let Some((t, l, s, e)) = self.lex.ahead.take() {
            self.lex.tok = t;
            self.lex.tok_line = l;
            self.lex.tok_start = s;
            self.lex.tok_end = e;
            return Ok(());
        }
        match self.lex.scan(self.lua) {
            Ok(t) => {
                self.lex.tok = t;
                self.lex.tok_line = self.lex.line;
                self.lex.tok_end = self.lex.pos;
                Ok(())
            }
            Err(m) => {
                self.lex.tok_line = self.lex.line;
                let near = String::from_utf8_lossy(
                    &self.lex.src[self.lex.tok_start..self.lex.pos.min(self.lex.src.len())],
                )
                .into_owned();
                Err(Error::Syntax(format!(
                    self.chunk,
                    ":", self.lex.line, ": ", m, " near '", near, "'"
                )))
            }
        }
    }

    fn peek(&mut self) -> Result<Tok> {
        if self.lex.ahead.is_none() {
            let (t, l, s, e, pl) = (
                self.lex.tok,
                self.lex.tok_line,
                self.lex.tok_start,
                self.lex.tok_end,
                self.lex.prev_line,
            );
            self.next()?;
            self.lex.ahead = Some((
                self.lex.tok,
                self.lex.tok_line,
                self.lex.tok_start,
                self.lex.tok_end,
            ));
            self.lex.tok = t;
            self.lex.tok_line = l;
            self.lex.tok_start = s;
            self.lex.tok_end = e;
            self.lex.prev_line = pl;
        }
        Ok(self.lex.ahead.expect("set above").0)
    }

    fn tok_display(&self) -> String {
        match self.lex.tok {
            Tok::Name(_) | Tok::Str(_) | Tok::Num(_) => {
                String::from_utf8_lossy(&self.lex.src[self.lex.tok_start..self.lex.tok_end])
                    .into_owned()
            }
            t => tok_text(t).into(),
        }
    }

    #[cold]
    fn err(&self, msg: &str) -> Error {
        Error::Syntax(format!(
            self.chunk,
            ":",
            self.lex.tok_line,
            ": ",
            msg,
            " near '",
            self.tok_display(),
            "'"
        ))
    }

    #[cold]
    fn err_plain(&self, msg: &str) -> Error {
        Error::Syntax(format!(self.chunk, ":", self.lex.tok_line, ": ", msg))
    }

    fn check(&mut self, t: Tok) -> Result<()> {
        if self.lex.tok != t {
            return Err(self.err(&text!("'", tok_text(t), "' expected")));
        }
        self.next()
    }

    fn check_match(&mut self, what: Tok, who: Tok, line: u32) -> Result<()> {
        if self.lex.tok == what {
            return self.next();
        }
        if line == self.lex.tok_line {
            Err(self.err(&text!("'", tok_text(what), "' expected")))
        } else {
            Err(self.err(&text!(
                "'",
                tok_text(what),
                "' expected (to close '",
                tok_text(who),
                "' at line ",
                line,
                ")"
            )))
        }
    }

    fn name(&mut self) -> Result<u32> {
        match self.lex.tok {
            Tok::Name(n) => {
                self.next()?;
                Ok(n)
            }
            _ => Err(self.err("<name> expected")),
        }
    }

    fn block_follow(&self) -> bool {
        matches!(
            self.lex.tok,
            Tok::Else | Tok::Elseif | Tok::End | Tok::Until | Tok::Eof
        )
    }

    // ---- function state ----

    fn fs(&self) -> &Fs {
        self.fs.last().expect("a function is open")
    }

    fn fs_mut(&mut self) -> &mut Fs {
        self.fs.last_mut().expect("a function is open")
    }

    fn open_func(&mut self) {
        let fs = Fs {
            ex_mark: self.ex.len(),
            exl_mark: self.exl.len(),
            blocks: vec![Block {
                nactive: 0,
                is_loop: false,
                captured: false,
                inner: false,
                breaks: NO_JUMP,
            }],
            ..Default::default()
        };
        self.fs.push(fs);
    }

    /// Ends the innermost function: its prototype's handle.
    fn close_func(&mut self) -> Result<u32> {
        self.line = self.lex.tok_line;
        self.emit(abc(Op::RETURN, 0, 1, 0));
        let pc = self.fs().code.len() as u32;
        let mut fs = self.fs.pop().expect("a function is open");
        for a in &fs.actives {
            fs.locvars[a.locvar as usize].end = pc;
        }
        self.ex.truncate(fs.ex_mark);
        self.exline.truncate(fs.ex_mark);
        self.exl.truncate(fs.exl_mark);
        let p = Proto {
            nparams: fs.nparams,
            vararg: fs.vararg,
            nregs: fs.nregs.max(2) as u8,
            code: fs.code,
            lines: fs.lines,
            k: fs.k,
            protos: fs.protos,
            upvals: fs.upvals,
            upnames: fs.upnames,
            source: self.source,
            locvars: fs.locvars,
        };
        self.lua.heap.mem.charge(p.code.len() * 8 + p.k.len() * 8)?;
        self.lua.heap.protos.push(p);
        Ok(self.lua.heap.protos.len() as u32 - 1)
    }

    fn nactive(&self) -> usize {
        self.fs().actives.len()
    }

    /// Makes the next local (register `nactive`, already reserved) visible.
    fn activate(&mut self, name: u32) -> Result<()> {
        let fs = self.fs_mut();
        if fs.actives.len() >= 200 {
            return Err(self.err_plain("too many local variables"));
        }
        let fs = self.fs_mut();
        let reg = fs.actives.len();
        debug_assert!(reg < fs.free);
        let pc = fs.code.len() as u32;
        fs.locvars.push(LocVar {
            name,
            reg: reg as u8,
            start: pc,
            end: pc,
        });
        let block = fs.blocks.len() as u32 - 1;
        let locvar = fs.locvars.len() as u32 - 1;
        fs.actives.push(Active {
            name,
            block,
            locvar,
        });
        Ok(())
    }

    fn enter_block(&mut self, is_loop: bool) {
        let n = self.nactive();
        self.fs_mut().blocks.push(Block {
            nactive: n,
            is_loop,
            captured: false,
            inner: false,
            breaks: NO_JUMP,
        });
    }

    /// Ends the innermost block: its locals go out of scope (closed if captured).
    fn leave_block(&mut self) -> Block {
        let fs = self.fs.last_mut().expect("a function is open");
        let b = fs.blocks.pop().expect("a block is open");
        let pc = fs.code.len() as u32;
        for a in &fs.actives[b.nactive..] {
            fs.locvars[a.locvar as usize].end = pc;
        }
        fs.actives.truncate(b.nactive);
        fs.free = b.nactive;
        if let Some(p) = fs.blocks.last_mut() {
            p.inner |= b.captured || b.inner;
        }
        if b.captured {
            self.emit(abc(Op::CLOSE, b.nactive as u32, 0, 0));
        }
        b
    }

    /// `block` in a block scope of its own.
    fn scoped_block(&mut self) -> Result<()> {
        self.enter_block(false);
        self.block()?;
        self.leave_block();
        Ok(())
    }

    // ---- names ----

    fn find_local(&self, f: usize, name: u32) -> Option<usize> {
        self.fs[f].actives.iter().rposition(|a| a.name == name)
    }

    fn find_upval(&mut self, f: usize, name: u32) -> Result<Option<u8>> {
        if let Some(i) = self.fs[f].upnames.iter().position(|&n| n == name) {
            return Ok(Some(i as u8));
        }
        if f == 0 {
            return Ok(None);
        }
        let desc = if let Some(r) = self.find_local(f - 1, name) {
            let parent = &mut self.fs[f - 1];
            let b = parent.actives[r].block as usize;
            parent.blocks[b].captured = true;
            (true, r as u8)
        } else {
            match self.find_upval(f - 1, name)? {
                Some(u) => (false, u),
                None => return Ok(None),
            }
        };
        let fs = &mut self.fs[f];
        if fs.upvals.len() >= 255 {
            return Err(self.err_plain("too many upvalues"));
        }
        let fs = &mut self.fs[f];
        fs.upvals.push(desc);
        fs.upnames.push(name);
        Ok(Some(fs.upvals.len() as u8 - 1))
    }

    fn resolve(&mut self, name: u32) -> Result<Expr> {
        let f = self.fs.len() - 1;
        if let Some(r) = self.find_local(f, name) {
            return Ok(Expr::Local(r as u8));
        }
        Ok(match self.find_upval(f, name)? {
            Some(u) => Expr::Upval(u),
            None => Expr::Global(name),
        })
    }

    // ---- emission ----

    fn emit(&mut self, i: u32) -> usize {
        let line = self.line;
        let fs = self.fs_mut();
        fs.code.push(i);
        fs.lines.push(line);
        fs.code.len() - 1
    }

    fn pc(&self) -> usize {
        self.fs().code.len()
    }

    fn emit_jump(&mut self) -> i32 {
        self.emit(jump(Op::JMP, NO_JUMP)) as i32
    }

    fn patch_to(&mut self, mut list: i32, target: usize) -> Result<()> {
        while list != NO_JUMP {
            let pos = list as usize;
            let w = self.fs().code[pos];
            let next = op::sj(w) as i32;
            let off = target as i32 - (pos as i32 + 1);
            if off.abs() > MAX_SJ {
                return Err(self.err_plain("control structure too long"));
            }
            self.fs_mut().code[pos] = (w & 0xFF) | ((off as u32) << 8);
            list = next;
        }
        Ok(())
    }

    fn patch_here(&mut self, list: i32) -> Result<()> {
        let pc = self.pc();
        self.patch_to(list, pc)
    }

    fn concat_jumps(&mut self, l1: i32, l2: i32) -> i32 {
        if l1 == NO_JUMP {
            return l2;
        }
        if l2 == NO_JUMP {
            return l1;
        }
        let mut p = l1 as usize;
        loop {
            let w = self.fs().code[p];
            let next = op::sj(w) as i32;
            if next == NO_JUMP {
                self.fs_mut().code[p] = (w & 0xFF) | ((l2 as u32) << 8);
                return l1;
            }
            p = next as usize;
        }
    }

    fn jump_back(&mut self, target: usize) -> Result<()> {
        let off = target as i32 - (self.pc() as i32 + 1);
        if off.abs() > MAX_SJ {
            return Err(self.err_plain("control structure too long"));
        }
        self.emit(jump(Op::JMPBACK, off));
        Ok(())
    }

    fn reserve(&mut self, n: usize) -> Result<()> {
        let fs = self.fs_mut();
        fs.free += n;
        if fs.free > MAX_REGS {
            return Err(self.err_plain("function or expression too complex"));
        }
        let fs = self.fs_mut();
        fs.nregs = fs.nregs.max(fs.free);
        Ok(())
    }

    fn free_reg(&mut self, r: usize) {
        let fs = self.fs_mut();
        if r >= fs.actives.len() {
            debug_assert!(r + 1 == fs.free);
            fs.free -= 1;
        }
    }

    fn free_rk(&mut self, x: Rk) {
        if let Rk::R(r) = x {
            self.free_reg(r);
        }
    }

    fn k(&mut self, v: Val) -> Result<usize> {
        let fs = self.fs_mut();
        if let Some(&i) = fs.kmap.get(&v.0) {
            return Ok(i as usize);
        }
        let i = fs.k.len();
        if i > u16::MAX as usize {
            return Err(self.err_plain("constant table overflow"));
        }
        let fs = self.fs_mut();
        fs.k.push(v);
        fs.kmap.insert(v.0, i as u32);
        Ok(i)
    }

    fn load_num(&mut self, dst: usize, n: f64) -> Result<()> {
        let i = n as i16;
        if i as f64 == n && !(n == 0.0 && n.is_sign_negative()) {
            self.emit(asbx(Op::LOADI, dst as u32, i as i32));
        } else {
            let k = self.k(Val::num(n))?;
            self.emit(abx(Op::LOADK, dst as u32, k as u32));
        }
        Ok(())
    }

    // ---- expression nodes ----

    fn node(&mut self, e: Expr, line: u32) -> u32 {
        self.ex.push(e);
        self.exline.push(line);
        self.ex.len() as u32 - 1
    }

    #[inline]
    fn e(&self, e: u32) -> Expr {
        self.ex[e as usize]
    }

    fn set_line(&mut self, e: u32) {
        self.line = self.exline[e as usize];
    }

    fn is_multi(&self, e: u32) -> bool {
        matches!(self.e(e), Expr::Call(..) | Expr::Method(..) | Expr::Vararg)
    }

    /// The constant value of a literal.
    fn const_of(&self, e: u32) -> Option<Val> {
        match self.e(e) {
            Expr::Nil => Some(Val::NIL),
            Expr::True => Some(Val::TRUE),
            Expr::False => Some(Val::FALSE),
            Expr::Num(n) => Some(Val::num(n)),
            Expr::Str(s) => Some(Val::str(s)),
            _ => None,
        }
    }

    /// A number or string literal as an 8-bit constant index.
    fn small_k(&mut self, e: u32, any: bool) -> Result<Option<usize>> {
        let v = match self.e(e) {
            Expr::Num(n) => Val::num(n),
            Expr::Str(s) => Val::str(s),
            _ if any => match self.const_of(e) {
                Some(v) => v,
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        let k = self.k(v)?;
        Ok((k <= 255).then_some(k))
    }

    // ---- expression code ----

    /// The value of `e` in register `dst` (allocated, below `free`).
    fn exp2reg(&mut self, e: u32, dst: usize) -> Result<()> {
        let d = dst as u32;
        match self.e(e) {
            Expr::Nil => {
                self.set_line(e);
                self.emit(abc(Op::LOADNIL, d, 0, 0));
            }
            Expr::True | Expr::False => {
                self.set_line(e);
                let b = matches!(self.e(e), Expr::True) as u32;
                self.emit(abc(Op::LOADBOOL, d, b, 0));
            }
            Expr::Num(n) => {
                self.set_line(e);
                self.load_num(dst, n)?;
            }
            Expr::Str(s) => {
                self.set_line(e);
                let k = self.k(Val::str(s))?;
                self.emit(abx(Op::LOADK, d, k as u32));
            }
            Expr::Vararg => {
                self.set_line(e);
                self.emit(abc(Op::VARARG, d, 2, 0));
            }
            Expr::Local(r) => {
                if r as usize != dst {
                    self.set_line(e);
                    self.emit(abc(Op::MOVE, d, r as u32, 0));
                }
            }
            Expr::Upval(u) => {
                self.set_line(e);
                self.emit(abc(Op::GETUPVAL, d, u as u32, 0));
            }
            Expr::Global(n) => {
                self.set_line(e);
                let k = self.k(Val::str(n))?;
                self.emit(abx(Op::GETGLOBAL, d, k as u32));
            }
            Expr::Index(o, key) => {
                let ro = self.exp2anyreg(o)?;
                if let (Expr::Str(_), Some(k)) = (self.e(key), self.small_k(key, false)?) {
                    self.set_line(e);
                    self.emit(abc(Op::GETFIELD, d, ro as u32, k as u32));
                } else {
                    let rk = self.exp2anyreg(key)?;
                    self.set_line(e);
                    self.emit(abc(Op::GETTABLE, d, ro as u32, rk as u32));
                    self.free_reg(rk);
                }
                self.free_reg(ro);
            }
            Expr::Call(..) | Expr::Method(..) => {
                let base = self.fs().free;
                self.gen_call(e, 1, false)?;
                self.emit(abc(Op::MOVE, d, base as u32, 0));
            }
            Expr::Func(i) => {
                self.set_line(e);
                self.emit(abx(Op::CLOSURE, d, i));
            }
            Expr::Bin(op, l, r) => match op {
                Bin::Concat => {
                    let base = self.fs().free;
                    self.gen_concat(e, base)?;
                    self.emit(abc(Op::MOVE, d, base as u32, 0));
                }
                Bin::Eq | Bin::Ne | Bin::Lt | Bin::Le | Bin::Gt | Bin::Ge => {
                    let j = self.cond_jump(e, true)?;
                    self.emit(abc(Op::LOADBOOL, d, 0, 1));
                    self.patch_here(j)?;
                    self.emit(abc(Op::LOADBOOL, d, 1, 0));
                }
                _ => self.gen_arith(e, op, l, r, dst)?,
            },
            Expr::Not(x) | Expr::Neg(x) | Expr::Len(x) => {
                let rx = self.exp2anyreg(x)?;
                self.free_reg(rx);
                self.set_line(e);
                let o = match self.e(e) {
                    Expr::Not(_) => Op::NOT,
                    Expr::Neg(_) => Op::UNM,
                    _ => Op::LEN,
                };
                self.emit(abc(o, d, rx as u32, 0));
            }
            Expr::And(l, r) | Expr::Or(l, r) => {
                if dst < self.nactive() {
                    // A local target is written only once both operands are read.
                    let t = self.exp2next(e)?;
                    self.emit(abc(Op::MOVE, d, t as u32, 0));
                    self.free_reg(t);
                    return Ok(());
                }
                let is_and = matches!(self.e(e), Expr::And(..));
                self.exp2reg(l, dst)?;
                self.set_line(e);
                self.emit(abc(Op::TEST, d, (!is_and) as u32, 0));
                let j = self.emit_jump();
                self.exp2reg(r, dst)?;
                self.patch_here(j)?;
            }
            Expr::Table(..) => {
                let base = self.fs().free;
                self.reserve(1)?;
                self.gen_table(e, base)?;
                self.emit(abc(Op::MOVE, d, base as u32, 0));
                self.free_reg(base);
            }
            Expr::Paren(x) => self.exp2reg(x, dst)?,
        }
        Ok(())
    }

    /// The value of `e` in a new register at `free`.
    fn exp2next(&mut self, e: u32) -> Result<usize> {
        let base = self.fs().free;
        match self.e(e) {
            Expr::Call(..) | Expr::Method(..) => {
                self.gen_call(e, 1, false)?;
                self.reserve(1)?;
            }
            Expr::Table(..) => {
                self.reserve(1)?;
                self.gen_table(e, base)?;
            }
            Expr::Bin(Bin::Concat, ..) => {
                self.gen_concat(e, base)?;
                self.reserve(1)?;
            }
            Expr::Paren(x) => return self.exp2next(x),
            _ => {
                self.reserve(1)?;
                self.exp2reg(e, base)?;
            }
        }
        Ok(base)
    }

    /// `e` in some register: a local's own, or a new one.
    fn exp2anyreg(&mut self, e: u32) -> Result<usize> {
        match self.e(e) {
            Expr::Local(r) => Ok(r as usize),
            Expr::Paren(x) => self.exp2anyreg(x),
            _ => self.exp2next(e),
        }
    }

    /// A call (or `...`) with `nres` results (-1: all) at `free`, which stays there.
    fn gen_multi(&mut self, e: u32, nres: i32) -> Result<()> {
        if let Expr::Vararg = self.e(e) {
            self.set_line(e);
            let base = self.fs().free as u32;
            if nres > 0 {
                self.reserve(nres as usize)?;
                self.fs_mut().free = base as usize;
            }
            self.emit(abc(Op::VARARG, base, (nres + 1) as u32, 0));
            Ok(())
        } else {
            self.gen_call(e, nres, false)
        }
    }

    /// Emits call `e` at `free` (= its base) wanting `nres` results; `free` is the base again afterwards.
    fn gen_call(&mut self, e: u32, nres: i32, tail: bool) -> Result<()> {
        let base = self.fs().free;
        let (args, n) = match self.e(e) {
            Expr::Call(f, args, n) => {
                let fb = self.exp2next(f)?;
                debug_assert!(fb == base);
                (args, n)
            }
            Expr::Method(o, name, args, n) => {
                let ro = self.exp2anyreg(o)?;
                if ro == base {
                    self.reserve(1)?;
                } else {
                    self.reserve(2)?;
                }
                let k = self.k(Val::str(name))?;
                self.set_line(e);
                if k <= 255 {
                    self.emit(abc(Op::SELF, base as u32, ro as u32, k as u32));
                } else {
                    self.emit(abc(Op::MOVE, base as u32 + 1, ro as u32, 0));
                    self.emit(abx(Op::LOADK, base as u32, k as u32));
                    self.emit(abc(Op::GETTABLE, base as u32, base as u32 + 1, base as u32));
                }
                (args, n)
            }
            _ => unreachable!(),
        };
        let mut multi = false;
        for j in 0..n {
            let a = self.exl[(args + j) as usize];
            if j == n - 1 && self.is_multi(a) {
                self.gen_multi(a, -1)?;
                multi = true;
            } else {
                self.exp2next(a)?;
            }
        }
        let b = if multi {
            0
        } else {
            (self.fs().free - base) as u32
        };
        self.set_line(e);
        let o = if tail { Op::TAILCALL } else { Op::CALL };
        let fs = self.fs_mut();
        fs.nregs = fs.nregs.max(base + nres.max(1) as usize);
        self.emit(abc(o, base as u32, b, (nres + 1) as u32));
        self.fs_mut().free = base;
        Ok(())
    }

    /// `a .. b .. c` into register `base` (= `free`, left reserved by the caller).
    fn gen_concat(&mut self, e: u32, base: usize) -> Result<()> {
        let mut cur = e;
        let mut n = 0;
        while let Expr::Bin(Bin::Concat, l, r) = self.e(cur) {
            self.exp2next(l)?;
            n += 1;
            cur = r;
        }
        self.exp2next(cur)?;
        n += 1;
        self.set_line(e);
        self.emit(abc(
            Op::CONCAT,
            base as u32,
            base as u32,
            (base + n - 1) as u32,
        ));
        self.fs_mut().free = base;
        Ok(())
    }

    fn gen_arith(&mut self, e: u32, op: Bin, l: u32, r: u32, dst: usize) -> Result<()> {
        let idx = match op {
            Bin::Add => 0,
            Bin::Sub => 1,
            Bin::Mul => 2,
            Bin::Div => 3,
            Bin::Mod => 4,
            _ => 5,
        };
        let numk = |c: &Self, x: u32| matches!(c.e(x), Expr::Num(_));
        if numk(self, l)
            && let Some(kl) = self.small_k(l, false)?
        {
            let ry = self.exp2anyreg(r)?;
            self.free_reg(ry);
            self.set_line(e);
            self.emit(abc(
                Op::from_u8(Op::KADD as u8 + idx),
                dst as u32,
                kl as u32,
                ry as u32,
            ));
        } else if numk(self, r)
            && let Some(kr) = self.small_k(r, false)?
        {
            let rx = self.exp2anyreg(l)?;
            self.free_reg(rx);
            self.set_line(e);
            self.emit(abc(
                Op::from_u8(Op::ADDK as u8 + idx),
                dst as u32,
                rx as u32,
                kr as u32,
            ));
        } else {
            let rx = self.exp2anyreg(l)?;
            let ry = self.exp2anyreg(r)?;
            self.free_reg(ry);
            self.free_reg(rx);
            self.set_line(e);
            self.emit(abc(
                Op::from_u8(Op::ADD as u8 + idx),
                dst as u32,
                rx as u32,
                ry as u32,
            ));
        }
        Ok(())
    }

    /// Code that jumps (the returned list) when `e`'s truth equals `jif`, and falls through otherwise.
    fn cond_jump(&mut self, e: u32, jif: bool) -> Result<i32> {
        Ok(match self.e(e) {
            Expr::Not(x) => self.cond_jump(x, !jif)?,
            Expr::Paren(x) => self.cond_jump(x, jif)?,
            Expr::And(l, r) => {
                if jif {
                    let skip = self.cond_jump(l, false)?;
                    let t = self.cond_jump(r, true)?;
                    self.patch_here(skip)?;
                    t
                } else {
                    let a = self.cond_jump(l, false)?;
                    let b = self.cond_jump(r, false)?;
                    self.concat_jumps(a, b)
                }
            }
            Expr::Or(l, r) => {
                if jif {
                    let a = self.cond_jump(l, true)?;
                    let b = self.cond_jump(r, true)?;
                    self.concat_jumps(a, b)
                } else {
                    let skip = self.cond_jump(l, true)?;
                    let t = self.cond_jump(r, false)?;
                    self.patch_here(skip)?;
                    t
                }
            }
            Expr::Nil | Expr::False => {
                if jif {
                    NO_JUMP
                } else {
                    self.set_line(e);
                    self.emit_jump()
                }
            }
            Expr::True | Expr::Num(_) | Expr::Str(_) => {
                if jif {
                    self.set_line(e);
                    self.emit_jump()
                } else {
                    NO_JUMP
                }
            }
            Expr::Bin(op @ (Bin::Eq | Bin::Ne | Bin::Lt | Bin::Le | Bin::Gt | Bin::Ge), l, r) => {
                self.gen_cmp(e, op, l, r, jif)?
            }
            _ => {
                let r = self.exp2anyreg(e)?;
                self.free_reg(r);
                self.set_line(e);
                self.emit(abc(Op::TEST, r as u32, jif as u32, 0));
                self.emit_jump()
            }
        })
    }

    fn gen_cmp(&mut self, e: u32, op: Bin, l: u32, r: u32, jif: bool) -> Result<i32> {
        let flag = if op == Bin::Ne { !jif } else { jif };
        let eq = matches!(op, Bin::Eq | Bin::Ne);
        // (opcode, register operand, other operand)
        let (o, x, y) = if let Some(kr) = self.small_k(r, eq)? {
            let x = self.exp2anyreg(l)?;
            let o = match op {
                Bin::Eq | Bin::Ne => Op::EQK,
                Bin::Lt => Op::LTK,
                Bin::Le => Op::LEK,
                Bin::Gt => Op::GTK,
                _ => Op::GEK,
            };
            (o, x, Rk::K(kr))
        } else if let Some(kl) = self.small_k(l, eq)? {
            let y = self.exp2anyreg(r)?;
            let o = match op {
                Bin::Eq | Bin::Ne => Op::EQK,
                Bin::Lt => Op::GTK,
                Bin::Le => Op::GEK,
                Bin::Gt => Op::LTK,
                _ => Op::LEK,
            };
            (o, y, Rk::K(kl))
        } else {
            let x = self.exp2anyreg(l)?;
            let y = self.exp2anyreg(r)?;
            match op {
                Bin::Eq | Bin::Ne => (Op::EQ, x, Rk::R(y)),
                Bin::Lt => (Op::LT, x, Rk::R(y)),
                Bin::Le => (Op::LE, x, Rk::R(y)),
                // `l > r` is `r < l`: both are already evaluated in order.
                Bin::Gt => (Op::LT, y, Rk::R(x)),
                _ => (Op::LE, y, Rk::R(x)),
            }
        };
        let other = match y {
            Rk::R(r) | Rk::K(r) => r,
        };
        // Free in stack order: the higher register first.
        if let Rk::R(ry) = y
            && ry > x
        {
            self.free_reg(ry);
            self.free_reg(x);
        } else {
            self.free_reg(x);
            self.free_rk(y);
        }
        self.set_line(e);
        self.emit(abc(o, flag as u32, x as u32, other as u32));
        Ok(self.emit_jump())
    }

    /// Builds table constructor `e` in register `base` (reserved, `free` = base + 1).
    fn gen_table(&mut self, e: u32, base: usize) -> Result<()> {
        let Expr::Table(items, n) = self.e(e) else {
            unreachable!()
        };
        let (mut narr, mut nhash) = (0u32, 0u32);
        for j in 0..n {
            if self.exl[(items + 2 * j) as usize] == NONE {
                narr += 1;
            } else {
                nhash += 1;
            }
        }
        self.set_line(e);
        self.emit(abc(
            Op::NEWTABLE,
            base as u32,
            narr.min(255),
            nhash.min(255),
        ));
        let mut pending = 0u32;
        let mut next = 1u32;
        for j in 0..n {
            let key = self.exl[(items + 2 * j) as usize];
            let v = self.exl[(items + 2 * j + 1) as usize];
            if key == NONE {
                if j == n - 1 && self.is_multi(v) {
                    self.gen_multi(v, -1)?;
                    self.set_line(e);
                    self.emit(abc(Op::SETLIST, base as u32, 0, 0));
                    self.emit(next);
                    pending = 0;
                    self.fs_mut().free = base + 1;
                    continue;
                }
                self.exp2next(v)?;
                pending += 1;
                if pending == 50 {
                    self.set_line(e);
                    self.emit(abc(Op::SETLIST, base as u32, pending, 0));
                    self.emit(next);
                    next += pending;
                    pending = 0;
                    self.fs_mut().free = base + 1;
                }
            } else if let (Expr::Str(_), Some(k)) = (self.e(key), self.small_k(key, false)?) {
                let rv = self.exp2anyreg(v)?;
                self.free_reg(rv);
                self.set_line(e);
                self.emit(abc(Op::SETFIELD, base as u32, k as u32, rv as u32));
            } else {
                let rk = self.exp2anyreg(key)?;
                let rv = self.exp2anyreg(v)?;
                self.free_reg(rv);
                self.free_reg(rk);
                self.set_line(e);
                self.emit(abc(Op::SETTABLE, base as u32, rk as u32, rv as u32));
            }
        }
        if pending > 0 {
            self.set_line(e);
            self.emit(abc(Op::SETLIST, base as u32, pending, 0));
            self.emit(next);
            self.fs_mut().free = base + 1;
        }
        Ok(())
    }

    /// Evaluates `list` into consecutive registers from `free`, adjusted to `want` values (-1: all, the last
    /// expression's results included). Whether the count is open (results up to the top).
    fn explist_next(&mut self, start: u32, n: u32, want: i32) -> Result<bool> {
        let base = self.fs().free;
        for j in 0..n {
            let e = self.exl[(start + j) as usize];
            let last = j == n - 1;
            if last && self.is_multi(e) && (want < 0 || want as u32 > n - 1) {
                let r = if want < 0 { -1 } else { want - (n as i32 - 1) };
                self.gen_multi(e, r)?;
                if r > 0 {
                    self.reserve(r as usize)?;
                }
                return Ok(want < 0);
            }
            self.exp2next(e)?;
        }
        if want >= 0 {
            let want = want as u32;
            if n < want {
                let free = self.fs().free as u32;
                self.emit(abc(Op::LOADNIL, free, want - n - 1, 0));
                self.reserve((want - n) as usize)?;
            } else if n > want {
                self.fs_mut().free = base + want as usize;
            }
        }
        Ok(false)
    }

    // ---- expression parsing ----

    fn expr(&mut self) -> Result<u32> {
        self.subexpr(0)
    }

    fn subexpr(&mut self, limit: u8) -> Result<u32> {
        let line = self.lex.tok_line;
        let mut e = match self.lex.tok {
            Tok::Not => {
                self.next()?;
                let x = self.subexpr(UNARY)?;
                match self.e(x) {
                    Expr::Nil | Expr::False => self.node(Expr::True, line),
                    Expr::True | Expr::Num(_) | Expr::Str(_) => self.node(Expr::False, line),
                    _ => self.node(Expr::Not(x), line),
                }
            }
            Tok::Minus => {
                self.next()?;
                let x = self.subexpr(UNARY)?;
                match self.e(x) {
                    Expr::Num(n) => self.node(Expr::Num(-n), line),
                    _ => self.node(Expr::Neg(x), line),
                }
            }
            Tok::Hash => {
                self.next()?;
                let x = self.subexpr(UNARY)?;
                self.node(Expr::Len(x), line)
            }
            _ => self.simpleexp()?,
        };
        loop {
            let (op, lp, rp) = match self.lex.tok {
                Tok::Or => (None, 1, 1),
                Tok::And => (Some(None), 2, 2),
                Tok::EqEq => (Some(Some(Bin::Eq)), 3, 3),
                Tok::Ne => (Some(Some(Bin::Ne)), 3, 3),
                Tok::Lt => (Some(Some(Bin::Lt)), 3, 3),
                Tok::Le => (Some(Some(Bin::Le)), 3, 3),
                Tok::Gt => (Some(Some(Bin::Gt)), 3, 3),
                Tok::Ge => (Some(Some(Bin::Ge)), 3, 3),
                Tok::Concat => (Some(Some(Bin::Concat)), 5, 4),
                Tok::Plus => (Some(Some(Bin::Add)), 6, 6),
                Tok::Minus => (Some(Some(Bin::Sub)), 6, 6),
                Tok::Star => (Some(Some(Bin::Mul)), 7, 7),
                Tok::Slash => (Some(Some(Bin::Div)), 7, 7),
                Tok::Percent => (Some(Some(Bin::Mod)), 7, 7),
                Tok::Caret => (Some(Some(Bin::Pow)), 10, 9),
                _ => break,
            };
            if lp <= limit {
                break;
            }
            let line = self.lex.tok_line;
            self.next()?;
            let r = self.subexpr(rp)?;
            e = match op {
                None => self.node(Expr::Or(e, r), line),
                Some(None) => self.node(Expr::And(e, r), line),
                Some(Some(b)) => self.make_bin(b, e, r, line),
            };
        }
        Ok(e)
    }

    fn make_bin(&mut self, b: Bin, l: u32, r: u32, line: u32) -> u32 {
        if let (Expr::Num(x), Expr::Num(y)) = (self.e(l), self.e(r)) {
            let v = match b {
                Bin::Add => Some(x + y),
                Bin::Sub => Some(x - y),
                Bin::Mul => Some(x * y),
                Bin::Div if y != 0.0 => Some(x / y),
                Bin::Mod if y != 0.0 => Some(x - (x / y).floor() * y),
                Bin::Pow => Some(x.powf(y)),
                _ => None,
            };
            if let Some(v) = v
                && !v.is_nan()
            {
                return self.node(Expr::Num(v), line);
            }
        }
        self.node(Expr::Bin(b, l, r), line)
    }

    fn simpleexp(&mut self) -> Result<u32> {
        let line = self.lex.tok_line;
        let e = match self.lex.tok {
            Tok::Num(n) => Expr::Num(n),
            Tok::Str(s) => Expr::Str(s),
            Tok::Nil => Expr::Nil,
            Tok::True => Expr::True,
            Tok::False => Expr::False,
            Tok::Dots => {
                if !self.fs().vararg {
                    return Err(self.err("cannot use '...' outside a vararg function"));
                }
                Expr::Vararg
            }
            Tok::LBrace => return self.constructor(),
            Tok::Function => {
                self.next()?;
                let f = self.body(false, line)?;
                return Ok(self.node(Expr::Func(f), line));
            }
            _ => return self.suffixedexp(),
        };
        self.next()?;
        Ok(self.node(e, line))
    }

    fn primaryexp(&mut self) -> Result<u32> {
        let line = self.lex.tok_line;
        match self.lex.tok {
            Tok::Name(n) => {
                self.next()?;
                let e = self.resolve(n)?;
                Ok(self.node(e, line))
            }
            Tok::LParen => {
                self.next()?;
                let e = self.expr()?;
                self.check_match(Tok::RParen, Tok::LParen, line)?;
                Ok(self.node(Expr::Paren(e), line))
            }
            _ => Err(self.err("unexpected symbol")),
        }
    }

    fn suffixedexp(&mut self) -> Result<u32> {
        let mut e = self.primaryexp()?;
        loop {
            let line = self.lex.tok_line;
            match self.lex.tok {
                Tok::Dot => {
                    self.next()?;
                    let n = self.name()?;
                    let k = self.node(Expr::Str(n), line);
                    e = self.node(Expr::Index(e, k), line);
                }
                Tok::LBracket => {
                    self.next()?;
                    let k = self.expr()?;
                    self.check(Tok::RBracket)?;
                    e = self.node(Expr::Index(e, k), line);
                }
                Tok::Colon => {
                    self.next()?;
                    let n = self.name()?;
                    let line = self.lex.tok_line;
                    let (a, c) = self.funcargs()?;
                    e = self.node(Expr::Method(e, n, a, c), line);
                }
                Tok::LParen | Tok::Str(_) | Tok::LBrace => {
                    let (a, c) = self.funcargs()?;
                    e = self.node(Expr::Call(e, a, c), line);
                }
                _ => return Ok(e),
            }
        }
    }

    /// Moves the ids pushed on `tmp` since `mark` into `exl`: their first index there.
    fn take_tmp(&mut self, mark: usize) -> u32 {
        let start = self.exl.len() as u32;
        self.exl.extend_from_slice(&self.tmp[mark..]);
        self.tmp.truncate(mark);
        start
    }

    fn funcargs(&mut self) -> Result<(u32, u32)> {
        let line = self.lex.tok_line;
        match self.lex.tok {
            Tok::LParen => {
                if line != self.lex.prev_line {
                    return Err(self.err("ambiguous syntax (function call x new statement)"));
                }
                self.next()?;
                if self.lex.tok == Tok::RParen {
                    self.next()?;
                    return Ok((self.exl.len() as u32, 0));
                }
                let r = self.explist()?;
                self.check_match(Tok::RParen, Tok::LParen, line)?;
                Ok(r)
            }
            Tok::LBrace => {
                let t = self.constructor()?;
                let start = self.exl.len() as u32;
                self.exl.push(t);
                Ok((start, 1))
            }
            Tok::Str(s) => {
                self.next()?;
                let t = self.node(Expr::Str(s), line);
                let start = self.exl.len() as u32;
                self.exl.push(t);
                Ok((start, 1))
            }
            _ => Err(self.err("function arguments expected")),
        }
    }

    /// `expr {, expr}` into `exl`: (first, count).
    fn explist(&mut self) -> Result<(u32, u32)> {
        let mark = self.tmp.len();
        loop {
            let e = self.expr()?;
            self.tmp.push(e);
            if self.lex.tok != Tok::Comma {
                break;
            }
            self.next()?;
        }
        let n = (self.tmp.len() - mark) as u32;
        Ok((self.take_tmp(mark), n))
    }

    fn constructor(&mut self) -> Result<u32> {
        let line = self.lex.tok_line;
        self.check(Tok::LBrace)?;
        let mark = self.tmp.len();
        while self.lex.tok != Tok::RBrace {
            let t = self.lex.tok;
            let keyed = matches!(t, Tok::Name(_)) && self.peek()? == Tok::Assign;
            match t {
                Tok::Name(n) if keyed => {
                    let kl = self.lex.tok_line;
                    self.next()?;
                    self.next()?;
                    let k = self.node(Expr::Str(n), kl);
                    let v = self.expr()?;
                    self.tmp.push(k);
                    self.tmp.push(v);
                }
                Tok::LBracket => {
                    self.next()?;
                    let k = self.expr()?;
                    self.check(Tok::RBracket)?;
                    self.check(Tok::Assign)?;
                    let v = self.expr()?;
                    self.tmp.push(k);
                    self.tmp.push(v);
                }
                _ => {
                    let v = self.expr()?;
                    self.tmp.push(NONE);
                    self.tmp.push(v);
                }
            }
            if matches!(self.lex.tok, Tok::Comma | Tok::Semi) {
                self.next()?;
            } else {
                break;
            }
        }
        self.check_match(Tok::RBrace, Tok::LBrace, line)?;
        let n = ((self.tmp.len() - mark) / 2) as u32;
        let start = self.take_tmp(mark);
        Ok(self.node(Expr::Table(start, n), line))
    }

    /// A function body after `function`: its child index in the enclosing function.
    fn body(&mut self, is_method: bool, line: u32) -> Result<u32> {
        self.open_func();
        if is_method {
            self.reserve(1)?;
            let s = self.lua.heap.intern_fixed(b"self")?;
            self.activate(s)?;
        }
        self.check(Tok::LParen)?;
        if self.lex.tok != Tok::RParen {
            loop {
                match self.lex.tok {
                    Tok::Name(n) => {
                        self.next()?;
                        self.reserve(1)?;
                        self.activate(n)?;
                    }
                    Tok::Dots => {
                        self.next()?;
                        self.fs_mut().vararg = true;
                        break;
                    }
                    _ => return Err(self.err("<name> expected")),
                }
                if self.lex.tok != Tok::Comma {
                    break;
                }
                self.next()?;
            }
        }
        let n = self.nactive() as u8;
        self.fs_mut().nparams = n;
        self.check(Tok::RParen)?;
        self.block()?;
        self.check_match(Tok::End, Tok::Function, line)?;
        let p = self.close_func()?;
        let fs = self.fs_mut();
        fs.protos.push(p);
        Ok(fs.protos.len() as u32 - 1)
    }

    // ---- statements ----

    fn block(&mut self) -> Result<()> {
        while !self.block_follow() {
            let last = matches!(self.lex.tok, Tok::Return | Tok::Break);
            self.statement()?;
            if last {
                break;
            }
        }
        Ok(())
    }

    fn statement(&mut self) -> Result<()> {
        let line = self.lex.tok_line;
        self.line = line;
        match self.lex.tok {
            Tok::Semi => self.next()?,
            Tok::If => self.if_stat(line)?,
            Tok::While => self.while_stat(line)?,
            Tok::Do => {
                self.next()?;
                self.scoped_block()?;
                self.check_match(Tok::End, Tok::Do, line)?;
            }
            Tok::For => self.for_stat(line)?,
            Tok::Repeat => self.repeat_stat(line)?,
            Tok::Function => self.func_stat(line)?,
            Tok::Local => {
                self.next()?;
                if self.lex.tok == Tok::Function {
                    self.next()?;
                    self.local_func(line)?;
                } else {
                    self.local_stat()?;
                }
            }
            Tok::Return => self.return_stat()?,
            Tok::Break => self.break_stat()?,
            _ => self.expr_stat()?,
        }
        let fs = self.fs.last().expect("a function is open");
        debug_assert!(fs.free == fs.actives.len());
        let (m, ml) = (fs.ex_mark, fs.exl_mark);
        self.ex.truncate(m);
        self.exline.truncate(m);
        self.exl.truncate(ml);
        Ok(())
    }

    fn if_stat(&mut self, line: u32) -> Result<()> {
        let mut escapes = NO_JUMP;
        self.next()?;
        let c = self.expr()?;
        self.check(Tok::Then)?;
        let mut f = self.cond_jump(c, false)?;
        self.scoped_block()?;
        loop {
            match self.lex.tok {
                Tok::Elseif => {
                    self.line = self.lex.tok_line;
                    let j = self.emit_jump();
                    escapes = self.concat_jumps(escapes, j);
                    self.patch_here(f)?;
                    self.next()?;
                    let c = self.expr()?;
                    self.check(Tok::Then)?;
                    f = self.cond_jump(c, false)?;
                    self.scoped_block()?;
                }
                Tok::Else => {
                    self.line = self.lex.tok_line;
                    let j = self.emit_jump();
                    escapes = self.concat_jumps(escapes, j);
                    self.patch_here(f)?;
                    self.next()?;
                    self.scoped_block()?;
                    f = NO_JUMP;
                    break;
                }
                _ => break,
            }
        }
        self.patch_here(f)?;
        self.check_match(Tok::End, Tok::If, line)?;
        self.patch_here(escapes)
    }

    /// After a loop body: patches the breaks here and closes the loop's captured locals at the exit.
    fn loop_exit(&mut self, b: &Block) -> Result<()> {
        self.patch_here(b.breaks)?;
        if b.captured || b.inner {
            self.emit(abc(Op::CLOSE, b.nactive as u32, 0, 0));
        }
        Ok(())
    }

    fn while_stat(&mut self, line: u32) -> Result<()> {
        self.next()?;
        let start = self.pc();
        let c = self.expr()?;
        self.check(Tok::Do)?;
        let exit = self.cond_jump(c, false)?;
        self.enter_block(true);
        self.block()?;
        self.check_match(Tok::End, Tok::While, line)?;
        self.line = line;
        let b = self.leave_block();
        self.jump_back(start)?;
        self.patch_here(exit)?;
        self.loop_exit(&b)
    }

    fn repeat_stat(&mut self, line: u32) -> Result<()> {
        self.next()?;
        let start = self.pc();
        self.enter_block(true);
        self.block()?;
        self.check_match(Tok::Until, Tok::Repeat, line)?;
        let c = self.expr()?;
        let exit = self.cond_jump(c, true)?;
        let b = self.leave_block();
        self.jump_back(start)?;
        self.patch_here(exit)?;
        self.loop_exit(&b)
    }

    fn for_stat(&mut self, line: u32) -> Result<()> {
        self.next()?;
        let n1 = self.name()?;
        match self.lex.tok {
            Tok::Assign => self.fornum(n1, line),
            Tok::Comma | Tok::In => self.forlist(n1, line),
            _ => Err(self.err("'=' or 'in' expected")),
        }
    }

    fn fornum(&mut self, var: u32, line: u32) -> Result<()> {
        self.next()?;
        self.enter_block(false);
        let base = self.fs().free;
        let e = self.expr()?;
        self.exp2next(e)?;
        self.check(Tok::Comma)?;
        let e = self.expr()?;
        self.exp2next(e)?;
        if self.lex.tok == Tok::Comma {
            self.next()?;
            let e = self.expr()?;
            self.exp2next(e)?;
        } else {
            self.reserve(1)?;
            self.emit(asbx(Op::LOADI, base as u32 + 2, 1));
        }
        for h in 0..3 {
            self.activate(self.hidden[h])?;
        }
        self.check(Tok::Do)?;
        self.line = line;
        let prep = self.emit(asbx(Op::FORPREP, base as u32, 0));
        self.enter_block(true);
        self.reserve(1)?;
        self.activate(var)?;
        let body = self.pc();
        self.block()?;
        self.check_match(Tok::End, Tok::For, line)?;
        self.line = line;
        let b = self.leave_block();
        let lp = self.pc();
        self.emit(asbx(
            Op::FORLOOP,
            base as u32,
            body as i32 - (lp as i32 + 1),
        ));
        self.fs_mut().code[prep] = asbx(Op::FORPREP, base as u32, lp as i32 - (prep as i32 + 1));
        self.loop_exit(&b)?;
        self.leave_block();
        Ok(())
    }

    fn forlist(&mut self, first: u32, line: u32) -> Result<()> {
        let mut names = vec![first];
        while self.lex.tok == Tok::Comma {
            self.next()?;
            names.push(self.name()?);
        }
        self.check(Tok::In)?;
        self.enter_block(false);
        let base = self.fs().free;
        let (s, n) = self.explist()?;
        self.explist_next(s, n, 3)?;
        for h in 3..6 {
            self.activate(self.hidden[h])?;
        }
        self.check(Tok::Do)?;
        self.line = line;
        let j = self.emit_jump();
        self.enter_block(true);
        let nv = names.len();
        if nv > 200 {
            return Err(self.err_plain("too many local variables"));
        }
        self.reserve(nv)?;
        for &nm in &names {
            self.activate(nm)?;
        }
        let fs = self.fs_mut();
        fs.nregs = fs.nregs.max(base + 3 + nv.max(3));
        let body = self.pc();
        self.block()?;
        self.check_match(Tok::End, Tok::For, line)?;
        self.line = line;
        let b = self.leave_block();
        self.patch_here(j)?;
        self.emit(abc(Op::TFORCALL, base as u32, 0, nv as u32));
        let lp = self.pc();
        self.emit(asbx(
            Op::TFORLOOP,
            base as u32,
            body as i32 - (lp as i32 + 1),
        ));
        self.loop_exit(&b)?;
        self.leave_block();
        Ok(())
    }

    fn func_stat(&mut self, line: u32) -> Result<()> {
        self.next()?;
        let nl = self.lex.tok_line;
        let n = self.name()?;
        let r = self.resolve(n)?;
        let mut e = self.node(r, nl);
        let mut method = false;
        while let Tok::Dot | Tok::Colon = self.lex.tok {
            method = self.lex.tok == Tok::Colon;
            let kl = self.lex.tok_line;
            self.next()?;
            let n = self.name()?;
            let k = self.node(Expr::Str(n), kl);
            e = self.node(Expr::Index(e, k), kl);
            if method {
                break;
            }
        }
        let f = self.body(method, line)?;
        let v = self.node(Expr::Func(f), line);
        self.assign1(e, v)
    }

    fn local_func(&mut self, line: u32) -> Result<()> {
        let n = self.name()?;
        self.reserve(1)?;
        self.activate(n)?;
        let reg = self.nactive() - 1;
        let f = self.body(false, line)?;
        self.line = line;
        self.emit(abx(Op::CLOSURE, reg as u32, f));
        Ok(())
    }

    fn local_stat(&mut self) -> Result<()> {
        let mark = self.tmp.len();
        loop {
            let n = self.name()?;
            self.tmp.push(n);
            if self.lex.tok != Tok::Comma {
                break;
            }
            self.next()?;
        }
        let names: Vec<u32> = self.tmp.drain(mark..).collect();
        let nv = names.len() as i32;
        if self.lex.tok == Tok::Assign {
            self.next()?;
            let (s, n) = self.explist()?;
            self.explist_next(s, n, nv)?;
        } else {
            let free = self.fs().free as u32;
            self.emit(abc(Op::LOADNIL, free, nv as u32 - 1, 0));
            self.reserve(nv as usize)?;
        }
        for n in names {
            self.activate(n)?;
        }
        Ok(())
    }

    fn return_stat(&mut self) -> Result<()> {
        self.next()?;
        if self.block_follow() || self.lex.tok == Tok::Semi {
            self.emit(abc(Op::RETURN, 0, 1, 0));
        } else {
            let (s, n) = self.explist()?;
            if n == 1 && !matches!(self.e(self.exl[s as usize]), Expr::Vararg) {
                let e = self.exl[s as usize];
                match self.e(e) {
                    Expr::Call(..) | Expr::Method(..) => {
                        let base = self.fs().free as u32;
                        self.gen_call(e, -1, true)?;
                        self.emit(abc(Op::RETURN, base, 0, 0));
                    }
                    Expr::Local(r) => {
                        self.emit(abc(Op::RETURN, r as u32, 2, 0));
                    }
                    _ => {
                        let r = self.exp2next(e)?;
                        self.emit(abc(Op::RETURN, r as u32, 2, 0));
                        self.free_reg(r);
                    }
                }
            } else {
                let base = self.fs().free;
                let open = self.explist_next(s, n, -1)?;
                let b = if open { 0 } else { n + 1 };
                self.emit(abc(Op::RETURN, base as u32, b, 0));
                self.fs_mut().free = base;
            }
        }
        if self.lex.tok == Tok::Semi {
            self.next()?;
        }
        Ok(())
    }

    fn break_stat(&mut self) -> Result<()> {
        self.next()?;
        let Some(i) = self.fs().blocks.iter().rposition(|b| b.is_loop) else {
            return Err(self.err_plain("no loop to break"));
        };
        let j = self.emit_jump();
        let old = self.fs().blocks[i].breaks;
        let l = self.concat_jumps(old, j);
        self.fs_mut().blocks[i].breaks = l;
        if self.lex.tok == Tok::Semi {
            self.next()?;
        }
        Ok(())
    }

    fn expr_stat(&mut self) -> Result<()> {
        let e = self.suffixedexp()?;
        if matches!(self.lex.tok, Tok::Assign | Tok::Comma) {
            return self.assignment(e);
        }
        match self.e(e) {
            Expr::Call(..) | Expr::Method(..) => self.gen_call(e, 0, false),
            _ => Err(self.err("syntax error")),
        }
    }

    fn assignable(&self, e: u32) -> bool {
        matches!(
            self.e(e),
            Expr::Local(_) | Expr::Upval(_) | Expr::Global(_) | Expr::Index(..)
        )
    }

    fn assignment(&mut self, first: u32) -> Result<()> {
        let mark = self.tmp.len();
        self.tmp.push(first);
        while self.lex.tok == Tok::Comma {
            self.next()?;
            let t = self.suffixedexp()?;
            self.tmp.push(t);
        }
        let targets: Vec<u32> = self.tmp.drain(mark..).collect();
        if !targets.iter().all(|&t| self.assignable(t)) {
            return Err(self.err("syntax error"));
        }
        self.check(Tok::Assign)?;
        let (s, n) = self.explist()?;
        if targets.len() == 1 && n == 1 {
            return self.assign1(targets[0], self.exl[s as usize]);
        }
        let start = self.fs().free;
        // Index targets: table and key into fresh registers first (a later store may change a local they name).
        let mut prepared = Vec::with_capacity(targets.len());
        for &t in &targets {
            prepared.push(match self.e(t) {
                Expr::Index(o, key) => {
                    let ro = self.exp2next(o)?;
                    let k = match (self.e(key), self.small_k(key, false)?) {
                        (Expr::Str(_), Some(k)) => Rk::K(k),
                        _ => Rk::R(self.exp2next(key)?),
                    };
                    (ro, k)
                }
                _ => (0, Rk::K(0)),
            });
        }
        let vbase = self.fs().free;
        self.explist_next(s, n, targets.len() as i32)?;
        for (j, &t) in targets.iter().enumerate().rev() {
            let v = (vbase + j) as u32;
            self.set_line(t);
            match self.e(t) {
                Expr::Local(r) => {
                    self.emit(abc(Op::MOVE, r as u32, v, 0));
                }
                Expr::Upval(u) => {
                    self.emit(abc(Op::SETUPVAL, v, u as u32, 0));
                }
                Expr::Global(g) => {
                    let k = self.k(Val::str(g))?;
                    self.emit(abx(Op::SETGLOBAL, v, k as u32));
                }
                _ => {
                    let (ro, k) = prepared[j];
                    match k {
                        Rk::K(k) => self.emit(abc(Op::SETFIELD, ro as u32, k as u32, v)),
                        Rk::R(rk) => self.emit(abc(Op::SETTABLE, ro as u32, rk as u32, v)),
                    };
                }
            }
        }
        self.fs_mut().free = start;
        Ok(())
    }

    /// `t = v` for one target and one value.
    fn assign1(&mut self, t: u32, v: u32) -> Result<()> {
        match self.e(t) {
            Expr::Local(r) => self.exp2reg(v, r as usize),
            Expr::Upval(u) => {
                let r = self.exp2anyreg(v)?;
                self.free_reg(r);
                self.set_line(t);
                self.emit(abc(Op::SETUPVAL, r as u32, u as u32, 0));
                Ok(())
            }
            Expr::Global(g) => {
                let r = self.exp2anyreg(v)?;
                self.free_reg(r);
                let k = self.k(Val::str(g))?;
                self.set_line(t);
                self.emit(abx(Op::SETGLOBAL, r as u32, k as u32));
                Ok(())
            }
            Expr::Index(o, key) => {
                let ro = self.exp2anyreg(o)?;
                let k = match (self.e(key), self.small_k(key, false)?) {
                    (Expr::Str(_), Some(k)) => Rk::K(k),
                    _ => Rk::R(self.exp2anyreg(key)?),
                };
                let rv = self.exp2anyreg(v)?;
                self.free_reg(rv);
                self.free_rk(k);
                self.free_reg(ro);
                self.set_line(t);
                match k {
                    Rk::K(k) => self.emit(abc(Op::SETFIELD, ro as u32, k as u32, rv as u32)),
                    Rk::R(rk) => self.emit(abc(Op::SETTABLE, ro as u32, rk as u32, rv as u32)),
                };
                Ok(())
            }
            _ => unreachable!(),
        }
    }
}
