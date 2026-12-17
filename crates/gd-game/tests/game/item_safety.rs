//! No path loses an item: a save writes the cursor item, the window boxes' items and an empty extra bag, a load
//! keeps an item whose saved cell is taken or outside the grid, and an unreadable shared file is set aside instead
//! of written over.
use gd_formats::inventory::{Footprint, Sack};
use gd_formats::save::gdc::{Gdc, SackItem};
use gd_formats::save::item::Item;
use gd_game::prelude::*;
use gd_game::save::BoxedItems;
use gd_game::testing::TestGame;
use gd_game_core::inventory::Inventory;
use gd_game_core::stash::{STASH_H, STASH_W, Stash};

const SWORD: &str = "records/items/gearweapons/swords1h/a01_sword001.dbr";

fn item(seed: u32) -> Item {
    Item {
        base_name: SWORD.into(),
        seed,
        stack_count: 1,
        ..Default::default()
    }
}

fn game(name: &str) -> Option<TestGame> {
    let mut g = TestGame::new_character(name, false, false)?;
    g.spawn_player();
    g.steps(3);
    Some(g)
}

fn inv(g: &mut TestGame) -> Mut<'_, Inventory> {
    g.app.world_mut().resource_mut::<Inventory>()
}

/// Saves the character: where its `player.gdc` is, and what it holds.
fn save(g: &mut TestGame) -> (String, Gdc) {
    let path = g.save_now();
    let saved = Gdc::parse(
        &anvil_platform::fs::read(&path)
            .ok()
            .expect("player.gdc written"),
    )
    .ok()
    .expect("the save parses");
    (path, saved)
}

fn sack_seeds(saved: &Gdc) -> Vec<Vec<u32>> {
    let data = saved.inventory.data.as_ref().expect("inventory block");
    data.sacks
        .iter()
        .map(|s| s.items.iter().map(|i| i.item.seed).collect())
        .collect()
}

#[test_case]
fn every_save_writes_the_items_outside_the_grids() {
    let Some(mut g) = game("Loose Test") else {
        return;
    };
    // The cursor item, a window box's item and a new empty extra bag.
    {
        let mut inv = inv(&mut g);
        inv.bags = [Sack::new(12, 8, true), Sack::new(8, 8, true)]
            .into_iter()
            .collect();
        inv.held = Some(item(7));
    }
    g.app.world_mut().insert_resource(BoxedItems(vec![item(8)]));
    let (_, saved) = save(&mut g);
    assert!(sack_seeds(&saved) == [vec![7, 8], vec![]]);
    // The save takes nothing off the cursor and puts nothing into the session's bags.
    assert!(inv(&mut g).held == Some(item(7)));
    assert!(inv(&mut g).bags.iter().all(|b| b.items.is_empty()));
    // Full bags: a personal stash page takes them.
    {
        let mut inv = inv(&mut g);
        assert!(inv.bags[0].add_at(item(1), 0, 0, Footprint { w: 12, h: 8 }));
        assert!(inv.bags[1].add_at(item(2), 0, 0, Footprint { w: 8, h: 8 }));
    }
    let (_, saved) = save(&mut g);
    assert!(sack_seeds(&saved) == [vec![1], vec![2]]);
    let stashed = |saved: &Gdc| -> Vec<u32> {
        saved
            .stash
            .sacks
            .iter()
            .flat_map(|s| s.items.iter().map(|i| i.item.seed))
            .collect()
    };
    assert!(stashed(&saved) == [7, 8]);
    // Nothing has room: they are written into the main bag's sack all the same, and the load finds them a
    // cell (the items' real footprints leave room).
    {
        let mut stash = g.app.world_mut().resource_mut::<Stash>();
        let whole = Footprint {
            w: STASH_W,
            h: STASH_H,
        };
        for (i, page) in stash.pages.iter_mut().enumerate() {
            assert!(page.add_at(item(100 + i as u32), 0, 0, whole));
        }
    }
    let (path, saved) = save(&mut g);
    assert!(sack_seeds(&saved) == [vec![1, 7, 8], vec![2]]);
    assert!(stashed(&saved).iter().all(|s| *s >= 100));
    let Some(mut again) = TestGame::with_save(&path) else {
        return;
    };
    again.spawn_player();
    again.steps(3);
    let loaded = inv(&mut again);
    assert!(loaded.bags.len() == 2);
    let mut seeds: Vec<u32> = loaded
        .bags
        .iter()
        .flat_map(|b| b.items.iter().map(|p| p.item.seed))
        .collect();
    seeds.sort();
    assert!(seeds == [1, 2, 7, 8]);
    assert!(loaded.unplaced.is_empty());
}

