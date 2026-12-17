//! The story runtime's data: effect messages, story actor components, the
//! runtime resource and pure story reads. The systems are `gd_game::story`.
use crate::data::GameData;
use crate::prelude::*;
use anvil_platform::borrow::Cow;
use gd_formats::text::TagTable;
use gd_story::story::lua::ScriptHost;
use gd_story::story::{Effect, Story};

#[derive(Clone)]
pub struct StoryEffect(pub Effect);
anvil_ecs::messages!(StoryEffect);

/// A notice for the player (a text tag or text): the one way into the HUD's notification queue.
#[derive(Clone)]
pub struct Notify(pub String);
anvil_ecs::messages!(Notify);

/// `Engine::ShowCinematicText(headline, subline, type, colour, pushFront)`. Types:
/// 1 achievement, 2 new mutators / formula learned, 3 reputation, 4 devotion, 5 level up / hero killed / lore bonus,
/// 6 quest update, 7 difficulty unlocked, 8 transmute, 9 Crucible / Shattered Realm bonus and script texts,
/// 10 super boss / nemesis spawned (pushed to the front).
#[derive(Clone)]
pub struct CinematicText {
    pub head: Cow<'static, str>,
    pub sub: Cow<'static, str>,
    pub sub_args: Vec<crate::floating::TextArg>,
    pub kind: u32,
    pub front: bool,
}
anvil_ecs::messages!(CinematicText);

impl CinematicText {
    pub fn plain(head: impl Into<Cow<'static, str>>, kind: u32) -> Self {
        Self {
            head: head.into(),
            sub: Cow::Borrowed(""),
            sub_args: Vec::new(),
            kind,
            front: false,
        }
    }
}

/// The main player casts a skill record at once on himself (`ActivateSkillConfigCmd`: the Shattered
/// Realm's buff shrines).
#[derive(Clone)]
pub struct PlayerSkillCast(pub String);
anvil_ecs::messages!(PlayerSkillCast);

/// A monster spawned by a script-placed proxy (despawned with the proxy). One whose record has hooks is a
/// [`StoryActor`] too, armed by its proxy's spawn.
pub struct StoryProxyChild(pub u32);
anvil_ecs::components!(StoryProxyChild);

pub struct StoryActor(pub u32);
anvil_ecs::components!(StoryActor);

pub const PLAYER_ID: u32 = 0x3fff_ffff;

/// `!Send` (Lua VM), so a non-send resource. The host works on `story` only through the story its entry points
/// are given (`ScriptHost::update(&mut rt.story, ..)`).
pub struct StoryRuntime {
    pub story: Story,
    pub host: ScriptHost,
    /// The session's localisation tags (the host's [`DataEnv`](gd_story::story::lua::DataEnv) has them too).
    pub tags: &'static TagTable,
    pub notices: crate::notify::NotificationQueue,
}

impl StoryRuntime {
    /// `GameEngine::AddUINotification`: a text tag (localised) or plain text; empties the queue first.
    /// Systems write a [`Notify`] instead.
    pub fn notify(&mut self, tag: &str) {
        let text = self.tags.get(tag).unwrap_or(tag);
        self.notices
            .push(gd_formats::text::strip_markup(text), true);
    }
}

pub struct StorySetUp;
anvil_ecs::resources!(StorySetUp);

/// A story NPC's own `Skill_AttackRadius` cast in progress.
#[derive(Clone)]
pub struct NpcCast {
    pub skill: gd_formats::sym::Sym,
    pub level_index: usize,
}
anvil_ecs::components!(NpcCast);

impl NpcCast {
    pub fn effect(&self, data: &GameData) -> Option<Sym> {
        crate::skill_fx::listed_radius_effect(data.db.get_sym(self.skill)?, self.level_index)
    }
}

/// The level of `skill` in a character record's skill list (`SkillManager::LoadSkills`: 17 slots for an `Npc`,
/// 34 otherwise, stopping at the first empty name). None: the character lacks the skill. PORT: the level is the
/// slot's number (an equation, which no stock NPC holds, counts as 1).
pub fn owner_skill_level(data: &GameData, record: &str, skill: &str) -> Option<u32> {
    let rec = data.db.get(record)?;
    let slots = if rec.class == "Npc" { 17 } else { 34 };
    (1..=slots)
        .map_while(|i| rec.str(&text!("skillName", i)).map(|n| (i, n)))
        .find(|(_, n)| n.eq_ignore_ascii_case(skill))
        .and_then(|(i, _)| {
            let v = rec.get(&text!("skillLevel", i))?.first()?;
            Some(v.as_f32().map_or(1, |l| l.max(1.0) as u32))
        })
}

/// `Sync` (the inventory's items into the scripts' state), `Tick` (the scripts run), `Arm` (the story
/// characters get their fighting state).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum StoryStage {
    Sync,
    Tick,
    Arm,
}
anvil_ecs::system_sets!(StoryStage { Sync, Tick, Arm });

/// An objective's shown text (`{^n}` / `^n` become line breaks) with the first condition's count through that
/// condition's tag (`tagConditionHasKilled` / `tagConditionHasItem`: "{%t0} ({%d1}/{%d2})").
pub fn objective_text(
    tags: &gd_formats::text::TagTable,
    story: &Story,
    text: String,
    (qi, ti, oi): (usize, usize, usize),
    o: &gd_formats::qst::Objective,
) -> String {
    let text = text.replace("{^n}", "\n").replace("^n", "\n");
    let Some((done, need)) = story.objective_progress(qi, ti, oi) else {
        return text;
    };
    let tag = match o
        .conditions
        .as_ref()
        .and_then(|c| c.list.first())
        .map(|c| c.kind)
    {
        Some(9) => "tagConditionHasItem",
        _ => "tagConditionHasKilled",
    };
    let fmt = tags.get(tag).unwrap_or("{%t0} ({%d1}/{%d2})");
    // The loaded tag texts may have lost the braces.
    let (d, n) = (done.to_string(), need.to_string());
    fmt.replace("{%t0}", "%t0")
        .replace("{%d1}", "%d1")
        .replace("{%d2}", "%d2")
        .replace("%t0", &text)
        .replace("%d1", &d)
        .replace("%d2", &n)
}
