//! Character sheet parity with the real game, pinned on its values (docs/parity.md).
//!
//! `real_parity.tsv` holds each case's character (level, difficulty, attributes, worn items, skills) and the sheet
//! values the real game showed for it (read from the running game by the `re/harness` hook). The test builds the
//! character over the install's data and runs the production pipeline (`Loadout::profile_with`,
//! `sheet_dps::calculate`, `sheet::numbers_and_rollovers`). Text rows must equal the game's text; the exact values
//! (attributes, life, energy, OA, DA, from the game's own getters) must match within float noise. Rows that depend
//! on attack animation timing (DPS, attacks per second) are not covered here. `real_saves::expected` rewrites the
//! file from new real-game readings.
use anvil_platform::borrow::ToOwned;
use anvil_platform::collections::SortedMap;
use anvil_platform::format;
use anvil_platform::slice::SliceExt;
use anvil_platform::string::StrExt as _;
use anvil_platform::string::String;
use anvil_platform::string::ToString;
use anvil_platform::vec;
use anvil_platform::vec::Vec;
use gd_formats::save::gdc::EQUIP_SLOT_NAMES;
use gd_formats::save::item::Item;
use gd_formats::sym::Sym;
use gd_game::sheet_dps::{Inputs, SheetDps, calculate};
use gd_game::testing::data;
use gd_game_core::casting::{Caster, SLOT_LEFT, SLOTS, default_attack};
use gd_game_core::data::GameData;
use gd_game_core::player::{Loadout, player_record, split_bio};
use gd_sim::actor::{Profile, Rules};
use gd_sim::equip::{HandState, WeaponType};
use gd_sim::skills::SkillBook;

pub(crate) const EXPECTED: &str = include_str!("real_parity.tsv");

/// One real-game reading: the character and what the game showed.
#[derive(Default, Clone)]
pub(crate) struct Case {
    pub id: String,
    pub level: i32,
    pub difficulty: usize,
    pub attrs: [f32; 3],
    /// Slot, base, prefix, suffix, component, augment, component bonus, seed (`-` for none).
    pub items: Vec<[String; 8]>,
    pub skills: Vec<(String, u32)>,
    /// Sheet row (our field) and the game's text without spaces.
    pub expect: Vec<(String, String)>,
    /// `physique`, `cunning`, `spirit`, `life`, `energy`, `oa`, `da`.
    pub exact: Vec<(String, f32)>,
}

/// The cases of a `real_parity.tsv`-format text.
pub(crate) fn parse(text: &str) -> Vec<Case> {
    let mut cases: Vec<Case> = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "CASE" => cases.push(Case {
                id: f[1].into(),
                level: f[2].parse_as().unwrap(),
                difficulty: f[3].parse_as().unwrap(),
                attrs: [
                    f[4].parse_as().unwrap(),
                    f[5].parse_as().unwrap(),
                    f[6].parse_as().unwrap(),
                ],
                ..Default::default()
            }),
            "ITEM" => cases
                .last_mut()
                .unwrap()
                .items
                .push(core::array::from_fn(|i| f[1 + i].to_owned())),
            "SKILL" => cases
                .last_mut()
                .unwrap()
                .skills
                .push((f[1].into(), f[2].parse_as().unwrap())),
            "EXPECT" => cases
                .last_mut()
                .unwrap()
                .expect
                .push((f[1].into(), f[2].into())),
            "EXACT" => cases
                .last_mut()
                .unwrap()
                .exact
                .push((f[1].into(), f[2].parse_as().unwrap())),
            _ => {}
        }
    }
    cases
}

fn dash(s: &str) -> gd_formats::name::Name {
    if s == "-" {
        gd_formats::name::Name::EMPTY
    } else {
        s.into()
    }
}

