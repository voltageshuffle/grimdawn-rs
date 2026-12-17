//! Quests / conversations / scripts inspection (see `HELP`).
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
use anvil_platform::path::join;
use anvil_platform::string::StrExt;
use anvil_platform::string::{String, ToString};
use anvil_platform::vec::Vec;
use anvil_platform::{fs, println};

use anvil_platform::collections::SortedMap;
use anvil_platform::error::{Context, Result};
use anvil_platform::fmt::{Hex, HexW, Left, Right, Zeros};
use anvil_platform::{bail, ensure};
use gd_formats::arc::Archive;
use gd_formats::cnv::{Conversation, Step};
use gd_formats::qst::{Action, Conditions, Quest};
use gd_formats::vfs::{LAYERS, SURVIVAL_LAYERS, mod_layers};
use gd_tools::cli;
use gd_tools::show::{Dbg, action_name, condition_name};

const HELP: &str = "\
Quests / conversations / scripts inspection.

Usage: gd-story [--game DIR] [--mod NAME] <command> ...

  --game DIR    the Grim Dawn install (default: GD_ROOT)
  --mod NAME    mount a mod's story layers (`mods/<name>`, the Crucible packs for `survivalmode`)
                instead of the default Crucible layers

Commands:
  check                 parse every .qst/.cnv of base+gdx1-3 (or the mod's layers), print counts + type stats
  quest <name>          dump matching quests (tasks, objectives, conditions, texts)
  conv <name>           dump matching conversations as an indented tree
  conv-file <file>...   dump conversation files (e.g. the Crucible's, extracted)
  save <quests.gdd>     match a save's quest / task uids and condition words against the data
";

struct Args {
    game: String,
    mod_name: Option<String>,
    cmd: Cmd,
}

enum Cmd {
    Check,
    Quest { name: String },
    Conv { name: String },
    ConvFile { files: Vec<String> },
    Save { path: String },
}

fn parse_args() -> Result<Args> {
    let mut a = cli::Args::from_env(HELP);
    let game = match a.opt_str("--game")? {
        Some(g) => g,
        None => anvil_platform::env::var(c"GD_ROOT").context("pass --game or set GD_ROOT")?,
    };
    let mod_name = a.opt_str("--mod")?;
    let cmd = match a.command()?.as_str() {
        "check" => Cmd::Check,
        "quest" => Cmd::Quest {
            name: a.arg("name")?,
        },
        "conv" => Cmd::Conv {
            name: a.arg("name")?,
        },
        "conv-file" => Cmd::ConvFile { files: a.strings() },
        "save" => Cmd::Save {
            path: a.arg("path")?,
        },
        other => bail!("unknown command ", other, " (see --help)"),
    };
    a.finish()?;
    Ok(Args {
        game,
        mod_name,
        cmd,
    })
}

/// (layer, entry name, bytes) of every entry with `ext` in `<layer>/resources/<arc>`:
/// the install's layers, then the mod's ([`mod_layers`]) or the Crucible's by default.
fn entries(
    game: &str,
    arc: &str,
    ext: &str,
    mod_name: Option<&str>,
) -> Result<Vec<(String, String, Vec<u8>)>> {
    let extra: Vec<String> = match mod_name {
        Some(m) => mod_layers(m),
        None => SURVIVAL_LAYERS.iter().map(|l| (*l).to_owned()).collect(),
    };
    let mut out = Vec::new();
    for layer in LAYERS
        .iter()
        .copied()
        .chain(extra.iter().map(String::as_str))
    {
        let dir = join(&join(game, layer), "resources");
        let p = join(&dir, arc);
        // survivalmode2 names its archives in lower case.
        let p = if fs::exists(&p) {
            p
        } else {
            join(&dir, &arc.to_ascii_lowercase())
        };
        if !fs::exists(&p) {
            continue;
        }
        let a = Archive::open(&p)?;
        for e in &a.entries {
            if e.name.to_ascii_lowercase().ends_with(ext) {
                out.push((
                    if layer.is_empty() {
                        "base".into()
                    } else {
                        layer.to_string()
                    },
                    e.name.to_owned(),
                    a.read(e)?,
                ));
            }
        }
    }
    Ok(out)
}

#[derive(Default)]
struct Stats {
    conds: SortedMap<String, (usize, String)>,
    actions: SortedMap<String, (usize, String)>,
}

impl Stats {
    fn cond(&mut self, c: &Option<Conditions>) {
        for c in c.iter().flat_map(|c| &c.list) {
            let e = self
                .conds
                .entry(format!(Zeros(c.kind, 2), " ", condition_name(&c.cond)))
                .or_default();
            e.0 += 1;
            if e.1.is_empty() {
                e.1 = format!(Dbg(&c.comparator), " ", Dbg(&c.cond));
            }
        }
    }
    fn acts(&mut self, a: &[Action]) {
        for a in a {
            let e = self.actions.entry(action_name(a).to_string()).or_default();
            e.0 += 1;
            if e.1.is_empty() {
                e.1 = format!(Dbg(a));
            }
        }
    }
    fn step(&mut self, s: &Step) {
        self.cond(&s.conditions);
        self.acts(&s.actions);
        for c in &s.children {
            self.step(c);
        }
    }
}

fn print_conds(c: &Option<Conditions>, ind: &str) {
    if let Some(c) = c {
        println!(
            ind,
            "conditions (",
            if c.any() { "any" } else { "all" },
            "):"
        );
        for e in &c.list {
            println!(
                ind,
                "  [",
                e.kind,
                "] ",
                Dbg(&e.comparator),
                " ",
                Dbg(&e.cond)
            );
        }
    }
}

fn print_acts(a: &[Action], ind: &str) {
    for a in a {
        println!(ind, "action ", Dbg(a));
    }
}

fn print_step(c: &Conversation, s: &Step, depth: usize) {
    let ind = "  ".repeat(depth);
    let text: String = c.text(s).chars().take(90).collect();
    println!(
        ind,
        "#",
        s.index,
        " ",
        Dbg(&s.kind),
        " flags=",
        s.flags,
        " link=",
        Dbg(&s.link),
        " \"",
        text,
        "\""
    );
    if !s.voice.is_empty() {
        println!(ind, "    vo ", s.voice);
    }
    print_conds(&s.conditions, &format!(ind, "    "));
    print_acts(&s.actions, &format!(ind, "    "));
    for ch in &s.children {
        print_step(c, ch, depth + 1);
    }
}

anvil_platform::entry!(run);

fn run() -> i32 {
    gd_tools::exit_code(tool())
}

fn tool() -> Result<()> {
    let args = parse_args()?;
    if let Some(m) = &args.mod_name {
        ensure!(
            mod_layers(m)
                .iter()
                .any(|l| fs::is_dir(&join(&args.game, l))),
            "mod ",
            m,
            ": no layer folder under ",
            args.game
        );
    }
    match args.cmd {
        Cmd::Check => {
            let mut stats = Stats::default();
            for (arc, ext) in [("Quests.arc", ".qst"), ("Conversations.arc", ".cnv")] {
                let mut per: SortedMap<String, (usize, usize)> = SortedMap::new();
                for (layer, name, data) in entries(&args.game, arc, ext, args.mod_name.as_deref())?
                {
                    let e = per.entry(layer.clone()).or_default();
                    let res = if ext == ".qst" {
                        Quest::parse(&data).map(|q| {
                            for t in &q.tasks {
                                for ev in t.incentives.iter().chain(&t.rewards) {
                                    stats.cond(&ev.conditions);
                                    stats.acts(&ev.actions);
                                }
                                for o in &t.objectives {
                                    stats.cond(&o.conditions);
                                    stats.acts(&o.actions);
                                }
                            }
                        })
                    } else {
                        Conversation::parse(&data).map(|c| stats.step(&c.root))
                    };
                    match res {
                        Ok(()) => e.0 += 1,
                        Err(err) => {
                            e.1 += 1;
                            println!("ERROR ", layer, "/", name, ": ", err);
                        }
                    }
                }
                for (layer, (ok, bad)) in per {
                    println!(arc, " ", layer, ": ", ok, " ok, ", bad, " errors");
                }
            }
            println!("\ncondition types:");
            for (k, (n, ex)) in &stats.conds {
                println!(
                    "  ",
                    Left(k, 28),
                    " ",
                    Right(n, 6),
                    "  e.g. ",
                    ex.chars().take(150).collect::<String>()
                );
            }
            println!("\naction types:");
            for (k, (n, ex)) in &stats.actions {
                println!(
                    "  ",
                    Left(k, 28),
                    " ",
                    Right(n, 6),
                    "  e.g. ",
                    ex.chars().take(150).collect::<String>()
                );
            }
        }
        Cmd::Quest { name } => {
            for (layer, n, data) in
                entries(&args.game, "Quests.arc", ".qst", args.mod_name.as_deref())?
            {
                if !n.to_ascii_lowercase().contains(&name.to_ascii_lowercase()) {
                    continue;
                }
                let q = Quest::parse(&data)?;
                println!(
                    "== ",
                    layer,
                    "/",
                    n,
                    ": v",
                    q.version,
                    " id ",
                    "0x",
                    HexW(q.id, 8),
                    " flags ",
                    q.flags,
                    " \"",
                    q.group(),
                    "\" / \"",
                    q.name(),
                    "\""
                );
                for t in &q.tasks {
                    println!(
                        "  task ",
                        "0x",
                        HexW(t.uid, 8),
                        " flag ",
                        t.flag,
                        " blocker ",
                        t.blocker,
                        " \"",
                        q.texts.get(t.name_text),
                        "\""
                    );
                    for ev in &t.incentives {
                        println!("    incentive \"", q.texts.get(ev.text), "\"");
                        print_conds(&ev.conditions, "      ");
                        print_acts(&ev.actions, "      ");
                    }
                    for o in &t.objectives {
                        println!(
                            "    objective ",
                            "0x",
                            HexW(o.uid, 8),
                            " \"",
                            q.texts.get(o.text),
                            "\""
                        );
                        print_conds(&o.conditions, "      ");
                        print_acts(&o.actions, "      ");
                    }
                    for ev in &t.rewards {
                        println!("    reward \"", q.texts.get(ev.text), "\"");
                        print_conds(&ev.conditions, "      ");
                        print_acts(&ev.actions, "      ");
                    }
                }
            }
        }
        Cmd::Save { path } => {
            let save = gd_formats::save::gdd::Quests::parse(&fs::read(&path)?)?;
            let mut defs = anvil_platform::collections::HashMap::default();
            for (_, n, data) in entries(&args.game, "Quests.arc", ".qst", args.mod_name.as_deref())?
            {
                let q = Quest::parse(&data)?;
                defs.insert(q.id, (n, q));
            }
            let (mut qok, mut qbad, mut tok, mut tbad, mut wok, mut wbad, mut missing) =
                (0, 0, 0, 0, 0, 0, 0);
            for sq in &save.quests {
                let Some((n, q)) = defs.get(&sq.id) else {
                    missing += 1;
                    continue;
                };
                if q.hash == sq.uid {
                    qok += 1
                } else {
                    qbad += 1
                }
                for st in &sq.tasks {
                    let Some(t) = q.task(st.id) else {
                        println!(n, ": unknown task ", "0x", Hex(st.id));
                        continue;
                    };
                    if t.hash == st.uid {
                        tok += 1
                    } else {
                        tbad += 1
                    }
                    let words: usize = t.objectives.iter().map(|o| o.saved_words()).sum();
                    if words * 4 == st.conditions.len() {
                        wok += 1
                    } else {
                        wbad += 1;
                        println!(
                            n,
                            " task ",
                            "0x",
                            Hex(st.id),
                            ": ",
                            st.conditions.len(),
                            " condition bytes, expected ",
                            words,
                            " words"
                        );
                    }
                    if st.state != 1 && !st.conditions.is_empty() {
                        println!(
                            "  ",
                            n,
                            " task ",
                            "0x",
                            Hex(st.id),
                            " state ",
                            st.state,
                            " words ",
                            Dbg(&st
                                .conditions
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(|w| u32::from_le_bytes(*w))
                                .collect::<Vec<_>>())
                        );
                    }
                }
            }
            println!(
                "quests: ",
                qok,
                " hash ok, ",
                qbad,
                " hash mismatch, ",
                missing,
                " not in data; tasks: ",
                tok,
                " hash ok, ",
                tbad,
                " mismatch; condition words: ",
                wok,
                " ok, ",
                wbad,
                " bad"
            );
        }
        Cmd::Conv { name } => {
            for (layer, n, data) in entries(
                &args.game,
                "Conversations.arc",
                ".cnv",
                args.mod_name.as_deref(),
            )? {
                if !n.to_ascii_lowercase().contains(&name.to_ascii_lowercase()) {
                    continue;
                }
                let c = Conversation::parse(&data)?;
                println!(
                    "== ",
                    layer,
                    "/",
                    n,
                    ": v",
                    c.version,
                    " id ",
                    "0x",
                    HexW(c.id, 8)
                );
                print_step(&c, &c.root, 1);
            }
        }
        Cmd::ConvFile { files } => {
            for f in files {
                let c = Conversation::parse(&fs::read(&f)?)?;
                println!("== ", f, ": v", c.version, " id ", "0x", HexW(c.id, 8));
                print_step(&c, &c.root, 1);
            }
        }
    }
    Ok(())
}
