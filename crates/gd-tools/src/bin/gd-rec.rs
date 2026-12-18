//! Print merged database records, count classes, list records with a field, diff two installs (see `HELP`).
#![no_std]
#![no_main]
#![cfg_attr(
    test,
    feature(custom_test_frameworks),
    test_runner(anvil_platform::test::runner),
    reexport_test_harness_main = "test_main"
)]

use anvil_platform::borrow::ToOwned;
use anvil_platform::format;
use anvil_platform::slice::SliceSort as _;
use anvil_platform::string::StrExt;
use anvil_platform::string::String;
use anvil_platform::vec::Vec;
use anvil_platform::{eprintln, fs, println};

use anvil_platform::ensure;
use anvil_platform::error::{Context, Result};
use anvil_platform::fmt::{Left, Right};
use gd_formats::arz::RawValue;
use gd_formats::vfs::Database;
use gd_tools::cli::Args;
use gd_tools::show::Dbg;

const HELP: &str = "\
Print merged database records.

Usage: gd-rec [--mod NAME] [GAME_DIR] <record>...
       gd-rec [--mod NAME] [GAME_DIR] --classes [PREFIX]
       gd-rec [--mod NAME] [GAME_DIR] --with <field> [PREFIX]
       gd-rec [--mod NAME] [GAME_DIR] --diff [OLD_GAME_DIR] [PREFIX]

GAME_DIR defaults to GD_ROOT.
  --mod NAME     mount mods/NAME over the install (the Crucible packs for `survivalmode`)
  --classes      count the classes of records under a path prefix
  --with         list records under the prefix with a non-empty field
  --diff         list the records added, removed and changed (field by field, old -> new) from the old
                 install to this one; with --mod and no old dir, compare the install against the mod
";

anvil_platform::entry!(run);

fn run() -> i32 {
    gd_tools::exit_code(tool())
}

fn tool() -> Result<()> {
    let mut cli = Args::from_env(HELP);
    let mod_name = cli.opt_str("--mod")?;
    let mut args = cli.into_rest();
    let root = match args.first() {
        Some(a) if !a.starts_with("--") => args.remove(0),
        _ => anvil_platform::env::var(c"GD_ROOT").context("pass the game root or set GD_ROOT")?,
    };
    let db = Database::open(&root)?;
    if let Some(m) = &mod_name {
        db.initialize_mod(&root, m)?;
    }
    if args.first().is_some_and(|a| a == "--classes") {
        let prefix = args.get(1).map_or("", String::as_str);
        let mut counts = anvil_platform::collections::SortedMap::<&str, (usize, String)>::new();
        for n in db.names().filter(|n| under(prefix, n)) {
            if let Some(r) = db.get(n) {
                let e = counts.entry(r.class).or_insert((0, n.to_owned()));
                e.0 += 1;
            }
        }
        for (c, (n, example)) in counts {
            println!(Right(n, 6), " ", Left(c, 32), " ", example);
        }
        return Ok(());
    }
    if args.first().is_some_and(|a| a == "--diff") {
        // With --mod, `--diff [prefix]` needs no old dir: only an existing directory is one.
        let old_dir = args
            .get(1)
            .filter(|a| !a.starts_with("--") && (mod_name.is_none() || fs::is_dir(a)));
        let old = match old_dir {
            Some(d) => Database::open(d)?,
            None => {
                ensure!(
                    mod_name.is_some(),
                    "--diff needs the old game dir, or --mod to diff the mod against the install"
                );
                Database::open(&root)?
            }
        };
        let prefix = args
            .get(if old_dir.is_some() { 2 } else { 1 })
            .map_or("", String::as_str);
        let mut names: Vec<&str> = db.names().filter(|n| under(prefix, n)).collect();
        names.extend(
            old.names()
                .filter(|n| under(prefix, n) && db.get(n).is_none()),
        );
        names.unstable_sort_by(|a, b| {
            let lower = |c: u8| c.to_ascii_lowercase();
            a.bytes().map(lower).cmp(b.bytes().map(lower))
        });
        for n in names {
            match (old.get(n), db.get(n)) {
                (None, Some(r)) => println!("+ ", n, " (", r.class, ")"),
                (Some(r), None) => println!("- ", n, " (", r.class, ")"),
                (Some(o), Some(r)) => {
                    let mut changes = Vec::new();
                    if o.class != r.class {
                        changes.push(format!("  class: ", o.class, " -> ", r.class));
                    }
                    for (k, v) in r.fields().iter() {
                        match o.get(k) {
                            Some(ov) if ov == &v[..] => {}
                            ov => {
                                changes.push(format!("  ", k, ": ", Dbg(&ov), " -> ", Dbg(&&v[..])))
                            }
                        }
                    }
                    for (k, v) in o.fields().iter() {
                        if r.get(k).is_none() {
                            changes.push(format!("  ", k, ": ", Dbg(&&v[..]), " -> None"));
                        }
                    }
                    if !changes.is_empty() {
                        println!("~ ", n);
                        for c in changes {
                            println!(c);
                        }
                    }
                }
                (None, None) => {}
            }
        }
        return Ok(());
    }
    if args.first().is_some_and(|a| a == "--with") {
        let field = args.get(1).cloned().unwrap_or_default();
        let prefix = args
            .get(2)
            .map(|p| p.to_ascii_lowercase())
            .unwrap_or_default();
        for n in db
            .names()
            .filter(|n| n.to_ascii_lowercase().starts_with(&prefix))
        {
            if let Some(r) = db.get(n)
                && let Some(v) = r.get(&field)
                && !v
                    .iter()
                    .any(|x| matches!(x, RawValue::Str(s) if s.is_empty()))
            {
                println!(n, " = ", Dbg(&v));
            }
        }
        return Ok(());
    }
    for name in args {
        let Some(rec) = db.get(&name) else {
            eprintln!(name, ": not found");
            continue;
        };
        println!("== ", rec.name, " (", rec.class, ")");
        for (k, v) in rec.fields().iter() {
            println!(k, " = ", Dbg(&&v[..]));
        }
    }
    Ok(())
}

/// Whether record name `n` starts with `prefix`, ASCII case ignored.
fn under(prefix: &str, n: &str) -> bool {
    n.as_bytes()
        .get(..prefix.len())
        .is_some_and(|h| h.eq_ignore_ascii_case(prefix.as_bytes()))
}
