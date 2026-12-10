//! Real-game parity tools (docs/parity.md), all `#[ignore]`d and driven by environment variables:
//! - `generate`: builds the check saves of a spec (`re/harness/mk.py`) and our sheet for each, for the harness.
//! - `export_tables`: the item / skill / devotion tables the spec is written from.
//! - `expected`: rewrites `real_parity.tsv`, the real game's values the `real_parity` test checks.
//!
//! They read the install (`GD_ROOT`).
use alloc::collections::BTreeMap;
use core::fmt::Write as _;
use gd_formats::save::gdc::{EQUIP_SLOT_NAMES, Gdc, Skill as GSkill};
use gd_formats::save::item::Item;
use gd_game::sheet_dps::SheetDpsValues;
use gd_game::testing::{TempDir, TestGame, data};
use gd_game_core::combat::Combatant;
use gd_game_core::inventory::{Inventory, Requirements};
use gd_game_core::player::Loadout;

#[derive(Default, Clone)]
struct Spec {
    id: String,
    level: u32,
    phys: f32,
    cun: f32,
    spi: f32,
    eq: Vec<(String, [String; 7])>,
    sk: Vec<(String, u32)>,
    dev: Vec<String>,
    diff: usize,
}

fn parse(text: &str) -> Vec<Spec> {
    let mut v: Vec<Spec> = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "SAVE" => v.push(Spec {
                id: f[1].into(),
                level: f[2].parse().unwrap(),
                phys: f[3].parse().unwrap(),
                cun: f[4].parse().unwrap(),
                spi: f[5].parse().unwrap(),
                diff: 2,
                ..Default::default()
            }),
            "EQ" => v.last_mut().unwrap().eq.push((
                f[1].into(),
                [f[2], f[3], f[4], f[5], f[6], f[7], f[8]].map(str::to_owned),
            )),
            "SK" => v
                .last_mut()
                .unwrap()
                .sk
                .push((f[1].into(), f[2].parse().unwrap())),
            "DEV" => v.last_mut().unwrap().dev.push(f[1].into()),
            "DIFF" => v.last_mut().unwrap().diff = f[1].parse().unwrap(),
            _ => {}
        }
    }
    v
}

fn dash(s: &str) -> String {
    if s == "-" {
        String::new()
    } else {
        s.to_owned()
    }
}

fn gskill(name: &str, level: u32) -> GSkill {
    GSkill {
        name: name.to_owned(),
        level,
        enabled: 1,
        unk_205: 0,
        devotion_level: 0,
        devotion_experience: 0,
        sublevel: 0,
        skill_active: 1,
        skill_transition: 0,
        autocast_skill: String::new(),
        autocast_controller: String::new(),
    }
}

/// Our sheet for the game's current state (`real_parity::sheet_rows`) and the equipment slots holding a detached
/// item.
fn sheet(game: &mut TestGame, steps: usize) -> (BTreeMap<String, String>, Vec<String>) {
    let player = game.spawn_player();
    game.steps(steps);
    let inv = game.app.world().resource::<Inventory>();
    let detached: Vec<String> = inv
        .equipped
        .iter()
        .enumerate()
        .filter(|(i, it)| it.is_some() && inv.detached[*i].is_some())
        .map(|(i, _)| format!("slot{i}"))
        .collect();
    if std::env::var("GD_GEN_DEBUG").is_ok() {
        let rq = game.get::<Requirements>(player);
        let [p, c, s] = rq.attributes;
        println!("  player req level {} attributes {p} {c} {s}", rq.level);
        for (i, it) in inv.equipped.iter().enumerate() {
            if let Some(it) = it {
                let r = inv
                    .info(it)
                    .map(|x| x.resolved.requirements)
                    .unwrap_or_default();
                println!(
                    "  eq[{i}] {} detached {} req level {} attributes {} {} {}",
                    it.base_name,
                    inv.detached[i].is_some(),
                    r.level,
                    r.physique,
                    r.cunning,
                    r.spirit
                );
            }
        }
    }
    let rows = super::real_parity::sheet_rows(
        &game.data(),
        &game.rules(),
        &game.get::<Combatant>(player).profile,
        &game.app.world().resource::<SheetDpsValues>().0,
        &game.get::<Loadout>(player).items,
    );
    (rows, detached)
}

