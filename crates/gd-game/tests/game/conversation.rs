//! Conversation window: talking opens it, answers advance it, walking away or `Close` ends it.
use gd_game::conversation::{Conversation, ConversationRequest};
use gd_game::prelude::*;
use gd_game::testing::TestGame;
use gd_game_core::story::{StoryActor, StoryRuntime};
use gd_story::story::state::{Coords, ObjClass, WorldObject};

const NPC: u32 = 900_100;

fn setup() -> Option<(TestGame, Entity)> {
    let mut g = TestGame::new_character("Tester", false, false)?;
    g.flat_ground(Vec3::ZERO, 24.0);
    g.spawn_player();
    g.steps(2);
    g.with_story(|rt| {
        let story = &mut rt.story;
        let conv = (0..story.dialogs.len() as u32)
            .find(|&c| story.has_speech(c))
            .expect("some conversation has something to say for a new character");
        story.entities.insert(
            NPC,
            ObjClass::Npc,
            Coords {
                origin: [2.0, 0.0, 0.0],
                axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            },
            true,
            WorldObject {
                record: gd_formats::sym::Sym::new(
                    "records/creatures/npcs/merchants/merchanta01.dbr",
                ),
                locked: false,
                open: false,
                broken: false,
                conversation: Some(conv),
                available_for_conversation: true,
                scripted: false,
            },
        );
    });
    let npc = g
        .app
        .world_mut()
        .spawn((Transform::from_xyz(2.0, 0.0, 0.0), StoryActor(NPC)))
        .id();
    g.step();
    Some((g, npc))
}

fn view(g: &TestGame) -> Option<gd_story::story::DialogView> {
    g.app.world().resource::<Conversation>().view.clone()
}

#[test]
fn talking_opens_and_walking_away_or_close_ends_it() {
    let Some((mut g, npc)) = setup() else { return };
    g.app
        .world_mut()
        .write_message(ConversationRequest::Talk(NPC));
    g.step();
    let v = view(&g).expect("the conversation opens");
    assert_eq!(v.npc, NPC);
    // The name line's faction icon: the merchant's `faction_survivors.dbr`.
    let icon = |g: &TestGame| {
        g.app
            .world()
            .resource::<Conversation>()
            .faction_icon
            .clone()
    };
    assert_eq!(
        icon(&g).as_deref(),
        Some("ui/character/faction_survivors.tex")
    );
    assert!(
        !v.responses.is_empty() || !v.on_last_page(),
        "something to click"
    );
    // 4 m away: still within the default `uiCloseDistance` (5 m).
    g.app
        .world_mut()
        .get_mut::<Transform>(npc)
        .unwrap()
        .translation
        .x = 4.0;
    g.step();
    assert!(view(&g).is_some(), "open within the close distance");
    g.app
        .world_mut()
        .get_mut::<Transform>(npc)
        .unwrap()
        .translation
        .x = 6.0;
    g.step();
    assert!(view(&g).is_none(), "walking away closes the window");
    assert_eq!(icon(&g), None, "no icon once closed");
    g.app
        .world_mut()
        .get_mut::<Transform>(npc)
        .unwrap()
        .translation
        .x = 2.0;
    // `Npc::Converse`'s 1 s talk cooldown has to pass first.
    g.with_story(|rt| rt.story.game.time_ms += 1000);
    g.app
        .world_mut()
        .write_message(ConversationRequest::Talk(NPC));
    g.step();
    assert!(view(&g).is_some());
    g.app.world_mut().write_message(ConversationRequest::Close);
    g.step();
    assert!(view(&g).is_none());
    let rt = g.app.world().non_send::<StoryRuntime>();
    assert!(
        rt.story.dialogs.session.is_none(),
        "the story's session ended"
    );
}
