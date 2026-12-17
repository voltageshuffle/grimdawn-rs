//! Decode / dump / round-trip Grim Dawn save files: every recognised file is decoded, re-encoded and compared
//! with the input; `--game` resolves character record names against the merged database + Text_EN tags; `--out`
//! mirrors the input file names.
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
use anvil_platform::slice::SliceExt;
use anvil_platform::string::{String, ToString};
use anvil_platform::vec::Vec;
use anvil_platform::{fs, println};

use anvil_platform::bail;
use anvil_platform::error::{Context, Result};
use anvil_platform::fmt::Left;
use gd_formats::arc::Archive;
use gd_formats::save::gdc::{EQUIP_SLOT_NAMES, Gdc};
use gd_formats::save::item::Item;
use gd_formats::save::item::StashSack;
use gd_formats::save::{Kind, SaveFile};
use gd_formats::text::TagTable;
use gd_formats::vfs::{Database, LAYERS};
use gd_tools::cli;
use gd_tools::show::Dbg;

const HELP: &str = "\
Decode / dump / round-trip Grim Dawn save files.

Usage: gd-save [--dump] [--game DIR] [--out DIR] <file or dir>...

  --dump       print every item (character, stash and transfer files)
  --game DIR   game install directory, used to resolve records and tags
  --out DIR    write the re-encoded files into this directory
";

struct Args {
    dump: bool,
    game: Option<String>,
    out: Option<String>,
    paths: Vec<String>,
}

struct Names {
    db: Database,
    tags: TagTable,
}

impl Names {
    fn open(root: &str) -> Result<Self> {
        let db = Database::open(root)?;
        let mut tags = TagTable::default();
        // Engine order: later files don't override, so add the newest layer first.
        for layer in LAYERS.iter().rev() {
            let dir = join(&join(root, layer), "resources");
            // gdx3 (GOG) names its archives in lower case.
            let Ok(arc) = Archive::open(&join(&dir, "Text_EN.arc"))
                .or_else(|_| Archive::open(&join(&dir, "text_en.arc")))
            else {
                continue;
            };
            for e in &arc.entries {
                if TagTable::is_tag_file(e.name) {
                    tags.add_file(&arc.read(e)?);
                }
            }
        }
        Ok(Self { db, tags })
    }

    fn tag(&self, t: &str) -> String {
        self.tags
            .get(t)
            .map(|s| s.to_string())
            .unwrap_or_else(|| t.to_string())
    }

    fn item(&self, it: &Item) -> String {
        let missing: Vec<&str> = it.records().filter(|r| self.db.get(r).is_none()).collect();
        let name = |rec: &str| -> Option<String> {
            let r = self.db.get(rec)?;
            let tag = r
                .str("itemNameTag")
                .or_else(|| r.str("description"))
                .or_else(|| r.str("lootRandomizerName"))?;
            Some(self.tag(tag))
        };
        let mut s = String::new();
        if !it.prefix_name.is_empty()
            && let Some(p) = name(&it.prefix_name)
        {
            s.push_str(&p);
            s.push(' ');
        }
        s.push_str(&name(&it.base_name).unwrap_or_else(|| "?".into()));
        if !it.suffix_name.is_empty()
            && let Some(p) = name(&it.suffix_name)
        {
            s.push(' ');
            s.push_str(&p);
        }
        if missing.is_empty() {
            s
        } else {
            format!(s, "  [MISSING RECORDS: ", missing.join(", "), "]")
        }
    }
}

/// Recursively collects recognised files as (path, path relative to the argument).
fn collect(base: &str, p: &str, out: &mut Vec<(String, String)>) -> Result<()> {
    if fs::is_dir(p) {
        let mut v: Vec<String> = fs::read_dir(p)?.into_iter().map(|e| e.name).collect();
        v.sort();
        for c in v {
            collect(base, &join(p, &c), out)?;
        }
    } else if Kind::from_path(p).is_some() {
        let rel = p
            .strip_prefix(base)
            .map_or(p, |r| r.trim_start_matches('/'));
        out.push((p.to_owned(), rel.to_owned()));
    }
    Ok(())
}