/// Appends `v` as a JSON string.
fn json_str(out: &mut String, v: &str) {
    out.push('"');
    for ch in v.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `GD_GEN=<spec.txt> GD_GEN_OUT=<dir> [GD_GEN_ONLY=<id prefix>]`: each SAVE of the spec as `<dir>/_<id>/player.gdc`
/// (weapon set I active) and our sheet for it as `<dir>/<id>.json`.
#[test]
#[ignore = "tool: builds the real-game check saves (docs/parity.md)"]
fn generate() {
    let path = std::env::var("GD_GEN").expect("GD_GEN=<spec.txt>");
    let out = std::path::PathBuf::from(std::env::var("GD_GEN_OUT").expect("GD_GEN_OUT=<dir>"));
    let only = std::env::var("GD_GEN_ONLY").ok();
    let specs = parse(&std::fs::read_to_string(path).unwrap());
    let Some(data) = data() else { return };
    let db = &data.db;
    let trees = gd_sim::skills::class_trees(db);
    let mastery_recs: Vec<String> = trees
        .iter()
        .filter_map(|(_, t)| {
            gd_sim::skills::tree_skills(db, t)
                .first()
                .map(|s| s.as_str().to_owned())
        })
        .collect();
    let Some(mut new) = TestGame::new_character("Gen", false, false) else {
        return;
    };
    new.spawn_player();
    let template = Gdc::parse(&std::fs::read(new.save_now()).unwrap()).unwrap();
    let levels = new.rules().levels.clone();
    drop(new);
    let tmp = TempDir::new("gd-gen");
    let build = |sp: &Spec, attrs: [f32; 3]| -> Gdc {
        let mut g = template.clone();
        g.header.name = sp.id.clone();
        // The difficulty the character was last played on (and has reached): the sheet's resistance penalties.
        g.info.has_been_in_game = 1;
        g.info.last_difficulty = sp.diff as u8;
        g.info.greatest_difficulty = sp.diff as u8;
        g.header.level = sp.level;
        g.bio.level = sp.level;
        // The experience at the start of the level, so a loader that derives the level from it agrees.
        g.bio.experience = gd_sim::progress::Progress::level_start(&levels, sp.level as i32) as u32;
        g.bio.physique = attrs[0];
        g.bio.cunning = attrs[1];
        g.bio.spirit = attrs[2];
        // The stored base life / energy: 250 + 20 / 8 / 12 life and 16 energy per physique / cunning / spirit point.
        let [lp, lc, ls] = attrs.map(|v| ((v - 50.0) / 8.0).floor());
        g.bio.health = 250.0 + 20.0 * lp + 8.0 * lc + 12.0 * ls;
        g.bio.energy = 250.0 + 16.0 * ls;
        g.bio.attribute_points = 0;
        g.bio.skill_points = 0;
        g.skills.skills.clear();
        let mut masteries = 0;
        for (name, lv) in &sp.sk {
            assert!(db.get(name).is_some(), "{}: no skill record {name}", sp.id);
            if mastery_recs.contains(name) {
                masteries += 1;
            }
            g.skills.skills.push(gskill(name, *lv));
        }
        for rec in &sp.dev {
            assert!(db.get(rec).is_some(), "{}: no devotion record {rec}", sp.id);
            g.skills.skills.push(gskill(rec, 1));
        }
        g.bio.devotion_points = 0;
        g.bio.total_devotion = sp.dev.len() as u32;
        g.skills.masteries_allowed = masteries.max(g.skills.masteries_allowed);
        // Weapon swap enabled, set I active (set II stays empty).
        g.info.alternate_config_enabled = 1;
        g.info.alternate_config = 0;
        let d = g.inventory.data.as_mut().unwrap();
        for s in d.equipment.iter_mut() {
            s.item = Item::default();
            s.attached = 0;
        }
        for set in d.weapons.iter_mut() {
            for s in set.slots.iter_mut() {
                s.item = Item::default();
                s.attached = 0;
            }
        }
        for (slot, [base, pre, suf, comp, aug, bonus, seed]) in &sp.eq {
            for r in [base, pre, suf, comp, aug, bonus] {
                assert!(r == "-" || db.get(r).is_some(), "{}: no record {r}", sp.id);
            }
            let it = Item {
                base_name: base.clone(),
                prefix_name: dash(pre),
                suffix_name: dash(suf),
                relic_name: dash(comp),
                augment_name: dash(aug),
                relic_bonus: dash(bonus),
                // A completed component (its bonus chosen) holds all its parts.
                var1: if bonus == "-" {
                    0
                } else {
                    db.get(comp)
                        .map_or(0, gd_sim::items::components::shards_needed)
                },
                seed: seed.parse().unwrap(),
                stack_count: 1,
                ..Default::default()
            };
            let s = match slot.as_str() {
                "weapon1" => &mut d.weapons[0].slots[0],
                "weapon2" => &mut d.weapons[0].slots[1],
                _ => {
                    let i = EQUIP_SLOT_NAMES
                        .iter()
                        .position(|n| *n == slot)
                        .unwrap_or_else(|| panic!("{}: bad slot {slot}", sp.id));
                    &mut d.equipment[i]
                }
            };
            s.item = it;
            s.attached = 1;
        }
        d.use_alternate = 0;
        g
    };
    let load = |g: &Gdc, name: &str, diff: usize| -> TestGame {
        let p = format!("{}/{name}.gdc", tmp.path());
        std::fs::write(&p, g.encode().unwrap()).unwrap();
        TestGame::with_save_mode(&p, diff, false).expect("game")
    };
    for sp in &specs {
        if only
            .as_ref()
            .is_some_and(|o| !sp.id.starts_with(o.as_str()))
        {
            continue;
        }
        // Attributes < 0 mean "as much as the worn items require" (probed with huge attributes).
        let mut attrs = [sp.phys, sp.cun, sp.spi];
        if attrs.iter().any(|a| *a < 0.0) {
            let probe = build(sp, [5000.0; 3]);
            let mut need = [0u32; 3];
            let mut need_level = 0;
            let mut game = load(&probe, &format!("{}_probe", sp.id), sp.diff);
            game.spawn_player();
            game.steps(5);
            let inv = game.app.world().resource::<Inventory>();
            for it in inv.equipped.iter().flatten() {
                if let Some(x) = inv.info(it) {
                    let r = &x.resolved.requirements;
                    need[0] = need[0].max(r.physique);
                    need[1] = need[1].max(r.cunning);
                    need[2] = need[2].max(r.spirit);
                    need_level = need_level.max(r.level);
                }
            }
            for i in 0..3 {
                if attrs[i] < 0.0 {
                    // 50 + 8 per spent point
                    attrs[i] = 50.0 + 8.0 * ((need[i] as f32 - 50.0).max(0.0) / 8.0).ceil();
                    if [sp.phys, sp.cun, sp.spi][i] < -1.5 {
                        // one step below the requirement
                        attrs[i] = (attrs[i] - 8.0).max(50.0);
                    }
                }
            }
            let [p, c, s] = attrs;
            println!(
                "   {} auto attributes {p} {c} {s} (level need {need_level})",
                sp.id
            );
        }
        // The generated file loaded once; the port's own writer then re-emits it (item skills, class tag, ...).
        let mut game = load(&build(sp, attrs), &sp.id, sp.diff);
        game.spawn_player();
        game.steps(40);
        let player_dir = out.join(format!("_{}", sp.id));
        if player_dir.exists() {
            std::fs::remove_dir_all(&player_dir).unwrap();
        }
        // Only player.gdc: the port's world files are not meant for the real game.
        std::fs::create_dir_all(&player_dir).unwrap();
        let final_path = player_dir.join("player.gdc");
        std::fs::copy(game.save_now(), &final_path).unwrap();
        drop(game);
        // The delivered file: weapon swap enabled, set I active.
        let mut fin = Gdc::parse(&std::fs::read(&final_path).unwrap()).unwrap();
        fin.info.alternate_config_enabled = 1;
        fin.info.alternate_config = 0;
        fin.inventory.data.as_mut().unwrap().use_alternate = 0;
        std::fs::write(&final_path, fin.encode().unwrap()).unwrap();
        let (rows, detached) = sheet(&mut load(&fin, &format!("{}_fin", sp.id), sp.diff), 40);
        println!(
            "SAVE {} level {} detached [{}]",
            sp.id,
            sp.level,
            detached.join(" ")
        );
        let mut s = String::from("{\"id\":");
        json_str(&mut s, &sp.id);
        let [p, c, sk] = attrs;
        write!(
            s,
            ",\"level\":{},\"attrs\":[{p},{c},{sk}],\"A\":{{",
            sp.level
        )
        .unwrap();
        for (i, (k, v)) in rows.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            json_str(&mut s, k);
            s.push(':');
            json_str(&mut s, v);
        }
        s.push_str("}}");
        std::fs::write(out.join(format!("{}.json", sp.id)), s).unwrap();
    }
}

