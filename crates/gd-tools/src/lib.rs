//! Helpers shared by the gd-tools binaries.
use anyhow::{Context, Result};
use gd_formats::arc::Archive;
use std::path::{Path, PathBuf};
// Dependencies of the binaries only (the lib target would report them unused).
use clap as _;
use gd_sim as _;
use png as _;

/// Joins an archive / database entry `name` under `base` for extraction,
/// refusing names that would escape it: a root, a drive prefix or a `..`
/// component, so a crafted mod archive cannot overwrite files outside the output directory.
pub fn safe_join(base: &str, name: &str) -> Result<String> {
    let b = name.as_bytes();
    if name.starts_with(['/', '\\'])
        || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        || name.split(['/', '\\']).any(|c| c == "..")
    {
        anyhow::bail!("unsafe entry name \"{name}\"");
    }
    Ok(anvil_platform::path::join(base, name))
}

/// The bytes of `spec`: `ARCHIVE.arc::entry` or a plain file, with the entry's name or `spec`.
pub fn load_input(spec: &str) -> Result<(String, Vec<u8>)> {
    if let Some((arc, entry)) = spec.split_once("::") {
        let a = Archive::open(arc)?;
        let e = a
            .find(entry)
            .with_context(|| format!("{entry} not in {arc}"))?;
        Ok((e.name.to_owned(), a.read(e)?))
    } else {
        Ok((
            spec.to_string(),
            std::fs::read(spec).with_context(|| spec.to_string())?,
        ))
    }
}

/// Every file under `dir` (recursive), sorted.
pub fn walk_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out)
                } else {
                    out.push(p)
                }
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
    inputs: &[PathBuf],
    wanted: impl Fn(&str) -> bool,
    mut f: impl FnMut(&str, &[u8]),
) -> Result<()> {
    for input in inputs {
        if input
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("arc"))
        {
            let a = Archive::open(input.to_str().unwrap())?;
            for e in a.entries.iter().filter(|e| wanted(e.name)) {
                f(&format!("{}::{}", input.display(), e.name), &a.read(e)?);
            }
        } else if input.is_dir() {
            for p in walk_files(input) {
                let n = p.to_string_lossy();
                if wanted(&n) {
                    f(&n, &std::fs::read(&p)?);
                }
            }
        } else {
            f(&input.to_string_lossy(), &std::fs::read(input)?);
        }
    }
    Ok(())
}
