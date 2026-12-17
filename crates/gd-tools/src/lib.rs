//! Helpers shared by the gd-tools binaries.
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]

pub mod cli;
pub mod show;

#[cfg(test)]
anvil_platform::test_entry!();

use anvil_platform::bail;
use anvil_platform::borrow::ToOwned;
use anvil_platform::error::{Context, Result};
use anvil_platform::slice::SliceExt;
use anvil_platform::string::{String, ToString};
use anvil_platform::vec::Vec;
use anvil_platform::{eprintln, format, fs};
use gd_formats::arc::Archive;
// Dependency of the binaries only (the lib target would report it unused).
use gd_sim as _;

/// Joins an archive / database entry `name` under `base` for extraction,
/// refusing names that would escape it: a root, a drive prefix or a `..`
/// component, so a crafted mod archive cannot overwrite files outside the output directory.
pub fn safe_join(base: &str, name: &str) -> Result<String> {
    let b = name.as_bytes();
    if name.starts_with(['/', '\\'])
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        || name.split(['/', '\\']).any(|c| c == "..")
    {
        bail!("unsafe entry name \"", name, "\"");
    }
    Ok(anvil_platform::path::join(base, name))
}

/// The bytes of `spec`: `ARCHIVE.arc::entry` or a plain file, with the entry's name or `spec`.
pub fn load_input(spec: &str) -> Result<(String, Vec<u8>)> {
    if let Some((arc, entry)) = spec.split_once("::") {
        let a = Archive::open(arc)?;
        let e = a
            .find(entry)
            .with_context(|| format!(entry, " not in ", arc))?;
        Ok((e.name.to_owned(), a.read(e)?))
    } else {
        Ok((
            spec.to_string(),
            fs::read(spec).with_context(|| spec.to_string())?,
        ))
    }
}

/// Every file under `dir` (recursive), sorted.
pub fn walk_files(dir: &str) -> Vec<String> {
    fn walk(dir: &str, out: &mut Vec<String>) {
        if let Ok(rd) = fs::read_dir(dir) {
            for e in rd {
                let p = anvil_platform::path::join(dir, &e.name);
                if e.is_dir { walk(&p, out) } else { out.push(p) }
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, &mut out);
    out.sort();
    out
}

/// Visits `(name, bytes)` of every `wanted` entry of each input: the entries of an `.arc`, the files
/// under a directory, or a file named directly (always visited).
pub fn each_input(
    inputs: &[String],
    wanted: impl Fn(&str) -> bool,
    mut f: impl FnMut(&str, &[u8]),
) -> Result<()> {
    for input in inputs {
        if anvil_platform::path::extension(input).is_some_and(|e| e.eq_ignore_ascii_case("arc")) {
            let a = Archive::open(input)?;
            for e in a.entries.iter().filter(|e| wanted(e.name)) {
                f(&format!(input, "::", e.name), &a.read(e)?);
            }
        } else if fs::is_dir(input) {
            for p in walk_files(input) {
                if wanted(&p) {
                    f(&p, &fs::read(&p)?);
                }
            }
        } else {
            f(input, &fs::read(input)?);
        }
    }
    Ok(())
}

/// The exit code of a tool's `run`: 0, or 1 after printing the error.
pub fn exit_code(result: Result<()>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Error: ", e);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::safe_join;

    #[test_case]
    fn safe_join_accepts_nested_names() {
        assert!(safe_join("out", "a/b.txt").ok().unwrap() == "out/a/b.txt");
    }

    #[test_case]
    fn safe_join_rejects_escapes() {
        for name in ["/etc/passwd", "\\x", "C:/x", "a/../b", "..\\b"] {
            assert!(safe_join("out", name).is_err());
        }
    }
}