pub(crate) fn norm(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Every sheet row the parity tools read for a character: `numbers_and_rollovers`, the skill augment rows, the
/// weapon attack's average hit and the item-level rows. `real_parity` and `real_saves::generate` both build their
/// rows here.
pub(crate) fn sheet_rows(
    data: &GameData,
    rules: &Rules,
    profile: &Profile,
    dps: &SheetDps,
    items: &[Item],
) -> SortedMap<String, String> {
    let db = &data.db;
    let (mut rows, _) = gd_sim::sheet::numbers_and_rollovers(
        profile,
        rules,
        dps.number(),
        dps.attacks_per_second,
        &gd_sim::sheet::Reductions::default().resistance,
        &gd_sim::sheet::LastFoes::default(),
        dps.weapon_hands,
    );
    let (all, ms) = gd_sim::skills::sheet_augments(db, data.skill_trees(), items);
    rows.extend(gd_sim::sheet::augment_rows(all, ms));
    let (lo, hi) = dps.weapon_hit;
    rows.insert(
        gd_sim::sheet::Row::ListAvgDmg,
        gd_sim::sheet::dash(lo, hi, ""),
    );
    let item_levels = items
        .iter()
        .map(|i| {
            db.get(&i.base_name)
                .and_then(|r| r.f32("itemLevel"))
                .unwrap_or(0.0)
        })
        .collect();
    rows.extend(gd_sim::sheet::stat_rows(&gd_sim::sheet::SheetStats {
        item_levels,
        ..Default::default()
    }));
    rows.into_iter()
        .map(|(r, v)| (r.name().to_string(), v))
        .collect()
}

/// The case's sheet rows and exact values over `data`, through the production pipeline: the character as the
/// game loads it from a save (`split_bio`, the save's skill book, `equipped_items` order), the profile, the
/// weapon attack's hands and the sheet rows.
pub(crate) fn compute(
    data: &GameData,
    c: &Case,
) -> Option<(SortedMap<String, String>, SortedMap<String, f32>)> {
    let db = &data.db;
    let rules = Rules::load(db).ok()?.with_difficulty(c.difficulty);
    let (bio, allocated) = split_bio(db, &rules.levels, false, c.attrs);
    let mut book = SkillBook {
        skills: c.skills.iter().map(|(n, l)| (Sym::new(n), *l)).collect(),
        ..Default::default()
    };
    gd_sim::potions::ensure_skills(db, &mut book);
    let book = book.finish();
    let rank = |slot: &str| match slot {
        "weapon1" => 100,
        "weapon2" => 101,
        s => EQUIP_SLOT_NAMES.iter().position(|n| *n == s).unwrap(),
    };
    let mut eq = c.items.clone();
    eq.sort_by_key(|e| rank(&e[0]));
    let items: Vec<Item> = eq
        .iter()
        .map(|[_, base, pre, suf, comp, aug, bonus, seed]| Item {
            base_name: base.as_str().into(),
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
            seed: seed.parse_as().unwrap(),
            stack_count: 1,
            ..Default::default()
        })
        .collect();
    let wtype = |hand: usize| {
        eq.iter()
            .find(|e| rank(&e[0]) == 100 + hand)
            .and_then(|e| db.get(&e[1]))
            .and_then(|r| WeaponType::from_class(r.class))
    };
    let mut lo = Loadout {
        female: false,
        items: Vec::new(),
        item_granted: Vec::new(),
        bio: Some(bio),
        allocated,
        skills: book,
        buffs: Default::default(),
        granted: Vec::new(),
        form: None,
        item_skill_cache: Vec::new(),
        worn_item_skills: Vec::new(),
    };
    lo.set_items(db, items);
    let trees = data.skill_trees();
    let profile = lo.profile_with(data, &rules, c.level, None, None, &[], None)?;
    let effective = lo.effective_skills(db, trees);
    let links =
        gd_game_actors::weapon_pool::build_links(data, trees, &lo, &lo.items, (wtype(0), wtype(1)));
    let mut slots: [Option<Sym>; SLOTS] = [None; SLOTS];
    slots[SLOT_LEFT] = Some(default_attack());
    let caster = Caster {
        slots,
        energy: f32::MAX,
        drain: 0.0,
        untainted: true,
        cooldowns: Default::default(),
        stored_cooldowns: Vec::new(),
        sets: Default::default(),
        set: 0,
        shown: 0,
    };
    let record = player_record(false);
    // Animations only time the attack (DPS, attacks per second): not compared.
    let anims = gd_game_core::character::anim_set_for(data, db.get(record)?, HandState::Unarmed);
    let dps = calculate(&Inputs {
        data,
        rules: &rules,
        profile: &profile,
        loadout: &lo,
        effective: &effective,
        caster: &caster,
        links: Some(&links),
        record,
        anims,
    });
    let rows = sheet_rows(data, &rules, &profile, &dps, &lo.items);
    let s = &profile.sheet;
    let exact = SortedMap::from([
        ("physique".into(), s.physique),
        ("cunning".into(), s.cunning),
        ("spirit".into(), s.spirit),
        ("life".into(), s.life),
        ("energy".into(), s.energy),
        ("oa".into(), s.offensive_ability),
        ("da".into(), s.defensive_ability),
    ]);
    Some((rows, exact))
}

/// `c`'s values over `data` that differ from the game's (empty: the case holds).
pub(crate) fn mismatches(data: &GameData, c: &Case) -> Vec<String> {
    let Some((rows, exact)) = compute(data, c) else {
        return vec!["no profile".into()];
    };
    let mut bad = Vec::new();
    for (k, game) in &c.expect {
        let ours = rows.get(k).map(|s| norm(s)).unwrap_or_default();
        if ours != *game {
            bad.push(format!(k, ": ours `", ours, "`, game `", game, "`"));
        }
    }
    for (k, game) in &c.exact {
        let ours = exact.get(k).copied().unwrap_or(f32::NAN);
        // Float noise only (operation order, FMA): the game's value to about 6 significant digits.
        if ours.is_nan() || (ours - game).abs() > game.abs() * 1e-5 + 1e-3 {
            bad.push(format!(k, ": ours ", ours, ", game ", game));
        }
    }
    bad
}

#[test_case]
fn sheet_matches_the_real_game() {
    let Some(data) = data() else { return };
    let cases = parse(EXPECTED);
    assert!(!cases.is_empty());
    let mut report = String::new();
    for c in &cases {
        for m in mismatches(&data, c) {
            report += &format!(c.id, ": ", m, "\n");
        }
    }
    assert!(report.is_empty());
}
