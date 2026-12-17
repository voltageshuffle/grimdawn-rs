//! Command-line arguments of the tools: `--flag`, `--option value` / `--option=value` and positionals.
//!
//! A binary reads the sub-command ([`Args::command`]), then the command's options ([`Args::flag`],
//! [`Args::opt`]; any order, anywhere on the line), then its positionals in order, then calls
//! [`Args::finish`], which rejects whatever is left (unknown options, extra positionals). Options come
//! before positionals because an option's value would otherwise read as a positional. A positional never
//! starts with `--`. `--help` / `-h` anywhere prints the binary's help text and exits.

use anvil_platform::borrow::ToOwned;
use anvil_platform::error::{Context, Result};
use anvil_platform::format;
use anvil_platform::string::String;
use anvil_platform::vec::Vec;
use anvil_platform::{bail, println, text};
use core::str::FromStr;

pub struct Args {
    rest: Vec<String>,
}

impl Args {
    /// The process arguments; prints `help` and exits when asked for.
    pub fn from_env(help: &str) -> Self {
        let rest: Vec<String> = anvil_platform::env::args().split_off(1);
        if rest.iter().any(|a| a == "--help" || a == "-h") {
            println!(help.trim_end());
            anvil_platform::process::exit(0);
        }
        Self { rest }
    }

    /// The arguments as they are, for a tool with its own grammar.
    pub fn into_rest(self) -> Vec<String> {
        self.rest
    }

    /// Whether `--name` is present (removed).
    pub fn flag(&mut self, name: &str) -> bool {
        match self.rest.iter().position(|a| a == name) {
            Some(i) => {
                self.rest.remove(i);
                true
            }
            None => false,
        }
    }

    /// The value of `--name <value>` or `--name=<value>` (removed), parsed.
    pub fn opt<T: FromStr>(&mut self, name: &str) -> Result<Option<T>> {
        let Some(value) = self.opt_str(name)? else {
            return Ok(None);
        };
        value
            .parse()
            .ok()
            .with_context(|| text!(name, " ", value, ": not a valid value"))
            .map(Some)
    }

    /// The text of `--name <value>` or `--name=<value>` (removed).
    pub fn opt_str(&mut self, name: &str) -> Result<Option<String>> {
        let Some(i) = self
            .rest
            .iter()
            .position(|a| a == name || a.strip_prefix(name).is_some_and(|r| r.starts_with('=')))
        else {
            return Ok(None);
        };
        let value = match self.rest[i]
            .strip_prefix(name)
            .and_then(|r| r.strip_prefix('='))
        {
            Some(v) => v.to_owned(),
            None => {
                if i + 1 >= self.rest.len() {
                    bail!(name, " needs a value (see --help)");
                }
                self.rest.remove(i + 1)
            }
        };
        self.rest.remove(i);
        Ok(Some(value))
    }

    fn next(&mut self) -> Option<String> {
        let i = self.rest.iter().position(|a| !a.starts_with("--"))?;
        Some(self.rest.remove(i))
    }

    /// The sub-command: the first positional.
    pub fn command(&mut self) -> Result<String> {
        self.next().context("missing command (see --help)")
    }

    /// The next positional, if any.
    pub fn optional(&mut self) -> Option<String> {
        self.next()
    }

    /// The next positional, named `what` in the error.
    pub fn arg(&mut self, what: &str) -> Result<String> {
        self.next()
            .with_context(|| format!("missing <", what, "> (see --help)"))
    }

    /// Like [`Args::arg`], parsed.
    pub fn parse<T: FromStr>(&mut self, what: &str) -> Result<T> {
        let s = self.arg(what)?;
        s.parse()
            .ok()
            .with_context(|| text!("<", what, "> ", s, ": not a valid value"))
    }

    /// Every remaining positional (possibly none).
    pub fn strings(&mut self) -> Vec<String> {
        let all = core::mem::take(&mut self.rest);
        let (pos, opts): (Vec<_>, Vec<_>) = all.into_iter().partition(|a| !a.starts_with("--"));
        self.rest = opts;
        pos
    }

    /// Errors on any argument no call consumed.
    pub fn finish(self) -> Result<()> {
        match self.rest.first() {
            None => Ok(()),
            Some(a) if a.starts_with("--") => bail!("unknown option ", a, " (see --help)"),
            Some(a) => bail!("unexpected argument ", a, " (see --help)"),
        }
    }
}
