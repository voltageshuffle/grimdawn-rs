//! The lore codex (`gd_game::lore`): collected notes come from `player.gdc`
//! block 12, non-note records are dropped, and the list goes back into the save.
use gd_formats::save::gdc::Gdc;
use gd_game::lore::LoreCodex;
use gd_game::prelude::*;
use gd_game::testing::{TempDir, TestGame};

const NEW_NOTE: &str = "records/items/loreobjects/loreobject_aetherialcity_02.dbr";

#[test_case]
fn lore_codex_loads_cleans_and_saves() {
    let Some(mut new) = TestGame::new_character("Lore Keeper", false, false) else {
        return;
    };
    new.spawn_player();
    let mut src = Gdc::parse(&anvil_platform::fs::read(&new.save_now()).ok().unwrap())
        .ok()
        .unwrap();
    // Three collected notes (by record name: the name index is unordered).
    let data = new.data();
    drop(new);
    let mut notes: Vec<String> = data
        .db
        .names()
        .filter(|n| n.starts_with("records/items/loreobjects/") && *n != NEW_NOTE)
        .filter(|n| gd_game::lore::is_note(data.db, n))
        .map(str::to_owned)
        .collect();
    notes.sort_unstable();
    notes.truncate(3);
    assert!(notes.len() == 3);
    // A record that is not a note is dropped at load (`CleanLoreCodex`).
    let bogus = "records/items/lootchests/chestloottables/a01_moneygenerator.dbr".to_string();
    src.notes.notes = core::iter::once(bogus.clone()).chain(notes).collect();
    let tmp = TempDir::new("gd-lore-test");
    let edited = format!(tmp.path(), "/player.gdc");
    anvil_platform::fs::write(&edited, &src.encode().ok().unwrap())
        .ok()
        .unwrap();
    let mut g = TestGame::with_save(&edited).expect("the game is installed");
    g.flat_ground(Vec3::ZERO, 24.0);
    g.spawn_player();
    g.step();
    let codex = g.app.world().resource::<LoreCodex>().clone();
    assert!(
        !codex.notes.contains(&bogus)
            && codex
                .notes
                .iter()
                .all(|n| gd_game::lore::is_note(data.db, n))
    );
    assert!(codex.notes[..] == src.notes.notes[1..]);
    // A collected note goes back into the save.
    g.app
        .world_mut()
        .resource_mut::<LoreCodex>()
        .notes
        .push(NEW_NOTE.into());
    let written = g.save_now();
    let saved = Gdc::parse(
        &anvil_platform::fs::read(&written)
            .ok()
            .expect("player.gdc written"),
    )
    .ok()
    .unwrap();
    assert!(saved.notes.notes.len() == codex.notes.len() + 1);
    assert!(saved.notes.notes.last().map(String::as_str) == Some(NEW_NOTE));
}
