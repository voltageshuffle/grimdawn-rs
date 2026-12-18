//! Number text: Lua 5.1's `%.14g` output (`tostring`, `print`, `..`) and its string-to-number coercion
//! (decimal as `strtod` reads it, `0x` hex as `strtoul`).
use crate::prelude::*;
use anvil_platform::fmt::float;
use anvil_platform::string::StrExt as _;

/// Appends `n` as C's `printf("%.14g", n)` writes it (glibc spellings of infinities and NaNs).
pub fn fmt_num<S: Sink + ?Sized>(n: f64, out: &mut S) {
    if n == n.trunc() && n.abs() < 1e14 {
        // Integral and at most 14 digits: `%.14g` prints it exactly ("-0" keeps its sign).
        if n == 0.0 && n.is_sign_negative() {
            out.put("-0");
        } else {
            fmt!(out, n as i64);
        }
        return;
    }
    if !n.is_finite() {
        out.put(match (n.is_nan(), n.is_sign_negative()) {
            (true, false) => "nan",
            (true, true) => "-nan",
            (false, false) => "inf",
            (false, true) => "-inf",
        });
        return;
    }
    // 14 significant digits, correctly rounded; `%g` drops trailing zeros.
    let dg = float::significant(n, 14);
    let mut digits = dg.as_bytes();
    while digits.len() > 1 && digits[digits.len() - 1] == b'0' {
        digits = &digits[..digits.len() - 1];
    }
    let nd = digits.len();
    // `Digits` is `0.d1d2… × 10^exp`; C's exponent `X` is `exp - 1`.
    let exp = dg.exp - 1;
    fn ds(d: &[u8]) -> &str {
        // SAFETY: the digits are ASCII.
        unsafe { anvil_platform::utf8::unchecked(d) }
    }
    if n.is_sign_negative() {
        out.put_char('-');
    }
    if !(-4..14).contains(&exp) {
        out.put(ds(&digits[..1]));
        if nd > 1 {
            out.put_char('.');
            out.put(ds(&digits[1..]));
        }
        fmt!(
            out,
            "e",
            if exp < 0 { '-' } else { '+' },
            Zeros(exp.unsigned_abs(), 2)
        );
    } else if exp < 0 {
        out.put("0.");
        for _ in 0..(-exp - 1) {
            out.put_char('0');
        }
        out.put(ds(digits));
    } else {
        let int = exp as usize + 1;
        let head = int.min(nd);
        out.put(ds(&digits[..head]));
        for _ in head..int {
            out.put_char('0');
        }
        if nd > int {
            out.put_char('.');
            out.put(ds(&digits[int..]));
        }
    }
}

/// Lua's coercion of a string to a number: surrounding whitespace allowed, decimal (`strtod`'s forms) or `0x` hex.
pub fn parse_num(s: &[u8]) -> Option<f64> {
    let s = s.trim_ascii();
    let t = anvil_platform::utf8::str(s)?;
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        if hex.is_empty() {
            return None;
        }
        let mut v: u64 = 0;
        for c in hex.bytes() {
            v = v
                .wrapping_mul(16)
                .wrapping_add((c as char).to_digit(16)? as u64);
        }
        let v = v as f64;
        return Some(if neg { -v } else { v });
    }
    // `strtod` reads no digit-less forms Rust accepts besides inf/nan, which it reads too.
    if t.is_empty() || t.ends_with(['e', 'E', '+', '-']) {
        return None;
    }
    t.parse_as()
}
