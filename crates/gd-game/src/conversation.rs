//! Conversations with NPCs: the open conversation ([`Conversation`]) and the player's
//! [`ConversationRequest`]s. The story runtime decides what is said.
//!
//! * Talk range (`ControllerPlayerState::DefaultRequestNpcAction`): clicking an NPC talks at once when
//!   `Character::NearTarget(npc, 3.0)` holds ([`in_talk_range`], 3D); otherwise the player walks to it and
//!   talks when the path ends, whatever the distance then. `Npc::Converse` opens the window only when the
//!   conversation has an available speech.
//! * Closing (`ConversationWindow::Update`): when the NPC or the player is gone, or their 3D distance
//!   exceeds [`close_distance`], or after 150 s without input (PORT: not checked). The close slot (Esc,
//!   close button) and "End Conversation" close it without running actions.
//! * Voice-overs (`ConversationWindow::UpdateStep`): each speech shown stops the previous VO
//!   (`ConversationStep::StopVO`) and plays its own ([`DialogView::voice`]); closing stops it. Nothing waits
//!   for the voice, and a page "Continue" neither restarts nor stops it. [`Conversation::line`] numbers the
//!   speeches shown.
//! * `Npc::Converse` runs only while `Npc::IsAvailableForConversations` and then starts the NPC's 1 s talk
//!   cooldown (`Story::start_talk_cooldown`), during which it is not available.
//! * PORT: the window's 0.5 s fade in / out is not modelled.
use crate::prelude::*;
use gd_game_core::data::GameData;
use gd_game_core::player::Player;
use gd_game_core::story::{StoryActor, StoryRuntime};
use gd_story::story::DialogView;

pub struct ConversationPlugin;

impl Plugin for ConversationPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<ConversationRequest>()
            .init_default::<Conversation>()
            .add_systems(
                Update,
                run_conversations
                    .in_set(ConversationStage::Run)
                    .after(gd_game_core::story::StoryStage::Tick),
            );
    }
}

#[derive(Clone, PartialEq)]
pub enum ConversationRequest {
    /// Talk to a story NPC (object id). Ignored while a conversation is open.
    Talk(u32),
    /// Pick a response by its step index; [`DialogView::END`] is the window's own "End Conversation".
    Choose(u32),
    NextPage,
    Close,
}
anvil_ecs::messages!(ConversationRequest);

/// The open conversation. `version` changes with every change of `view`.
#[derive(Default)]
pub struct Conversation {
    pub view: Option<DialogView>,
    pub version: u64,
    /// The NPC's faction icon, taken when the window opens (`ConversationWindow::Layout`:
    /// `GetVisibleFaction`).
    pub faction_icon: Option<String>,
    /// The player's standing locks a quest step of the conversation (`Story::locked_quest_faction`, taken
    /// at `ConversationWindow::Open`; PORT: the engine also re-runs it from two window virtuals, not
    /// decompiled): the window shows the locked-quests icon instead of the faction icon.
    pub locked_quests: bool,
    /// The faction icon's tooltip, taken when the window opens (PORT: the engine builds it on hover).
    pub faction_tip: Option<crate::factions::FactionTip>,
    /// Changes with every speech shown (`PlayVO`), not with its pages.
    pub line: u64,
    /// Taken when the window opens.
    close_distance: f32,
}
anvil_ecs::resources!(Conversation);

impl Conversation {
    fn set(&mut self, view: Option<DialogView>) {
        if view.is_none() {
            self.faction_icon = None;
            self.locked_quests = false;
            self.faction_tip = None;
        }
        self.line += 1;
        self.view = view;
        self.version += 1;
    }
}

/// `NearTarget(npc, 3.0)`: the NPC is close enough to talk without walking.
pub fn in_talk_range(distance: f32, player_radius: f32, npc_radius: f32) -> bool {
    distance <= player_radius + npc_radius + 3.0
}

/// `Actor::GetUICloseDistance` of an NPC record.
pub fn close_distance(rec: Option<&gd_formats::arz::Record>) -> f32 {
    rec.and_then(|r| r.f32("uiCloseDistance"))
        .filter(|d| *d > 0.0)
        .unwrap_or(5.0)
}

