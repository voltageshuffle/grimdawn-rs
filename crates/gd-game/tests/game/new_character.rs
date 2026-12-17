//! The main menu's character creation path: a new character (no save) plays, saves and loads back with its
//! name, sex and hardcore flag; what every save writes (one identity per character, the hardcore shared files).
use anvil_platform::format;
use anvil_platform::vec;
use gd_formats::save::gdc::{Gdc, HotSlot};
use gd_formats::save::gst::Transfer;
use gd_game::testing::TestGame;
use gd_game_core::casting::{DEFAULT_ATTACK, SLOT_LEFT};

fn read_gdc(path: &str) -> Gdc {
    Gdc::parse(
        &anvil_platform::fs::read(path)
            .ok()
            .expect("player.gdc written"),
    )
    .ok()
    .expect("parses")
}

/// A new character is written as soon as it plays (`Player::ForceSave` on creation, no request), and every
/// later save keeps its UID and seed. A new transfer stash carries the expansion flags 7.
#[test_case]
fn new_character_written_at_once_with_one_identity() {
    let Some(mut g) = TestGame::new_character("One Uid", false, false) else {
        return;
    };
    let dir = g.save_dir();
    let join = |f: &str| anvil_platform::path::join(&dir, f);
    g.spawn_player();
    g.steps(3);
    let path = join("main/_One Uid/player.gdc");
    let first = read_gdc(&path);
    g.save_now();
    let second = read_gdc(&path);
    assert!((first.uid, first.seed) == (second.uid, second.seed));
    let t = Transfer::parse(
        &anvil_platform::fs::read(&join("transfer.gst"))
            .ok()
            .unwrap(),
    )
    .ok()
    .unwrap();
    assert!(t.expansion_status == 7);
    assert!(!anvil_platform::fs::exists(&join("transfer.gsh")));
}

/// A hardcore character's account-wide files are the `.gsh` twins (`GetSharedSavePath`): it never shares a
/// transfer stash, blueprints or reagents with the softcore characters.
#[test_case]
fn hardcore_shared_files_are_separate() {
    let Some(mut g) = TestGame::new_character("Hc Shared", false, true) else {
        return;
    };
    let dir = g.save_dir();
    let join = |f: &str| anvil_platform::path::join(&dir, f);
    g.spawn_player();
    g.steps(3);
    for f in ["transfer", "formulas", "reagents"] {
        assert!(anvil_platform::fs::exists(&join(&format!(f, ".gsh"))));
        assert!(!anvil_platform::fs::exists(&join(&format!(f, ".gst"))));
    }
    assert!(!anvil_platform::fs::exists(&join("transmutes.gst")));
    let t = Transfer::parse(
        &anvil_platform::fs::read(&join("transfer.gsh"))
            .ok()
            .unwrap(),
    )
    .ok()
    .unwrap();
    assert!(t.expansion_status == 7);
}

#[test_case]
fn created_character_saves_and_loads() {
    let Some(mut g) = TestGame::new_character("Menu Test", true, true) else {
        return;
    };
    g.spawn_player();
    g.steps(3);
    let path = g.save_now();
    let saved = read_gdc(&path);
    assert!(saved.header.name == "Menu Test");
    assert!(saved.header.sex == 0);
    assert!(saved.header.hardcore != 0);
    assert!((saved.bio.level, saved.info.difficulty()) == (1, 0));
    // The game's new hotbar: the default attack on both sets' left mouse
    // slots (10, 11) and slot 26 (`Gdc::new_character`).
    let attack = |i: usize| matches!(saved.ui.bars.first().and_then(|b| b.slots.get(i)), Some(HotSlot::Skill { skill, .. }) if skill == DEFAULT_ATTACK);
    assert!(attack(SLOT_LEFT) && attack(SLOT_LEFT + 1) && attack(26));
    // It plays again from the file, as the menu's Play does.
    let again = TestGame::with_save(&path).expect("loads");
    let loaded = &again
        .app
        .world()
        .resource::<gd_game_core::session::LoadedCharacter>()
        .0;
    assert!(loaded.header.name == "Menu Test");
}

/// A new character survives an encode / parse, also after editing block 10 (the Crucible's tokens, one
/// list per difficulty).
#[test_case]
fn new_character_round_trips() {
    for (female, hardcore) in [(false, false), (true, true)] {
        let mut g = gd_game::save::new_character("Ωmega", female, hardcore, [7; 16], 12345);
        let h = &g.header;
        assert!((h.sex, h.hardcore) == (u8::from(!female), u8::from(hardcore)));
        assert!(Gdc::parse(&g.encode().ok().unwrap()).ok().unwrap() == g);
        g.tokens.lists[1] = vec!["SURVIVALMODE_X".into(), "Y".into()];
        assert!(Gdc::parse(&g.encode().ok().unwrap()).ok().unwrap() == g);
    }
}

/// A new character's stash sack is written 0×0 (as the engine writes it) and loads back as a full-size
/// first personal page; a 1×1 personal page is healed to the fixed personal size on load.
#[test_case]
fn new_character_stash_page_is_full_size() {
    use gd_game::testing::TempDir;
    use gd_game_core::stash::{STASH_H, STASH_W, Stash};
    let tmp = TempDir::new("stash_page");
    let mut gdc = gd_game::save::new_character("Stash Size", false, false, [3; 16], 99);
    assert!((gdc.stash.sacks[0].width, gdc.stash.sacks[0].height) == (0, 0));
    let path = format!(tmp.path(), "/player.gdc");
    anvil_platform::fs::write(&path, &gdc.encode().ok().unwrap())
        .ok()
        .unwrap();
    let page = |g: &TestGame| {
        let s = g.app.world().resource::<Stash>();
        (s.pages[0].width, s.pages[0].height)
    };
    // Loading the 0×0 sack gives the default page size.
    let Some(mut g) = TestGame::with_save(&path) else {
        return;
    };
    g.spawn_player();
    g.steps(2);
    assert!(page(&g) == (STASH_W, STASH_H));
    // A 1×1 personal page is healed on load.
    gdc.stash.sacks[0].width = 1;
    gdc.stash.sacks[0].height = 1;
    let bad = format!(tmp.path(), "/bad.gdc");
    anvil_platform::fs::write(&bad, &gdc.encode().ok().unwrap())
        .ok()
        .unwrap();
    let Some(mut g2) = TestGame::with_save(&bad) else {
        return;
    };
    g2.spawn_player();
    g2.steps(2);
    assert!(page(&g2) == (STASH_W, STASH_H));
}
