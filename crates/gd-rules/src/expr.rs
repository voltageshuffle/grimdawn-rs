//! Database equation strings (e.g. `combatformulas.dbr`), evaluated exactly
//! like the engine's shunting-yard parser (Game.dll `Equation::Parse`):
//! - tokens: numbers (`[0-9.]+`, C `atof`: [`gd_formats::util::atof`]), identifiers (`[A-Za-z]+`),
//!   `+ - * / ^ ( )`, spaces; anything else is a parse error;
//! - precedence `+ -` 0, `* /` 1, unary `-` 2, `^` 3; every binary operator
//!   is left-associative (`2^3^2` = 64); unary `-` binds looser than `^`
//!   (`-2^2` = -4); unary `+` is skipped;
//! - arithmetic is f32 (`powf` for `^`); unresolved variables read as 0.
//!
//! An [`Expr`] is the RPN list the parser makes (flat ops, evaluated on a fixed stack; [`Expr::parse`] rejects
//! equations needing more than [`MAX_STACK`] operands at once).
//!
//! [`Expr::parse_with`] resolves variable names to slots at parse time for [`Expr::eval_slots`] (the hot
//! combat formulas); the others read their variables by name through [`Expr::eval`].
use anvil_platform::bail;
use anvil_platform::error::Result;
// `^` takes its base from game data (0 or negative are possible): the correctly rounded kernel, not the fast domain-limited `powf`.
use anvil_platform::math::Precise as _;
use anvil_platform::{string::String, vec, vec::Vec};

/// A parsed equation: RPN ops and the names of its by-name variables.
#[derive(Clone, PartialEq)]
pub struct Expr {
    ops: Vec<Op>,
    /// `Op::Var(i)` reads `names[i]`.
    names: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Num(f32),
    /// A variable [`Expr::parse_with`] resolved: its slot in the values of [`Expr::eval_slots`].
    Slot(u8),
    Var(u16),
    Neg,
    Add,
    Sub,
    Mul,
    Div,
    Pow,
}

impl Op {
    #[inline]
    fn apply(self, a: f32, b: f32) -> f32 {
        match self {
            Op::Add => a + b,
            Op::Sub => a - b,
            Op::Mul => a * b,
            Op::Div => a / b,
            _ => a.powf_precise(b),
        }
    }
}

#[derive(Clone, Copy)]
enum StackOp {
    Bin(Op),
    Neg,
    Paren,
}

impl StackOp {
    fn prec(self) -> u32 {
        match self {
            StackOp::Bin(Op::Add | Op::Sub) => 0,
            StackOp::Bin(Op::Mul | Op::Div) => 1,
            StackOp::Neg => 2,
            StackOp::Bin(_) => 3,
            StackOp::Paren => 4,
        }
    }
    fn pops_before(self, new: StackOp) -> bool {
        match self {
            StackOp::Paren => false,
            StackOp::Neg => self.prec() > new.prec(),
            StackOp::Bin(_) => self.prec() >= new.prec(),
        }
    }
}

/// The most operands [`Expr::parse`] accepts on the evaluation stack at once.
pub const MAX_STACK: usize = 64;

/// The RPN list under construction and its operand count.
struct Out {
    ops: Vec<Op>,
    depth: usize,
}

impl Out {
    fn leaf(&mut self, op: Op) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_STACK {
            bail!("equation needs more than ", MAX_STACK, " operands at once");
        }
        self.ops.push(op);
        Ok(())
    }

    fn reduce(&mut self, op: StackOp) -> Result<()> {
        match op {
            StackOp::Neg if self.depth >= 1 => self.ops.push(Op::Neg),
            StackOp::Bin(o) if self.depth >= 2 => {
                self.depth -= 1;
                self.ops.push(o);
            }
            StackOp::Paren => bail!("unbalanced '('"),
            _ => bail!("missing operand"),
        }
        Ok(())
    }
}

impl Expr {
    /// A constant.
    pub fn num(n: f32) -> Expr {
        Expr {
            ops: vec![Op::Num(n)],
            names: Vec::new(),
        }
    }

    pub fn parse(src: &str) -> Result<Expr> {
        Self::parse_with(src, &|_| None)
    }