fn summary(f: &SaveFile) -> String {
    match f {
        SaveFile::Character(g) => format!(
            "character ",
            Dbg(&g.header.name),
            " level ",
            g.header.level,
            " (",
            g.header.class_tag,
            "), ",
            g.skills.skills.len(),
            " skills, ",
            g.stash.sacks.len(),
            " stash pages"
        ),
        SaveFile::Quests(q) => format!(q.quests.len(), " quests, ", q.tokens.len(), " tokens"),
        SaveFile::Conversations(c) => format!(c.conversations.len(), " conversations"),
        SaveFile::FogOfWar(f) => format!(f.regions.len(), " regions"),
        SaveFile::Map(m) => format!(
            "map ",
            Dbg(&m.map_path),
            ", mod ",
            Dbg(&m.mod_name),
            ", spawn ",
            Dbg(&m.spawn.map(|s| s.position))
        ),
        SaveFile::Tagged(t) => format!(t.entries.len(), " properties"),
        SaveFile::Transfer(t) => {
            format!(
                t.sacks.len(),
                " pages, ",
                t.sacks.iter().map(|s| s.items.len()).sum::<usize>(),
                " items"
            )
        }
        SaveFile::Transmutes(t) => format!(t.entries.len(), " groups"),
        SaveFile::Reagents(r) => format!(r.entries.len(), " reagents"),
        SaveFile::PlayMenu(p) => {
            format!(
                "last character ",
                Dbg(&p.character),
                ", map ",
                Dbg(&p.level_name)
            )
        }
    }
}

fn stash_items(sacks: &[StashSack], f: &mut impl FnMut(&Item)) {
    for s in sacks {
        for i in &s.items {
            f(&i.item);
        }
    }
}

/// Calls `f` with every item of a character, stash or transfer file.
fn for_each_item(file: &SaveFile, mut f: impl FnMut(&Item)) {
    match file {
        SaveFile::Character(g) => {
            if let Some(inv) = &g.inventory.data {
                for s in &inv.sacks {
                    s.items.iter().for_each(|i| f(&i.item));
                }
                inv.equipment.iter().for_each(|s| f(&s.item));
                for w in &inv.weapons {
                    w.slots.iter().for_each(|s| f(&s.item));
                }
            }
            stash_items(&g.stash.sacks, &mut f);
        }
        SaveFile::Transfer(t) => stash_items(&t.sacks, &mut f),
        _ => {}
    }
}

fn character_report(g: &Gdc, names: Option<&Names>) {
    let class = names
        .map(|n| n.tag(&g.header.class_tag))
        .unwrap_or_else(|| g.header.class_tag.clone());
    println!(
        "    name ",
        Dbg(&g.header.name),
        ", class ",
        class,
        ", level ",
        g.bio.level,
        " (xp ",
        g.bio.experience,
        "), money ",
        g.info.money
    );
    println!(
        "    attributes: physique ",
        g.bio.physique,
        " cunning ",
        g.bio.cunning,
        " spirit ",
        g.bio.spirit,
        "; unspent: attr ",
        g.bio.attribute_points,
        " skill ",
        g.bio.skill_points,
        " devotion ",
        g.bio.devotion_points
    );
    for m in g.masteries() {
        println!("    mastery ", m.name, " (level ", m.level, ")");
    }
    let Some(inv) = &g.inventory.data else { return };
    let show = |slot: &str, it: &Item| {
        if it.is_empty() {
            return;
        }
        match names {
            Some(n) => println!(
                "    ",
                Left(slot, 10),
                " ",
                n.item(it),
                "  <",
                it.base_name.as_str(),
                ">"
            ),
            None => println!("    ", Left(slot, 10), " ", it.base_name.as_str()),
        }
    };
    for (i, s) in inv.equipment.iter().enumerate() {
        show(EQUIP_SLOT_NAMES[i], &s.item);
    }
    for (w, set) in inv.weapons.iter().enumerate() {
        for (i, s) in set.slots.iter().enumerate() {
            show(&format!("weapon", w + 1, ["a", "b"][i]), &s.item);
        }
    }
}

