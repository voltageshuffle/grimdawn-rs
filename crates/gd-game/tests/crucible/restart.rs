//! A failed event and its restart at a checkpoint (`eventRestart`): `events/survivalevent.lua` and
//! `survival/eventcontrol.lua` on arena A's script objects.
use super::*;
use gd_story::story::Effect;
use gd_story::story::state::Survival;

#[derive(Resource, Default)]
struct Seen(Vec<Effect>);

fn collect(mut seen: ResMut<Seen>, mut ev: MessageReader<gd_game_core::story::StoryEffect>) {
    seen.0.extend(ev.read().map(|e| e.0.clone()));
}

fn lua(g: &mut TestGame, code: &str) {
    g.with_story(|rt| {
        rt.host
            .with_lua(&mut rt.story, |lua| lua.load(code).exec().expect("lua"));
    });
}

fn survival(g: &TestGame) -> Survival {
    let rt = g.app.world().non_send::<StoryRuntime>();
    rt.story.game.survival.clone()
}

/// The event NPC (`npc_event_01` / `02` / `03`), moved next to the player to talk to.
fn event_npc(g: &mut TestGame) -> (u32, String) {
    let (id, rec) = {
        let rt = g.app.world().non_send::<StoryRuntime>();
        let s = &rt.story;
        let o = s
            .entities
            .iter()
            .find(|o| o.record.as_str().contains("/npc_event_") && o.in_world && o.alive)
            .expect("an event NPC");
        (o.id, o.record.as_str().to_owned())
    };
    // A new body spawns next update and its mesh loads in the background: wait a few frames.
    for i in 0..60 {
        let world = g.app.world_mut();
        let mut moved = false;
        for (a, mut tf) in world
            .query::<(&StoryActor, &mut Transform)>()
            .iter_mut(world)
        {
            if a.0 == id {
                tf.translation = Vec3::new(3.0, 0.0, 0.0);
                moved = true;
            }
        }
        if moved {
            return (id, rec);
        }
        if i >= 2 {
            std::thread::sleep(core::time::Duration::from_millis(5));
        }
        g.step();
    }
    panic!("the event NPC {rec} has no body");
}

fn talk(g: &mut TestGame, rows: &[&str]) {
    let (npc, _) = event_npc(g);
    // `Npc::Converse`'s 1 s talk cooldown.
    g.with_story(|rt| rt.story.game.time_ms += 1000);
    g.app
        .world_mut()
        .write_message(ConversationRequest::Talk(npc));
    g.step();
    for want in rows {
        let v = g.app.world().resource::<Conversation>().view.clone();
        let v = v.expect("the conversation is open");
        let row = v
            .responses
            .iter()
            .find(|r| r.1.contains(want))
            .unwrap_or_else(|| panic!("no row {want:?} in {:?}", v.responses))
            .0;
        g.app
            .world_mut()
            .write_message(ConversationRequest::Choose(row));
        g.steps(3);
    }
}

/// Wave 51, the player dies: respawn is held while the wave runs, then the event fails (`Game.PlayersDead`):
/// failure sound, compensation chests, end NPC, score saved, timer reset, respawn with
/// `KillAllMonstersOnNextRespawn`. "Restart at Checkpoint" restarts at `floor(wave / 10) * 10 - 20` (wave 30),
/// counts one restart, brings back the start NPC and teleports the player; the next start runs tier 4 from wave 31.
#[test]
fn a_failed_event_restarts_at_the_checkpoint() {
    let Some((mut g, p, _)) = setup() else {
        return;
    };
    g.app.init_default::<Seen>().add_systems(Update, collect);
    let objs = super::arenas::arena_objects(&g, ARENA);
    g.with_story(|rt| {
        for (id, rec, c) in &objs {
            rt.host
                .add_object(&mut rt.story, *id, gd_formats::sym::Sym::new(rec), *c);
        }
    });
    g.steps(2);
    lua(&mut g, "gd.survival.eventControl.startTier05Event()");
    g.steps(2);
    let s = survival(&g);
    assert_eq!((s.wave_tier, s.difficulty_ramp), (51, 51));
    assert!(
        s.event_in_progress && !s.respawn,
        "the wave runs, respawn disabled"
    );
    assert_eq!(
        event_npc(&mut g).1,
        "records/creatures/npcs/npc_event_02.dbr"
    );
    g.app
        .world_mut()
        .entity_mut(p)
        .insert(gd_game_core::combat::Dead { timer: 4.0 });
    // Held down (`RespawnHeld`) until the event's next update (once a second).
    for _ in 0..90 {
        g.step();
        let rt = g.app.world().non_send::<StoryRuntime>();
        let s = &rt.story;
        if !s.game.survival.event_in_progress {
            break;
        }
        assert!(
            g.app.world().get::<gd_game_core::combat::Dead>(p).is_some(),
            "held dead"
        );
    }
    g.steps(3);
    let s = survival(&g);
    assert!(!s.event_in_progress, "the event failed");
    assert!(
        s.respawn && s.score_locked,
        "respawn back on, the score saved"
    );
    assert_eq!(s.timer_ms, 0);
    assert!(
        g.app.world().get::<gd_game_core::combat::Dead>(p).is_none(),
        "the player is back"
    );
    assert_eq!(
        event_npc(&mut g).1,
        "records/creatures/npcs/npc_event_03.dbr"
    );
    let seen = core::mem::take(&mut g.app.world_mut().resource_mut::<Seen>().0);
    let sound = |e: &Effect, r: &str| matches!(e, Effect::PlaySound { record, .. } if record == r);
    assert!(
        seen.iter()
            .any(|e| sound(e, "records/sounds/spak_eventfail.dbr")),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|e| matches!(e, Effect::SaveSurvivalScore(_)))
    );
    assert!(
        seen.iter().any(|e| matches!(e, Effect::KillAllMonsters)),
        "killed on the respawn"
    );

    let tribute_before = tribute(&g);
    talk(
        &mut g,
        &[
            "take on the Crucible again",
            "Restart at Checkpoint (Spend 5 Tributes)",
        ],
    );
    g.steps(3);
    let seen = core::mem::take(&mut g.app.world_mut().resource_mut::<Seen>().0);
    assert!(
        seen.iter()
            .any(|e| matches!(e, Effect::TeleportPlayer { .. })),
        "to the spawn point"
    );
    assert!(
        seen.iter().any(|e| matches!(e, Effect::SurvivalAutosave)),
        "`ResetSurvivalEvent` saves"
    );
    let s = survival(&g);
    assert_eq!(s.restarts, 1);
    assert_eq!(
        (s.wave_tier, s.difficulty_ramp),
        (30, 30),
        "restart at wave 30"
    );
    assert_eq!(tribute(&g), tribute_before - 5);
    assert_eq!(
        event_npc(&mut g).1,
        "records/creatures/npcs/npc_event_01.dbr"
    );
    lua(&mut g, "gd.survival.eventControl.startSurvivalModeEvent()");
    g.steps(2);
    let s = survival(&g);
    assert_eq!(s.wave_tier, 31, "tier 4's first wave");
}
