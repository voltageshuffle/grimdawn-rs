//! Headless check of saving: with nothing changed a save equals the loaded one except for the
//! potion skills every character gets (`gd_sim::potions::ensure_skills`), and two saves are
//! byte-identical.
use anvil_platform::borrow::ToOwned;
use anvil_platform::format;
use anvil_platform::slice::SliceExt;
use anvil_platform::string::String;
use anvil_platform::vec::Vec;
use gd_formats::save::gdc::Gdc;
use gd_game::testing::{TempDir, TestGame};
use gd_game_core::save::DIFFICULTY_DIRS;

/// `name` in the folder of `file`.
fn sibling(file: &str, name: &str) -> String {
    anvil_platform::path::join(anvil_platform::path::parent(file).unwrap(), name)
}

fn saved_character(tmp: &TempDir) -> Option<String> {
    let mut g = TestGame::new_character("Tester", false, false)?;
    g.spawn_player();
    let src = g.save_now();
    let mut gdc = Gdc::parse(&anvil_platform::fs::read(&src).ok().unwrap())
        .ok()
        .unwrap();
    gdc.info.money = 12_345;
    gdc.bio.experience = 77;
    let path = format!(tmp.path(), "/player.gdc");
    anvil_platform::fs::write(&path, &gdc.encode().ok().unwrap())
        .ok()
        .unwrap();
    Some(path)
}

#[test_case]
fn unchanged_character_round_trips() {
    let tmp = TempDir::new("save_round_trip");
    let Some(path) = saved_character(&tmp) else {
        return;
    };
    let Some(mut g) = TestGame::with_save(&path) else {
        return;
    };
    g.spawn_player();
    g.steps(3);
    let out = g.save_now();
    let written = anvil_platform::fs::read(&out)
        .ok()
        .expect("player.gdc written");
    // Saving again writes the same bytes.
    let again = anvil_platform::fs::read(&g.save_now()).ok().unwrap();
    assert!(written == again);
    let original = Gdc::parse(&anvil_platform::fs::read(&path).ok().unwrap())
        .ok()
        .unwrap();
    let saved = Gdc::parse(&written).ok().unwrap();
    let blank = |n: &str| n.contains("/potionmodifiers/") && n.ends_with("_blank.dbr");
    let skills = |g: &Gdc| {
        g.skills
            .skills
            .iter()
            .filter(|s| !blank(&s.name))
            .map(|s| (s.name.clone(), s.level))
            .collect::<Vec<_>>()
    };
    assert!(skills(&saved) == skills(&original));
    assert!(
        (saved.bio.level, saved.bio.experience, saved.info.money)
            == (
                original.bio.level,
                original.bio.experience,
                original.info.money
            )
    );
    assert!(saved.header.name == original.header.name);
}

/// A Crucible session saves its tokens into the `player.gdc` survival vector of the difficulty,
/// keeps the arena's `quests.gdd` token-free, and a campaign session leaves the vectors alone.
#[test_case]
fn crucible_tokens_go_to_the_character() {
    use gd_game_core::session::{Choice, LoadedCharacter};
    let tmp = TempDir::new("save_crucible_tokens");
    let Some(path) = saved_character(&tmp) else {
        return;
    };
    let Some(mut g) = TestGame::with_save(&path) else {
        return;
    };
    g.spawn_player();
    g.steps(3);
    let (d, before) = {
        let c = &g.app.world().resource::<LoadedCharacter>().0;
        (c.info.difficulty(), c.tokens.clone())
    };
    let save = |g: &mut TestGame| {
        let player = g.save_now();
        let tokens = Gdc::parse(&anvil_platform::fs::read(&player).ok().unwrap())
            .ok()
            .unwrap()
            .tokens;
        (player, tokens)
    };
    let grant = |g: &mut TestGame| {
        g.with_story(|rt| {
            rt.story.player.tokens.insert("CRUCIBLE_TEST");
        });
    };
    grant(&mut g);
    assert!(save(&mut g).1 == before);
    g.app.world_mut().resource_mut::<Choice>().survival = Some("maps/survivalworld_c.map".into());
    let (player, t) = save(&mut g);
    assert!(t.lists[d].contains(&"CRUCIBLE_TEST".to_owned()));
    for other in (0..3).filter(|i| *i != d) {
        assert!(t.lists[other] == before.lists[other]);
    }
    let q = anvil_platform::path::join(
        &anvil_platform::path::join(
            &sibling(&player, "maps_survivalworld_c.map"),
            DIFFICULTY_DIRS[d],
        ),
        "quests.gdd",
    );
    let q = gd_formats::save::gdd::Quests::parse(&anvil_platform::fs::read(&q).ok().unwrap())
        .ok()
        .unwrap();
    assert!(q.tokens.is_empty());
}

