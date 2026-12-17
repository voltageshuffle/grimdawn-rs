//! Data test: every quest/conversation of base+gdx1-3 loads, the game's Lua
//! scripts run, and a new character plays the first steps of the main quest
//! ("Waking to Misery") the way the game wires it: spawn trigger → jailor
//! conversation → Bourbon (spawned by a ScriptEntity's Lua) → Burial Cave
//! token → Reanimator kill. Needs the install ([`gd_sim::testdata`]).
use anvil_platform::format;
use anvil_platform::string::String;
use anvil_platform::vec::Vec;
use gd_formats::sym::Sym;
use gd_formats::vfs::{Database, Vfs};
use gd_story::story::lua::{DataEnv, ScriptEnv, ScriptHost};
use gd_story::story::quest::STATE_COMPLETE;
use gd_story::story::{Coords, Effect, Player, Story};

const WAKING: &str = "quests/mq_wakingtomisery.qst";
const T_INTRO: u32 = 0xb037_1500;
const T_CAVE: u32 = 0x92a0_c700;
const T_REANIMATOR: u32 = 0xa497_f000;
const T_RETURN: u32 = 0x3f73_dec0;

fn footprint(db: &Database, vfs: &Vfs, record: &str) -> Option<gd_formats::inventory::Footprint> {
    use gd_formats::inventory::{Footprint, bitmap_footprint};
    let item = gd_formats::save::item::Item {
        base_name: record.into(),
        ..Default::default()
    };
    let r = gd_sim::items::resolve::resolve(db, &item)?;
    Some(bitmap_footprint(vfs, r.bitmap).unwrap_or(Footprint { w: 1, h: 1 }))
}

/// The install's story data as the script host sees it.
fn env() -> Option<DataEnv> {
    Some(DataEnv::new(
        gd_sim::testdata::vfs()?,
        gd_sim::testdata::db()?,
        &gd_formats::text::NO_TAGS,
        "en",
        footprint,
    ))
}

fn task_state(story: &Story, uid: u32) -> u32 {
    let qi = story.quests.defs.by_path(WAKING).unwrap();
    let ti = story.quests.task_index(qi, uid).unwrap();
    story.quests.task_state(qi, ti)
}

/// Talks to `npc`, always taking the first Accept, else the first response,
/// until the conversation ends. Returns the speech texts seen.
fn converse(host: &ScriptHost, story: &mut Story, npc: u32) -> Vec<String> {
    let mut seen = Vec::new();
    let mut view = host.talk(story, npc);
    for _ in 0..20 {
        let Some(v) = view else { break };
        seen.push(v.text.clone());
        let pick = v
            .responses
            .iter()
            .find(|r| r.2 == "tagAccept")
            .or(v.responses.first());
        let Some(&(idx, ..)) = pick else { break };
        view = host.choose(story, idx);
    }
    seen
}

#[test_case]
fn opening_of_the_main_quest() {
    let Some(env) = env() else { return };
    let defs = env.quest_defs();
    let dialogs = env.dialogs();
    anvil_platform::eprintln!(
        defs.list.len(),
        " quests, ",
        dialogs.len(),
        " conversations"
    );
    assert!(defs.list.len() >= 400 && dialogs.len() >= 550);

    let mut player = Player::new_character(1, "RefBot");
    // Devil's Crossing spawn point (world001.map chunk 0x10).
    player.position = [59.175232, 7.7474318, 97.206215];
    let mut story = Story::new(defs, dialogs, player);
    let host = ScriptHost::new(&mut story, ScriptEnv::Data(env))
        .ok()
        .unwrap();
    let log = story.take_log();
    let failures: Vec<_> = log
        .iter()
        .filter(|l| l.contains("Failed to load") || l.contains("Lua error"))
        .collect();
    assert!(failures.is_empty());
    // main.lua defines the quest tables.
    assert!(host.has_function("gd.quests.devilsCrossing.johnBourbon.introOnAddToWorld"));
    assert!(host.has_function("QuestEventDispatch"));

    // Level objects around the spawn (positions from Region0A001.lvl).
    host.add_object(
        &mut story,
        100,
        Sym::new("records/creatures/npcs/flavornpcs/devilscrossing/jailor01.dbr"),
        Coords::at([58.46, 7.97, 92.23]),
    );
    host.add_object(
        &mut story,
        101,
        Sym::new("records/triggervolumes/devilscrossing_spawnarea.dbr"),
        Coords::at([58.67, 7.75, 97.21]),
    );
    host.add_object(
        &mut story,
        102,
        Sym::new("records/storyelements/scriptentity/dc_bourbonintro.dbr"),
        Coords::at([81.78, 7.87, 44.32]),
    );

    // Bourbon's ScriptEntity swapped in the Bourbon NPC through Lua.
    let effects = story.take_effects();
    let bourbon = effects
        .iter()
        .find_map(|e| match e {
            Effect::Spawn { id, record, .. } if record.contains("npc_johnbourbon_01") => Some(*id),
            _ => None,
        })
        .expect("Bourbon spawned by introOnAddToWorld");
    // The host would now register the spawned NPC with its record data.
    let coords = story.entities.get(bourbon).unwrap().coords();
    host.add_object(
        &mut story,
        bourbon,
        Sym::new("records/creatures/npcs/questnpcs/npc_johnbourbon_01.dbr"),
        coords,
    );

    // Spawn area trigger: the salt necklace for a level-1 character on Normal.
    for _ in 0..5 {
        host.update(&mut story, 100);
    }
    assert!(story.player.tokens.contains("SALT_NECKLACE"));
    assert!(
        story
            .player
            .item_count("records/items/gearaccessories/necklaces/a00_necklace.dbr")
            == 1
    );

    // Jailor: "Still drawing breath..." → accept → Intro task.
    let seen = converse(&host, &mut story, 100);
    anvil_platform::eprintln!("jailor: ", anvil_platform::fmt::Join(&seen, " | "));
    assert!(seen[0].starts_with("Still drawing breath"));
    assert!(task_state(&story, T_INTRO) == 2);
    let journal = story.quests.journal();
    anvil_platform::eprintln!("journal: ", journal.len(), " quests");
    assert!(journal.iter().any(|j| {
        j.quest == "Waking to Misery"
            && j.objectives
                .iter()
                .any(|(o, _)| o == "Speak to Captain John Bourbon at Devil's Crossing")
    }));

    // Bourbon: completes Intro, starts "Find The Burial Cave".
    let seen = converse(&host, &mut story, bourbon);
    anvil_platform::eprintln!("bourbon: ", anvil_platform::fmt::Join(&seen, " | "));
    assert!(task_state(&story, T_INTRO) == STATE_COMPLETE);
    assert!(task_state(&story, T_CAVE) == 2);

    // Entering the cave grants the token; the 500 ms quest update completes the task.
    story.give_token("WM_BURIAL_CAVE_FOUND");
    host.update(&mut story, 600);
    assert!(task_state(&story, T_CAVE) == STATE_COMPLETE);
    assert!(task_state(&story, T_REANIMATOR) == 2);
    let effects = story.take_effects();
    assert!(effects.contains(&Effect::CinematicText(
        "tagNotification_WightmireBurialCaveFound".into()
    )));

    // Kill Kyzogg the Reanimator.
    host.add_object(
        &mut story,
        200,
        Sym::new("records/creatures/enemies/boss&quest/reanimator.dbr"),
        Coords::at([0.0; 3]),
    );
    host.on_kill(&mut story, 200);
    host.update(&mut story, 600);
    assert!(task_state(&story, T_REANIMATOR) == STATE_COMPLETE);
    assert!(task_state(&story, T_RETURN) == 2);

    let log = story.take_log();
    let errors: Vec<_> = log
        .iter()
        .filter(|l| l.contains("Lua error") || l.contains("does not exist"))
        .collect();
    assert!(errors.is_empty());
    anvil_platform::eprintln!("log: ", anvil_platform::fmt::Join(&log, "\n"));
}