/// Applies the requests, then closes the window when the player walked away or the NPC left.
#[inline(never)]
pub fn run_conversations(
    rt: Option<NonSendMut<StoryRuntime>>,
    mut requests: MessageReader<ConversationRequest>,
    mut conv: ResMut<Conversation>,
    players: Query<&Transform, With<Player>>,
    actors: Query<(&StoryActor, &Transform)>,
    data: Res<GameData>,
    factions: Option<Res<gd_game_core::factions::PlayerFactions>>,
    mut says: MessageWriter<crate::trade::NpcSay>,
    ids: Query<(Entity, &StoryActor)>,
) {
    let Some(mut rt) = rt else {
        requests.clear();
        return;
    };
    let rt = &mut *rt;
    for r in requests.read() {
        match (r, conv.view.clone()) {
            (ConversationRequest::Talk(npc), None) => {
                // `Npc::Converse` does nothing while the NPC is unavailable (its 1 s cooldown included).
                if !rt.story.npc_available(*npc) {
                    continue;
                }
                rt.story.start_talk_cooldown(*npc);
                let v = rt.host.talk(&mut rt.story, *npc);
                // `Npc::Converse` with no speech to give: the NPC's own greeting.
                if v.is_none()
                    && let Some((e, _)) = ids.iter().find(|(_, a)| a.0 == *npc)
                {
                    says.write(crate::trade::NpcSay::Greet(e));
                }
                if let Some(v) = &v {
                    info!("conversation: ", v.speaker, ": ", v.text);
                }
                let record = rt
                    .story
                    .entities
                    .get(*npc)
                    .map_or("", |o| o.record.as_str());
                conv.set(v);
                conv.close_distance = close_distance(data.db.get(record));
                conv.faction_icon = conv
                    .view
                    .as_ref()
                    .and_then(|_| crate::factions::faction_icon(data.db, record));
                let lock = crate::factions::my_faction(data.db, record)
                    .and_then(|f| rt.story.locked_quest_faction(*npc, &f));
                conv.locked_quests = conv.view.is_some() && lock.is_some();
                conv.faction_tip = conv.view.as_ref().and_then(|_| {
                    let f = factions.as_ref()?;
                    let i = crate::factions::visible_faction(data.db, record)?;
                    let gf = data.db.get(gd_rules::faction::GAME_FACTIONS)?;
                    crate::factions::faction_tip(gf, i, f.value(i), lock.map(|(_, d)| d))
                });
            }
            (ConversationRequest::NextPage, Some(mut v)) => {
                if v.next_page() {
                    conv.view = Some(v);
                    conv.version += 1;
                }
            }
            (ConversationRequest::Choose(step), Some(v))
                if v.on_last_page() && v.responses.iter().any(|r| r.0 == *step) =>
            {
                let next = rt.host.choose(&mut rt.story, *step);
                if let Some(n) = &next {
                    info!("conversation: ", n.speaker, ": ", n.text);
                }
                conv.set(next);
            }
            (ConversationRequest::Close, Some(_)) => {
                rt.host.choose(&mut rt.story, DialogView::END);
                conv.set(None);
            }
            _ => {}
        }
    }
    let Some(npc) = conv.view.as_ref().map(|v| v.npc) else {
        return;
    };
    let in_world = rt
        .story
        .entities
        .get(npc)
        .is_some_and(|o| o.in_world && o.alive);
    let near = players
        .single()
        .zip(actors.iter().find(|(a, _)| a.0 == npc))
        .is_some_and(|(p, (_, a))| p.translation.distance(a.translation) <= conv.close_distance);
    if !in_world || !near {
        debug!(
            "conversation: closed (npc in world ",
            in_world, ", near ", near, ")"
        );
        rt.host.choose(&mut rt.story, DialogView::END);
        conv.set(None);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConversationStage {
    Run,
}
anvil_ecs::system_sets!(ConversationStage { Run });
