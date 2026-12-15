use crate::prelude::*;
use core::hash::{Hash, Hasher};
use gd_game_core::story::StoryRuntime;
use gd_story::story::quest::{STATE_COMPLETE, STATE_IN_PROGRESS};
use gd_ui::quests::{QuestEntry, QuestView, TaskView, event_text, plain};
use gd_ui_kit::text::FontCache;

/// Builds [`QuestView`] from the story's quest log, in the repository's
/// order (the world map's quest list hashed as the engine does).
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
pub fn collect(
    mut fresh: gd_game_core::session::NewSession,
    rt: Option<NonSend<StoryRuntime>>,
    fonts: Res<FontCache>,
    world: Option<Res<gd_game_core::save::MapLayout>>,
    (inv, stash): (
        Option<Res<gd_game_core::inventory::Inventory>>,
        Option<Res<gd_game_core::stash::Stash>>,
    ),
    mut order: Local<Vec<usize>>,
    mut seen: Local<Option<u64>>,
    mut inputs: Local<
        Option<(
            u64,
            u64,
            Option<anvil_ecs::change_detection::Tick>,
            usize,
            u64,
        )>,
    >,
    mut view: ResMut<QuestView>,
) {
    if fresh.begun() {
        *order = Default::default();
        *seen = Default::default();
        *inputs = Default::default();
    }
    let Some(rt) = rt else { return };
    let story = &rt.story;
    let log = &story.quests;
    if order.len() != log.defs.list.len() {
        let Some(world) = world else { return };
        *order = log.defs.repository_order(&world.0.quests);
    }
    let key = (
        log.revision,
        inv.as_ref().map_or(0, |i| i.version),
        stash.as_ref().map(|s| s.last_changed()),
        story.difficulty(),
        fonts.generation,
    );
    if *inputs == Some(key) {
        return;
    }
    *inputs = Some(key);
    let d = story.difficulty();
    let mut h = anvil_platform::collections::hasher();
    (d, fonts.generation).hash(&mut h);
    for &qi in order.iter() {
        let tasks = &log.rt[qi].tasks;
        let shown = tasks
            .iter()
            .any(|t| t.state == STATE_IN_PROGRESS || t.state == STATE_COMPLETE);
        for (ti, t) in tasks.iter().enumerate() {
            (t.state, t.finished[d]).hash(&mut h);
            for (oi, o) in t.objectives.iter().enumerate() {
                o.satisfied.hash(&mut h);
                if shown {
                    story.objective_progress(qi, ti, oi).hash(&mut h);
                }
            }
        }
    }
    let fp = h.finish();
    if *seen == Some(fp) {
        return;
    }
    *seen = Some(fp);
    let mut quests = Vec::new();
    for &qi in order.iter() {
        let def = &log.defs.list[qi];
        let rts = &log.rt[qi].tasks;
        if !rts
            .iter()
            .any(|t| t.state == STATE_IN_PROGRESS || t.state == STATE_COMPLETE)
        {
            continue;
        }
        let q = &def.quest;
        let tasks = q
            .tasks
            .iter()
            .zip(rts)
            .enumerate()
            .map(|(ti, (t, r))| {
                // A reward event with text lists that text; one without lists the items it gives.
                let (mut rewards, mut reward_items) = (Vec::new(), Vec::new());
                for e in &t.rewards {
                    let text = event_text(&fonts, plain(q.texts.get(e.text)), &e.actions);
                    if text.is_empty() {
                        reward_items.extend(e.actions.iter().filter_map(|a| match a {
                            gd_formats::qst::Action::GiveItem { item, count } if *count > 0 => {
                                Some(item.clone())
                            }
                            _ => None,
                        }));
                    } else {
                        rewards.push(text);
                    }
                }
                TaskView {
                    name: plain(q.texts.get(t.name_text)),
                    description: plain(q.texts.get(t.desc_text)),
                    state: r.state,
                    finished: r.finished[d],
                    objectives: t
                        .objectives
                        .iter()
                        .zip(&r.objectives)
                        .enumerate()
                        .map(|(oi, (o, ort))| {
                            (
                                gd_game_core::story::objective_text(
                                    fonts.tags,
                                    story,
                                    q.texts.get(o.text).to_owned(),
                                    (qi, ti, oi),
                                    o,
                                ),
                                ort.satisfied == 1,
                            )
                        })
                        .filter(|(t, _)| !t.is_empty())
                        .collect(),
                    rewards,
                    reward_items,
                }
            })
            .collect();
        quests.push(QuestEntry {
            id: q.id,
            name: plain(q.name()),
            group: plain(q.group()),
            main: q.flags & 1 != 0,
            tasks,
        });
    }
    if view.quests != quests {
        view.quests = quests;
    }
}