#[test_case]
fn quest_save_round_trip() {
    let Some(env) = env() else { return };
    let defs = env.quest_defs();
    let mut a = Story::new(
        env.quest_defs(),
        env.dialogs(),
        Player::new_character(1, "RefBot"),
    );
    let qi = defs.by_path(WAKING).unwrap();
    a.give_token("TEST_TOKEN");
    a.begin_task(qi, T_INTRO, false);
    a.complete_task(qi, T_INTRO);
    a.begin_task(qi, T_REANIMATOR, false);
    a.on_kill(&gd_story::story::Kill::record_only(Sym::new(
        "records/creatures/enemies/boss&quest/reanimator.dbr",
    )));
    let saved = a.save_quests(0, None);
    let bytes = saved.encode().ok().unwrap();
    let parsed = gd_formats::save::gdd::Quests::parse(&bytes).ok().unwrap();
    assert!(parsed == saved);
    let mut b = Story::new(
        env.quest_defs(),
        env.dialogs(),
        Player::new_character(1, "RefBot"),
    );
    b.load_quests(&parsed, 0);
    // Saved per task: state, the two flags and the counters (objective
    // satisfaction is re-evaluated by the game, not saved).
    let view = |s: &Story| -> Vec<_> {
        s.quests
            .rt
            .iter()
            .flat_map(|q| {
                q.tasks.iter().map(|t| {
                    (
                        t.state,
                        t.finished,
                        t.rewarded,
                        t.objectives
                            .iter()
                            .map(|o| o.counters.clone())
                            .collect::<Vec<_>>(),
                    )
                })
            })
            .collect()
    };
    assert!(view(&a) == view(&b));
    assert!(a.player.tokens == b.player.tokens);
    assert!(b.quests.active.len() == 1);

    // Saving with the loaded file as template is byte-identical.
    assert!(b.save_quests(0, Some(&parsed)).encode().ok().unwrap() == bytes);
}

#[test_case]
fn every_script_compiles() {
    let Some(dir) = gd_sim::testdata::game() else {
        return;
    };
    let mut total = 0;
    let mut bad = Vec::new();
    for layer in gd_formats::vfs::LAYERS {
        let p = anvil_platform::path::join(&anvil_platform::path::join(&dir, layer), "resources/");
        // gdx3 (GOG) names its archives in lower case.
        let Ok(arc) = gd_formats::arc::Archive::open(&format!(p, "Scripts.arc"))
            .or_else(|_| gd_formats::arc::Archive::open(&format!(p, "scripts.arc")))
        else {
            continue;
        };
        let mut lua = gd_story::vm::Lua::new().ok().unwrap();
        for e in &arc.entries {
            if !e.name.ends_with(".lua") {
                continue;
            }
            total += 1;
            let src = arc.read(e).ok().unwrap();
            if let Err(err) = lua.load(&src).set_name(e.name).into_function() {
                bad.push(format!(layer, "/", e.name, ": ", err));
            }
        }
    }
    anvil_platform::eprintln!(total, " scripts");
    assert!(total >= 280);
    assert!(bad.is_empty());
}