/// `GD_GEN_EXPORT=<dir>`: item / affix / skill / devotion / sheet label tables for the spec author (`re/harness/mk.py`).
#[test]
#[ignore = "tool: exports the tables the save spec is written from (docs/parity.md)"]
fn export_tables() {
    let dir = std::env::var("GD_GEN_EXPORT").expect("GD_GEN_EXPORT=<dir>");
    let Some(data) = data() else { return };
    let db = &data.db;
    std::fs::create_dir_all(&dir).unwrap();
    let tags = data.tags();
    // Items / affixes / components / augments: name, class, non-zero numeric fields + strings.
    let mut names: Vec<&str> = db
        .names()
        .filter(|n| {
            n.starts_with("records/items/gear")
                || n.starts_with("records/items/lootaffixes")
                || n.starts_with("records/items/enchants")
                || n.starts_with("records/items/materia")
                || n.starts_with("records/items/crafting")
                || n.starts_with("records/items/faction")
        })
        .collect();
    names.sort_unstable();
    let mut s = String::new();
    for n in names {
        let r = db.get(n).unwrap();
        let mut f = String::new();
        for (k, v) in r.fields.iter() {
            let vals: Vec<String> = v
                .iter()
                .filter_map(|x| match x {
                    gd_formats::arz::RawValue::Float(x) if *x != 0.0 => Some(format!("{x}")),
                    gd_formats::arz::RawValue::Int(x) if *x != 0 => Some(format!("{x}")),
                    gd_formats::arz::RawValue::Bool(true) => Some("true".into()),
                    gd_formats::arz::RawValue::Str(x) if !x.is_empty() => Some(x.to_string()),
                    _ => None,
                })
                .collect();
            if !vals.is_empty() {
                write!(f, "{k}={};", vals.join(",")).unwrap();
            }
        }
        let name_tag = r
            .str("itemNameTag")
            .or(r.str("lootRandomizerName"))
            .unwrap_or("");
        writeln!(
            s,
            "{n}\t{}\t{}\t{}",
            r.class,
            tags.get(name_tag).unwrap_or(""),
            f
        )
        .unwrap();
    }
    std::fs::write(format!("{dir}/items.tsv"), s).unwrap();
    // Class trees.
    let mut s = String::new();
    for (pane, tree) in gd_sim::skills::class_trees(db) {
        for (i, sk) in gd_sim::skills::tree_skills(db, &tree).iter().enumerate() {
            let rec = db.get(sk.as_str());
            let disp = gd_sim::skills::display_record_ref(db, sk.as_str());
            writeln!(
                s,
                "{pane}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                i + 1,
                sk.as_str(),
                rec.map_or("?", |r| r.class.as_str()),
                disp.and_then(|r| r.str("skillDisplayName"))
                    .and_then(|t| tags.get(t))
                    .unwrap_or(""),
                disp.and_then(|r| r.f32("skillMaxLevel")).unwrap_or(0.0),
                disp.and_then(|r| r.f32("skillUltimateLevel"))
                    .unwrap_or(0.0),
                disp.and_then(|r| r.f32("skillTier")).unwrap_or(0.0),
            )
            .unwrap();
        }
    }
    std::fs::write(format!("{dir}/skills.tsv"), s).unwrap();
    // Skills that qualify a dual-wield pairing (and every learnable skill's class / flags of interest).
    let mut s = String::new();
    let mut names: Vec<&str> = db
        .names()
        .filter(|n| n.starts_with("records/skills/playerclass"))
        .collect();
    names.sort_unstable();
    for n in names {
        let r = db.get(n).unwrap();
        let fl: Vec<&str> = [
            "dualWieldOnly",
            "dualRangedOnly",
            "dualRangedOrRanged2hOnly",
            "dualRangedOrAllRangedOnly",
            "shieldNoRanged",
        ]
        .into_iter()
        .filter(|k| r.bool(k))
        .collect();
        writeln!(
            s,
            "{n}\t{}\t{}\t{}",
            r.class,
            fl.join(","),
            r.f32("skillMaxLevel").unwrap_or(0.0)
        )
        .unwrap();
    }
    std::fs::write(format!("{dir}/skillflags.tsv"), s).unwrap();
    // Sheet labels.
    let mut s = String::new();
    for t in [2, 3] {
        let m = db
            .get(&format!(
                "records/ui/character/characterinfotab{t}/charinfo_mastertable_tab{t}.dbr"
            ))
            .unwrap();
        for (k, v) in m.fields.iter() {
            if let Some(gd_formats::arz::RawValue::Str(tg)) = v.first()
                && tg.starts_with("tag")
            {
                writeln!(s, "{k}\t{tg}\t{}", tags.get(tg).unwrap_or("")).unwrap();
            }
        }
    }
    std::fs::write(format!("{dir}/labels.tsv"), s).unwrap();
    // Devotions.
    let dev = gd_sim::devotion::Devotions::load(db);
    let mut s = String::new();
    for (i, c) in dev.list.iter().enumerate() {
        for st in &c.stars {
            writeln!(
                s,
                "{i}\t{}\t{:?}\t{:?}\t{}\t{}",
                tags.get(&c.name_tag).unwrap_or(""),
                c.required,
                c.given,
                st.skill.as_str(),
                db.get(st.skill.as_str()).map_or("-", |r| r.class.as_str()),
            )
            .unwrap();
        }
    }
    std::fs::write(format!("{dir}/devotions.tsv"), s).unwrap();
}

