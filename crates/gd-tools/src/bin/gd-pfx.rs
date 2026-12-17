//! Particle effect (.pfx) tools.
#![no_std]
#![no_main]
#![cfg_attr(
    test,
    feature(custom_test_frameworks),
    test_runner(anvil_platform::test::runner),
    reexport_test_harness_main = "test_main"
)]

use anvil_platform::format;
use anvil_platform::slice::SliceExt;
use anvil_platform::string::StrExt;
use anvil_platform::string::String;
use anvil_platform::vec::Vec;
use anvil_platform::{eprintln, println};

use anvil_platform::bail;
use anvil_platform::collections::SortedMap;
use anvil_platform::error::Result;
use anvil_platform::fmt::{Fixed, Left, Right};
use gd_formats::pfx::Pfx;
use gd_tools::cli::Args;
use gd_tools::show::Dbg;

const HELP: &str = "\
Grim Dawn .pfx tools

Usage: gd-pfx <command> ...

Inputs are .arc files, directories, plain files or `ARCHIVE.arc::entry`.

Commands:
  check <input>...    Parse every .pfx in the given .arc files / directories and print stats
  info <input>        Print every emitter of one effect
";

fn each_pfx(inputs: &[String], f: impl FnMut(&str, &[u8])) -> Result<()> {
    gd_tools::each_input(inputs, |n| n.to_ascii_lowercase().ends_with(".pfx"), f)
}

anvil_platform::entry!(run);

fn run() -> i32 {
    gd_tools::exit_code(tool())
}

fn tool() -> Result<()> {
    let mut args = Args::from_env(HELP);
    match args.command()?.as_str() {
        "check" => {
            let inputs: Vec<String> = args.strings();
            args.finish()?;
            let mut stats: SortedMap<String, usize> = SortedMap::new();
            let (mut files, mut errors) = (0, 0);
            each_pfx(&inputs, |name, data| {
                files += 1;
                match Pfx::parse(data) {
                    Ok(p) => {
                        *stats.entry("emitters".into()).or_default() += p.emitters.len();
                        for e in &p.emitters {
                            *stats.entry(format!("blend ", Dbg(&e.blend()))).or_default() += 1;
                            *stats.entry(format!("shape ", Dbg(&e.shape))).or_default() += 1;
                            for (flag, on) in [
                                ("local", e.local()),
                                ("looping", e.looping()),
                                ("velocity-aligned", e.velocity_aligned()),
                                ("light", e.light()),
                                ("light-shadows", e.light() && e.light_shadows()),
                                ("light-simple", e.light() && e.light_simple()),
                                ("orient-vertically", e.orient_vertically()),
                            ] {
                                if on {
                                    *stats.entry(format!("flag ", flag)).or_default() += 1;
                                }
                            }
                            if e.fps > 0 {
                                *stats.entry("flipbook fps>0".into()).or_default() += 1;
                            }
                            if e.drop_decal.is_some() {
                                *stats.entry("drop decal".into()).or_default() += 1;
                            }
                        }
                    }
                    Err(err) => {
                        errors += 1;
                        eprintln!(name, ": ", err);
                    }
                }
            })?;
            for (k, v) in &stats {
                println!(Left(k, 24), " ", v);
            }
            println!(files, " files, ", errors, " errors");
        }
        "info" => {
            let input = args.arg("input")?;
            args.finish()?;
            let (_, data) = gd_tools::load_input(&input)?;
            let p = Pfx::parse(&data)?;
            for e in &p.emitters {
                println!(
                    "emitter ",
                    Dbg(&e.name),
                    ": tex ",
                    e.texture.map_or("", |t| t.as_str()),
                    " shader ",
                    e.shader,
                    " decal ",
                    Dbg(&e.drop_decal.map_or("", |t| t.as_str()))
                );
                println!(
                    "  blend ",
                    Dbg(&e.blend()),
                    " shape ",
                    Dbg(&e.shape),
                    " fps ",
                    e.fps,
                    " life ",
                    e.life,
                    " rot ",
                    Dbg(&e.rotation),
                    " duration ",
                    e.duration()
                );
                println!(
                    "  bools ",
                    Dbg(&e.bools.iter().map(|&b| b as u8).collect::<Vec<_>>())
                );
                for (i, c) in e.curves.iter().enumerate() {
                    let pts: Vec<String> = c
                        .points
                        .iter()
                        .map(|p| format!("(", Fixed(p[0], 3), ",", Fixed(p[1], 3), ")"))
                        .collect();
                    println!(
                        "  curve ",
                        Right(i, 2),
                        " domain ",
                        Fixed(c.domain, 3),
                        " range ",
                        Fixed(c.range, 3),
                        ": ",
                        pts.join(" ")
                    );
                }
            }
        }
        other => bail!("unknown command ", other, " (see --help)"),
    }
    Ok(())
}
