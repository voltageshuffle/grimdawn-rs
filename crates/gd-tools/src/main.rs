#![no_std]
#![no_main]
#![cfg_attr(
    test,
    feature(custom_test_frameworks),
    test_runner(anvil_platform::test::runner),
    reexport_test_harness_main = "test_main"
)]

use anvil_platform::error::{Context, Result};
use anvil_platform::fmt::Right;
use anvil_platform::format;
use anvil_platform::slice::SliceExt;
use anvil_platform::string::{String, ToString};
use anvil_platform::vec::Vec;
use anvil_platform::{fs, println};
use gd_formats::{
    arc::Archive,
    arz::{Arz, RawValue},
};
use gd_tools::cli::Args;
use gd_tools::safe_join;

const HELP: &str = "\
Grim Dawn data tools

Usage: gd-tools <command> ...

Commands:
  arc-list <arc>                      List entries of an .arc archive
  arc-extract <arc> <out> [--filter S] Extract .arc entries (optionally those whose name contains S) to a directory
  arc-check <arc>...                  Verify every entry of every .arc given decompresses
  arz-dump <arz> <out>                Dump an .arz database to a directory of .dbr text files
  arz-get <arz> <record>              Print one record
";

fn fmt_val(v: &RawValue) -> String {
    match v {
        RawValue::Int(i) => i.to_string(),
        RawValue::Float(f) => format!(f),
        RawValue::Str(s) => s.to_string(),
        RawValue::Bool(b) => (*b as i32).to_string(),
    }
}

anvil_platform::entry!(run);

fn run() -> i32 {
    gd_tools::exit_code(tool())
}

fn tool() -> Result<()> {
    let mut args = Args::from_env(HELP);
    match args.command()?.as_str() {
        "arc-list" => {
            let arc = args.arg("arc")?;
            args.finish()?;
            let a = Archive::open(&arc)?;
            for e in &a.entries {
                println!(
                    Right(e.size, 10),
                    " ",
                    Right(e.compressed, 10),
                    " k",
                    e.kind,
                    " ",
                    e.name
                );
            }
        }
        "arc-extract" => {
            let filter = args.opt_str("--filter")?;
            let (arc, out) = (args.arg("arc")?, args.arg("out")?);
            args.finish()?;
            let a = Archive::open(&arc)?;
            for e in &a.entries {
                if filter
                    .as_ref()
                    .is_some_and(|f| !e.name.contains(f.as_str()))
                {
                    continue;
                }
                let p = safe_join(&out, e.name)?;
                fs::create_dir_all(anvil_platform::path::parent(&p).unwrap_or("."))?;
                fs::write(&p, &a.read(e)?)?;
            }
        }
        "arc-check" => {
            let arcs = args.strings();
            args.finish()?;
            for arc in arcs {
                let a = Archive::open(&arc)?;
                let mut bytes = 0u64;
                for e in &a.entries {
                    bytes += a.read(e)?.len() as u64;
                }
                println!("ok ", a.entries.len(), " files ", bytes >> 20, " MB ", arc);
            }
        }
        "arz-dump" => {
            let (arz, out) = (args.arg("arz")?, args.arg("out")?);
            args.finish()?;
            let db = Arz::open(&arz)?;
            for h in &db.records {
                let rec = db.decode(h)?;
                let p = safe_join(&out, rec.name)?;
                fs::create_dir_all(anvil_platform::path::parent(&p).unwrap_or("."))?;
                let mut s = format!("Class,", rec.class, ",\n");
                for (k, vs) in rec.fields().iter() {
                    s += &format!(
                        k,
                        ",",
                        vs.iter().map(fmt_val).collect::<Vec<_>>().join(";"),
                        ",\n"
                    );
                }
                fs::write(&p, s.as_bytes())?;
            }
            println!(db.records.len(), " records");
        }
        "arz-get" => {
            let (arz, record) = (args.arg("arz")?, args.arg("record")?);
            args.finish()?;
            let db = Arz::open(&arz)?;
            let h = db.find(&record).context("no record")?;
            let rec = db.decode(h)?;
            println!("Class=", rec.class);
            for (k, vs) in rec.fields().iter() {
                println!(
                    k,
                    " = ",
                    vs.iter().map(fmt_val).collect::<Vec<_>>().join(";")
                );
            }
        }
        other => anvil_platform::bail!("unknown command ", other, " (see --help)"),
    }
    Ok(())
}