fn check(
    p: &str,
    rel: &str,
    kind: Kind,
    data: &[u8],
    args: &Args,
    names: Option<&Names>,
) -> Result<()> {
    let f = SaveFile::parse(kind, data)?;
    println!(p, ": ", summary(&f));
    let enc = f.encode()?;
    let again = SaveFile::parse(kind, &enc).context("re-decoding the encoded file")?;
    if again != f {
        bail!("decode(encode(x)) != x");
    }
    if let Some(seed) = f.seed() {
        // Re-encrypt under a different seed: the writer must not depend on the input bytes.
        let mut g = f.clone();
        g.set_seed(seed ^ 0x9E37_79B9);
        let other = g.encode()?;
        let mut back = SaveFile::parse(kind, &other).context("decoding the re-seeded file")?;
        back.set_seed(seed);
        if back != f || other == data {
            bail!("re-seeded encode/decode mismatch");
        }
    }
    if enc == data {
        println!(
            "    round trip: byte-identical (",
            data.len(),
            " bytes); re-seeded encode decodes equal"
        );
    } else if let SaveFile::FogOfWar(fw) = &f {
        let (payload, missing) = gd_formats::save::fow::Fow::decompress_lossy(data)?;
        if payload != fw.payload()? {
            bail!("FOW payload mismatch");
        }
        println!(
            "    round trip: LZ4 stream differs (",
            data.len(),
            " -> ",
            enc.len(),
            " bytes; input was missing ",
            missing,
            " trailing stream bytes); \
             decompressed payload identical, decode(encode(x)) == x"
        );
    } else {
        bail!("re-encoded bytes differ");
    }
    if let SaveFile::Character(g) = &f {
        character_report(g, names);
    }
    if let Some(n) = names {
        // Every database reference anywhere in the decoded structure.
        let mut refs: Vec<&str> = Vec::new();
        for_each_item(&f, |it| {
            for name in [
                it.base_name,
                it.prefix_name,
                it.suffix_name,
                it.modifier_name,
                it.transmute_name,
                it.relic_name,
                it.relic_bonus,
                it.augment_name,
                it.ascendant_name,
            ] {
                if name.as_str().starts_with("records/") {
                    refs.push(name.as_str());
                }
            }
        });
        if let SaveFile::Character(g) = &f {
            refs.extend(
                g.skills
                    .skills
                    .iter()
                    .map(|s| s.name.as_str())
                    .filter(|s| s.starts_with("records/")),
            );
        }
        refs.sort();
        refs.dedup();
        let missing: Vec<&&str> = refs.iter().filter(|r| n.db.get(r).is_none()).collect();
        println!(
            "    database references: ",
            refs.len(),
            " distinct, ",
            missing.len(),
            " missing ",
            Dbg(&missing)
        );
    }
    if args.dump {
        for_each_item(&f, |it| {
            println!(
                "    item ",
                it.base_name.as_str(),
                " ",
                it.prefix_name.as_str(),
                " ",
                it.suffix_name.as_str(),
                " x",
                it.stack_count
            );
        });
    }
    if let Some(out) = &args.out {
        let dst = join(out, rel);
        if let Some(dir) = anvil_platform::path::parent(&dst) {
            fs::create_dir_all(dir)?;
        }
        fs::write(&dst, &enc)?;
    }
    Ok(())
}

anvil_platform::entry!(run);

fn run() -> i32 {
    gd_tools::exit_code(tool())
}

fn tool() -> Result<()> {
    let mut cli = cli::Args::from_env(HELP);
    let args = Args {
        dump: cli.flag("--dump"),
        game: cli.opt_str("--game")?,
        out: cli.opt_str("--out")?,
        paths: cli.strings(),
    };
    cli.finish()?;
    if args.paths.is_empty() {
        bail!("no input files");
    }
    let names = match &args.game {
        Some(g) => Some(Names::open(g).context("opening game database")?),
        None => None,
    };
    let mut files = Vec::new();
    for p in &args.paths {
        let base = if fs::is_dir(p) {
            p
        } else {
            anvil_platform::path::parent(p).unwrap_or("")
        };
        collect(base, p, &mut files)?;
    }
    let (mut ok, mut failed) = (0, 0);
    for (p, rel) in &files {
        let kind = Kind::from_path(p).unwrap();
        let data = fs::read(p)?;
        match check(p, rel, kind, &data, &args, names.as_ref()) {
            Ok(()) => ok += 1,
            Err(e) => {
                failed += 1;
                println!(p, ": ERROR ", e);
            }
        }
    }
    println!(ok, " ok, ", failed, " failed");
    if failed > 0 {
        bail!(failed, " file(s) failed");
    }
    Ok(())
}