/// `GD_PARITY_CASES=<cases.tsv>` (the `CASE`..`EXACT` lines `re/harness/expected.py` writes from real-game readings):
/// rewrites `real_parity.tsv`, the real game's values `real_parity` checks. Cases that our computation does not yet
/// reproduce over the install are listed (the test then fails on them until the rules are fixed).
#[test]
#[ignore = "tool: rewrites the real-game parity values (docs/parity.md)"]
fn expected() {
    use super::real_parity::{mismatches, parse};
    let cases_path = std::env::var("GD_PARITY_CASES").expect("GD_PARITY_CASES=<cases.tsv>");
    let cases_text = std::fs::read_to_string(cases_path).unwrap();
    let cases = parse(&cases_text);
    assert!(!cases.is_empty(), "no CASE lines in GD_PARITY_CASES");
    let mut s = String::from(
        "# Real-game parity values (docs/parity.md): written by `real_saves::expected`, do not edit by hand.\n",
    );
    for l in cases_text.lines().filter(|l| !l.starts_with('#')) {
        writeln!(s, "{l}").unwrap();
    }
    let out = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/game/real_parity.tsv");
    std::fs::write(out, s).unwrap();
    println!("wrote {out}: {} cases", cases.len());
    if let Some(data) = data() {
        for c in &cases {
            for m in mismatches(&data, c) {
                println!("not reproduced yet: {}: {m}", c.id);
            }
        }
    }
}