    pub fn parse_with(src: &str, slot: &impl Fn(&str) -> Option<u8>) -> Result<Expr> {
        let b = src.as_bytes();
        let mut out = Out {
            ops: Vec::new(),
            depth: 0,
        };
        let mut names: Vec<String> = Vec::new();
        let mut ops: Vec<StackOp> = Vec::new();
        let mut expect_operand = true;
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if c.is_ascii_digit() || c == b'.' {
                let s = i;
                while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                    i += 1;
                }
                out.leaf(Op::Num(gd_formats::util::atof(&src[s..i]) as f32))?;
                expect_operand = false;
                continue;
            }
            if c.is_ascii_alphabetic() {
                let s = i;
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let name = &src[s..i];
                let op = match slot(name) {
                    Some(k) => Op::Slot(k),
                    None => {
                        names.push(name.into());
                        let Ok(k) = u16::try_from(names.len() - 1) else {
                            bail!("too many variables in \"", src, "\"")
                        };
                        Op::Var(k)
                    }
                };
                out.leaf(op)?;
                expect_operand = false;
                continue;
            }
            match c {
                b' ' => {}
                b'(' => {
                    ops.push(StackOp::Paren);
                    expect_operand = true;
                }
                b')' => loop {
                    match ops.pop() {
                        Some(StackOp::Paren) => break,
                        Some(op) => out.reduce(op)?,
                        None => bail!("unbalanced ')' in \"", src, "\""),
                    }
                },
                b'+' | b'-' | b'*' | b'/' | b'^' => {
                    let new = if expect_operand {
                        match c {
                            b'+' => {
                                i += 1;
                                continue;
                            }
                            b'-' => StackOp::Neg,
                            _ => {
                                bail!(
                                    "operator '",
                                    c as char,
                                    "' without left operand in \"",
                                    src,
                                    "\""
                                )
                            }
                        }
                    } else {
                        StackOp::Bin(match c {
                            b'+' => Op::Add,
                            b'-' => Op::Sub,
                            b'*' => Op::Mul,
                            b'/' => Op::Div,
                            _ => Op::Pow,
                        })
                    };
                    // A prefix operator never reduces what precedes it.
                    if matches!(new, StackOp::Bin(_)) {
                        while let Some(&top) = ops.last() {
                            if !top.pops_before(new) {
                                break;
                            }
                            ops.pop();
                            out.reduce(top)?;
                        }
                    }
                    ops.push(new);
                    expect_operand = true;
                }
                _ => bail!("unexpected '", c as char, "' in \"", src, "\""),
            }
            i += 1;
        }
        while let Some(op) = ops.pop() {
            out.reduce(op)?;
        }
        if out.depth != 1 {
            bail!("malformed equation \"", src, "\"");
        }
        Ok(Expr {
            ops: out.ops,
            names,
        })
    }

    /// Runs the ops; `leaf` reads a `Slot` or `Var`. `parse` guarantees the stack never under- or overflows.
    #[inline]
    fn run(&self, leaf: impl Fn(Op) -> f32) -> f32 {
        let mut st = [0.0f32; MAX_STACK];
        let mut sp = 0;
        for &op in &*self.ops {
            match op {
                Op::Num(n) => {
                    st[sp] = n;
                    sp += 1;
                }
                Op::Slot(_) | Op::Var(_) => {
                    st[sp] = leaf(op);
                    sp += 1;
                }
                Op::Neg => st[sp - 1] = -st[sp - 1],
                _ => {
                    sp -= 1;
                    st[sp - 1] = op.apply(st[sp - 1], st[sp]);
                }
            }
        }
        st[0]
    }

    /// Evaluates with every variable read by name from `vars` (`None` reads 0). For an expression parsed
    /// without slots ([`Expr::parse`]).
    pub fn eval(&self, vars: &impl Fn(&str) -> Option<f32>) -> f32 {
        self.run(|op| match op {
            Op::Var(i) => vars(&self.names[usize::from(i)]).unwrap_or(0.0),
            _ => {
                debug_assert!(false);
                0.0
            }
        })
    }

    /// Evaluates with slot variables read from `values`; the by-name variables (unresolved by
    /// [`Expr::parse_with`]) read 0. `values` has every slot `parse_with` resolved to.
    pub fn eval_slots(&self, values: &[f32]) -> f32 {
        self.run(|op| match op {
            Op::Slot(k) => values[usize::from(k)],
            _ => 0.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ev(s: &str) -> f32 {
        Expr::parse(s).ok().unwrap().eval(&|v| match v {
            "x" => Some(3.0),
            _ => None,
        })
    }
    #[test_case]
    fn precedence() {
        assert!(ev("1+2*3") == 7.0);
        assert!(ev("2^3^2") == 64.0);
        assert!(ev("-2^2") == -4.0);
        assert!(ev("-x*2") == -6.0);
        assert!(ev("10-4-3") == 3.0);
        assert!(ev("8/4/2") == 1.0);
        assert!(ev("(1+2)*(x - 1)") == 6.0);
        assert!(ev("unknown+1") == 1.0);
        assert!(ev("1.5.2") == 1.5);
    }
}