#[test_case]
fn load_keeps_items_whose_saved_cell_is_unusable() {
    let Some(mut g) = game("Collide Test") else {
        return;
    };
    let size = inv(&mut g).info(&item(1)).expect("the sword resolves").size;
    // The main bag tiled with swords: nothing more fits.
    let mut full = Sack::new(12, 8, true);
    let mut seed = 0;
    while full.add(item(seed), size).is_some() {
        seed += 1;
    }
    let tiled = full.items.len();
    inv(&mut g).bags = core::iter::once(Sack::new(12, 8, true)).collect();
    inv(&mut g).bags[0].add_at(item(1), 0, 0, size);
    let (path, mut saved) = save(&mut g);
    // A second item on the first one's cell and one far outside the grid (an edited or damaged save).
    let sack = &mut saved.inventory.data.as_mut().unwrap().sacks[0];
    sack.items.push(SackItem {
        item: item(2),
        x: 0,
        y: 0,
    });
    sack.items.push(SackItem {
        item: item(3),
        x: u32::MAX,
        y: u32::MAX,
    });
    anvil_platform::fs::write(&path, &saved.encode().ok().unwrap())
        .ok()
        .unwrap();
    let Some(mut again) = TestGame::with_save(&path) else {
        return;
    };
    again.spawn_player();
    again.steps(3);
    {
        let loaded = inv(&mut again);
        let at = |seed: u32| {
            let p = loaded.bags[0].items.iter().find(|p| p.item.seed == seed);
            p.map(|p| (p.x, p.y))
        };
        assert!(at(1) == Some((0, 0)));
        assert!(at(2).is_some() && at(3).is_some());
        assert!(loaded.unplaced.is_empty());
    }
    // A full bag with one more item on a taken cell: kept out of the grid, and saved back.
    let sack = &mut saved.inventory.data.as_mut().unwrap().sacks[0];
    sack.items = full
        .items
        .iter()
        .map(|p| SackItem {
            item: p.item.clone(),
            x: p.x,
            y: p.y,
        })
        .collect();
    sack.items.push(SackItem {
        item: item(9000),
        x: 0,
        y: 0,
    });
    anvil_platform::fs::write(&path, &saved.encode().ok().unwrap())
        .ok()
        .unwrap();
    let Some(mut again) = TestGame::with_save(&path) else {
        return;
    };
    again.spawn_player();
    again.steps(3);
    {
        let loaded = inv(&mut again);
        assert!(loaded.bags[0].items.len() == tiled);
        let kept: Vec<u32> = loaded.unplaced.iter().map(|u| u.item.seed).collect();
        assert!(kept == [9000]);
    }
    let (_, resaved) = save(&mut again);
    let seeds = &sack_seeds(&resaved)[0];
    assert!(seeds.len() == tiled + 1);
    assert!(seeds.contains(&9000));
}

#[test_case]
fn unreadable_shared_file_is_not_replaced() {
    const FILES: [&str; 4] = [
        "transfer.gst",
        "reagents.gst",
        "formulas.gst",
        "transmutes.gst",
    ];
    const DAMAGED: &[u8] = b"damaged shared file";
    let Some(mut g) = game("Shared Test") else {
        return;
    };
    let dir = g.save_dir();
    let join = |f: &str| anvil_platform::path::join(&dir, f);
    let bak = |f: &str| join(&format!(f, ".bak"));
    // No file yet: new empty ones are written, nothing is set aside.
    save(&mut g);
    for f in FILES {
        assert!(anvil_platform::fs::exists(&join(f)));
        assert!(!anvil_platform::fs::exists(&bak(f)));
    }
    // The files are damaged, then the session's shared state loads again.
    for f in FILES {
        anvil_platform::fs::write(&join(f), DAMAGED).ok().unwrap();
    }
    g.app.world_mut().remove_resource::<Stash>();
    g.app
        .world_mut()
        .remove_resource::<gd_game::illusion::Illusions>();
    g.steps(2);
    save(&mut g);
    for f in FILES {
        assert!(anvil_platform::fs::read(&bak(f)).ok().as_deref() == Some(DAMAGED));
        assert!(anvil_platform::fs::read(&join(f)).ok().unwrap() != DAMAGED);
    }
    gd_formats::save::gst::Transfer::parse(
        &anvil_platform::fs::read(&join("transfer.gst"))
            .ok()
            .unwrap(),
    )
    .ok()
    .expect("the new transfer.gst parses");
}