/// `map.dat`: every save writes the map path and mod beside the quests (the Crucible's arena
/// folder with `survivalmode`).
#[test_case]
fn saves_write_map_dat() {
    use gd_formats::save::map_dat::MapDat;
    let tmp = TempDir::new("save_map_dat");
    let Some(path) = saved_character(&tmp) else {
        return;
    };
    let Some(mut g) = TestGame::with_save(&path) else {
        return;
    };
    g.spawn_player();
    g.steps(3);
    let d = g
        .app
        .world()
        .resource::<gd_game_core::session::LoadedCharacter>()
        .0
        .info
        .difficulty();
    let read = |g: &mut TestGame, folder: &str| {
        let p = anvil_platform::path::join(
            &anvil_platform::path::join(&sibling(&g.save_now(), folder), DIFFICULTY_DIRS[d]),
            "map.dat",
        );
        MapDat::parse(&anvil_platform::fs::read(&p).ok().expect("map.dat written"))
            .ok()
            .unwrap()
    };
    let m = read(&mut g, "levels_world001.map");
    assert!(
        (m.version, m.map_path.as_str(), m.mod_name.as_str(), m.spawn)
            == (2, "levels/world001.map", "", None)
    );
    g.app
        .world_mut()
        .resource_mut::<gd_game_core::session::Choice>()
        .survival = Some("maps/survivalworld_c.map".into());
    let m = read(&mut g, "maps_survivalworld_c.map");
    assert!(
        (m.map_path.as_str(), m.mod_name.as_str()) == ("maps/survivalworld_c.map", "survivalmode")
    );
}

/// A `quests.gdd` / `map.fow` the load cannot read is set aside to `.bak` and never rewritten from
/// the empty runtime, even when the session's save folder is the loaded character's.
#[test_case]
fn unreadable_map_files_are_set_aside_not_overwritten() {
    use gd_game::session;
    use gd_game::testing::{SEED, headless_app};
    use gd_game_core::session::Choice;
    let Some(mut g) = TestGame::new_character("Map Guard", false, false) else {
        return;
    };
    g.spawn_player();
    g.steps(2);
    let src = g.save_now();
    let map_dir = sibling(&src, "levels_world001.map/Normal");
    let quests = anvil_platform::path::join(&map_dir, "quests.gdd");
    let fow = anvil_platform::path::join(&map_dir, "map.fow");
    // Truncate both so the load's parse fails.
    let corrupt = |p: &str| {
        let b = anvil_platform::fs::read(p).ok().expect("map file written");
        let cut = b[..b.len() / 2].to_vec();
        anvil_platform::fs::write(p, &cut).ok().unwrap();
        cut
    };
    let bad_q = corrupt(&quests);
    let bad_f = corrupt(&fow);
    let gdc = Gdc::parse(&anvil_platform::fs::read(&src).ok().unwrap())
        .ok()
        .unwrap();
    let choice = Choice {
        save: Some(src.clone()),
        name: gdc.header.name.clone(),
        female: false,
        hardcore: false,
        survival: None,
        custom: None,
    };
    let mut app = headless_app(g.data(), SEED);
    app.world_mut()
        .insert_resource(gd_game_core::session::SaveDir(g.save_dir()));
    session::begin(&mut app.world_mut().commands(), choice, Some(gdc), 0, false);
    app.world_mut().flush();
    let mut g2 = TestGame { app };
    g2.step(); // the story / fog load runs here
    g2.spawn_player();
    g2.steps(2);
    assert!(
        anvil_platform::fs::read(&anvil_platform::path::join(&map_dir, "quests.gdd.bak"))
            .ok()
            .unwrap()
            == bad_q
    );
    assert!(
        anvil_platform::fs::read(&anvil_platform::path::join(&map_dir, "map.fow.bak"))
            .ok()
            .unwrap()
            == bad_f
    );
    g2.save_now();
    gd_formats::save::gdd::Quests::parse(&anvil_platform::fs::read(&quests).ok().unwrap())
        .ok()
        .unwrap();
    gd_formats::save::fow::Fow::parse(&anvil_platform::fs::read(&fow).ok().unwrap())
        .ok()
        .unwrap();
}
