//! The ascendant altar as gameplay: using it, activating it with formula reagents
//! ([`AltarState::formulas`]) and the Dread spawns it enables.
//!
//! [`use_altar`] uses the interacted [`Altar`] (level object `AscendantAltar`) within the use range. It
//! needs the `ascendantToken` ([`may_use_altar`]) and opens the window ([`AltarOpen`]) only while the
//! altar is dormant (`AscendantAltar::RequestToUse`). The activation lasts the session
//! (`GameEngine::ClearAltarFormulas` runs only from `ExitPlayingMode`; `AscendantAltar::UpdateSelf` has no
//! timer).
//!
//! Which monsters read the installed formulas' paks: `Monster::ContributeGameBalance*Attributes` reads the altar's
//! Ascendant paks for a monster not flagged `Character.inEndlessDungeon` and, for one that is, the Shattered Realm
//! dungeon's `difficultyAdjustment*` pak instead. The two sets live apart in the rules
//! ([`gd_sim::actor::Rules::ascendant_paks`], [`gd_sim::actor::Rules::dungeon_paks`]) and the monster profiles are
//! built per flag ([`gd_game_core::monsters::InEndlessDungeon`]). A pet reads neither
//! (`Pet::ContributeGameBalance*` takes the pet pak alone; `Pet::UpdateSelf` still stamps the flag from its region).
//! The Dread count skips a victim flagged `inEndlessDungeon` (`GameEngine::OnCreatureDeath` runs the dungeon's kill rules
//! for it instead of the faction branch that holds the count).
use crate::prelude::*;
use gd_game_actors::combat::{MonsterAi, MonsterKilled};
use gd_game_actors::nav::Nav;
use gd_game_core::ascendant::{AltarState, Offering, formula_levels, reagent_quantity};
use gd_game_core::combat::Combatant;
use gd_game_core::player::Player;

#[derive(Default)]
pub struct DreadCount(pub u32, pub Option<Entity>);
anvil_ecs::resources!(DreadCount);

pub fn dread(
    mut profiles: ResMut<Profiles>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    mut killed: MessageReader<MonsterKilled>,
    mut count: ResMut<DreadCount>,
    rules: Res<gd_game_core::rules::CombatRules>,
    session: crate::session::Session,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    nav: Res<Nav>,
    mut assets: gd_game_actors::creature::Spawner,
    players: Query<(Entity, &Transform, &Combatant), With<Player>>,
    credit: gd_game_actors::combat::KillCredit,
    dungeon: Query<(), With<gd_game_core::monsters::InEndlessDungeon>>,
    alive: Query<(), (With<Combatant>, Without<gd_game_core::combat::Dead>)>,
) {
    let Some((player, ptf, pcb)) = players.single() else {
        killed.clear();
        return;
    };
    // `GameEngine::OnCreatureDeath`: the dread count is part of the faction branch, which a victim flagged
    // `inEndlessDungeon` never takes (the dungeon's kill rules run instead).
    let kills = killed
        .read()
        .filter(|k| credit.of(k) && !dungeon.contains(k.entity))
        .count() as u32;
    if kills == 0 || count.1.is_some_and(|e| alive.get(e).is_ok()) {
        return;
    }
    let db = assets.data.db;
    let disable = db
        .get("records/game/gameengine.dbr")
        .and_then(|r| r.str("superBossDisableToken"))
        .unwrap_or_default();
    let disabled = !disable.is_empty()
        && rt
            .as_ref()
            .is_some_and(|rt| rt.story.player.tokens.contains(disable));
    let (st, mode) = (session.ascendant(), session.mode());
    if disabled && st.super_boss_chance <= 0.0 && st.super_boss_spawn <= 0.0 {
        return;
    }
    count.0 += kills;
    let need = gd_sim::ascendant::super_boss_kills(db, st);
    #[cfg(feature = "dev")]
    let (need, forced) = (
        hooks.gameplay.dread_kills.unwrap_or(need),
        hooks.gameplay.dread_kills.is_some(),
    );
    #[cfg(not(feature = "dev"))]
    let forced = false;
    let chance = gd_sim::ascendant::super_boss_chance(db, st, mode);
    if count.0 < need || chance <= 0.0 {
        return;
    }
    let roll = gd_game_core::rng::f32() * 100.0;
    debug!(
        "ascendant: dread roll ",
        Fixed(roll, 2),
        " vs ",
        Fixed(chance, 2),
        " %"
    );
    if roll > chance && !forced {
        return;
    }
    let Some(record) = gd_sim::ascendant::super_boss_record(db, st, mode) else {
        return;
    };
    let dir = Vec3::new(
        gd_game_core::rng::f32() * 2.0 - 1.0,
        0.0,
        gd_game_core::rng::f32() * 2.0 - 1.0,
    )
    .normalize_or(Vec3::X);
    let Some(at) = [20.0, 15.0, 10.0, 5.0].iter().find_map(|d| {
        let p = ptf.translation + dir * *d;
        nav.0
            .ground((p + Vec3::Y * 2.0).to_array())
            .map(|g| Vec3::new(p.x, g, p.z))
    }) else {
        return;
    };
    let Some(rec) = db.get(&record) else { return };
    // `Character::Load` → `ExperienceLevelControl::ApplyLevel`: the record's `charLevel` equation at the
    // player level, clamped to `[minLevel, maxLevel]`.
    let level = crate::monsters::placed_char_level(db, &record, profiles[pcb.profile].level);
    // `Monster::InitialUpdate`: it appears in the player's region.
    let in_dungeon = rt.as_ref().is_some_and(|rt| {
        let s = &rt.story;
        s.player
            .region
            .is_some_and(|r| s.endless.in_dungeon(r, false))
    });
    // +Z forward (`character::facing`); `looking_to` aims −Z.
    let tf = Transform::from_translation(at).looking_to(
        at - Vec3::new(ptf.translation.x, at.y, ptf.translation.z),
        Vec3::Y,
    );
    let Some(e) = gd_game_actors::creature::spawn(&mut commands, &mut assets, tf, &record, 9500)
    else {
        return;
    };
    let Some(prof) = gd_sim::actor::monster_full(
        db,
        &rules.0,
        Sym::new(rec.name),
        level,
        gd_sim::actor::Side::Monster,
        in_dungeon,
        &[],
        &[],
    ) else {
        return;
    };
    let mut ai = MonsterAi::from_record(&assets.data, &record, at);
    ai.aggro = true;
    ai.add_anger(player, 1000.0);
    // `OnCreatureDeath`: `EnableSpawnAnimation` before `FastSpawnEntity`.
    ai.enable_spawn_animation();
    commands.entity(e).insert((
        gd_game_core::monsters::Monster {
            record: Sym::new(rec.name),
            level,
            slot: (usize::MAX, 0, 0),
        },
        profiles.combatant(prof, gd_game_core::combat::get_radius(Some(rec), 0.5)),
        ai,
    ));
    if in_dungeon {
        commands
            .entity(e)
            .put(gd_game_core::monsters::InEndlessDungeon);
    }
    *count = DreadCount(0, Some(e));
    info!(
        "ascendant: ",
        record.rsplit('/').next().unwrap_or(""),
        " (",
        rec.str("description").unwrap_or(""),
        ") has come, level ",
        level
    );
}

/// Activates the altar with the reagents `placed` in its boxes (the centre first): each box takes its
/// formula's `reagentBaseQuantity`; each formula installs at the level of the boxes holding its reagent.
/// The reagents count and are taken everywhere a crafting reagent is (`ItemArtifactFormula::GetReagentBaseCount`
/// → `Player::GetItemCountInStashes`; `AltarOfferConfigCmd::Execute` → `CreateArtifactConfigCmd::TakeReagents`):
/// the bags, the material storage and both stashes ([`gd_game_core::stash::count`] / [`gd_game_core::stash::take`]);
/// without a loaded stash only the bags. `Ok`: the formulas and levels; `Err`: why not.
pub fn activate_altar(
    db: &gd_formats::vfs::Database,
    mode: gd_rules::mode::Mode,
    placed: &[String],
    inv: &mut gd_game_core::inventory::Inventory,
    mut stash: Option<&mut gd_game_core::stash::Stash>,
    state: &mut AltarState,
) -> Result<Vec<(String, u32)>, String> {
    let mut need: Vec<(String, u32)> = Vec::new();
    for r in placed {
        let q = reagent_quantity(db, r);
        match need.iter_mut().find(|n| n.0 == *r) {
            Some(n) => n.1 += q,
            None => need.push((r.clone(), q)),
        }
    }
    if placed.is_empty() {
        return Err("nothing offered".to_owned());
    }
    if let Some((r, _)) = need
        .iter()
        .find(|(r, q)| gd_game_core::stash::held(r, inv, stash.as_deref()) < *q)
    {
        return Err(format!("not enough ", r.rsplit('/').next().unwrap_or("")));
    }
    for (r, q) in &need {
        match stash.as_deref_mut() {
            Some(s) => gd_game_core::stash::take(core::slice::from_ref(r), *q, inv, s),
            None => {
                inv.remove_by_record(r, *q);
            }
        }
    }
    let st = &mut state.formulas;
    let levels = formula_levels(db, placed);
    for (f, l) in &levels {
        st.install(db, mode, f, *l);
    }
    info!(
        "ascendant: altar activated: ",
        Join(
            levels
                .iter()
                .map(|(f, l)| format!(f.rsplit('/').next().unwrap_or(""), " L", l)),
            ", "
        ),
        "; gold +",
        Fixed(st.gold * 100.0, 0),
        "%, xp +",
        Fixed(st.experience * 100.0, 0),
        "%, rep +",
        Fixed(st.reputation * 100.0, 0),
        "%, trove +",
        Fixed(st.trove * 100.0, 0),
        "%, totem +",
        Fixed(st.totem * 100.0, 0),
        "%, dread +",
        Fixed(st.super_boss_chance * 100.0, 0),
        "%, ",
        st.monster_paks.len(),
        " monster paks"
    );
    state.activated = true;
    state.reagents = Offering::default();
    for r in placed {
        state.reagents.place(db, r);
    }
    Ok(levels)
}

pub struct AscendantPlugin;

impl Plugin for AscendantPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<DreadCount>()
            .init_default::<AltarState>()
            .add_message::<AltarOpen>()
            .add_systems(
                Update,
                use_altar
                    .in_set(AscendantStage::Use)
                    .after(gd_game_core::player::PlayerSet)
                    .before(AscendantStage::Altar),
            )
            .add_message::<AltarOffer>()
            .add_message::<AltarAnswer>()
            .add_systems(
                Update,
                offer_to_altar
                    .run_if(resource_exists::<gd_game_core::inventory::Inventory>)
                    .after(gd_game_core::inventory::InventorySet)
                    .before(gd_game_core::player::PlayerSet),
            )
            .add_systems(
                Update,
                (
                    dread.run_if(resource_exists::<gd_game_core::rules::CombatRules>),
                    apply_altar
                        .in_set(AscendantStage::Altar)
                        .before(gd_game_core::story::StoryStage::Tick)
                        .before(crate::monsters::MonsterStage::Proxies),
                ),
            );
    }
}

/// The altar window's activate button (`SendAltarOfferCmd`).
#[derive(Clone)]
pub struct AltarOffer {
    pub placed: Vec<String>,
    /// `GD_ALTAR_OFFER`: these reagents are added to the bags first.
    pub provide: Vec<String>,
}
anvil_ecs::messages!(AltarOffer);

#[derive(Clone)]
pub struct AltarAnswer(pub Result<Vec<(String, u32)>, String>);
anvil_ecs::messages!(AltarAnswer);

fn offer_to_altar(
    mut msgs: MessageReader<AltarOffer>,
    mut answers: MessageWriter<AltarAnswer>,
    data: Res<gd_game_core::data::GameData>,
    mode: Res<gd_game_core::session::GameMode>,
    mut inv: ResMut<gd_game_core::inventory::Inventory>,
    mut stash: Option<ResMut<gd_game_core::stash::Stash>>,
    mut altar: ResMut<AltarState>,
) {
    for m in msgs.read() {
        // Once per session: a second press must not re-take reagents nor stack the bonuses.
        if altar.activated {
            answers.write(AltarAnswer(Err("the altar is already activated".into())));
            continue;
        }
        for r in &m.provide {
            inv.add_to_bags(gd_formats::save::item::Item {
                base_name: r.as_str().into(),
                stack_count: 1,
                seed: gd_game_core::rng::u32(1..0x7FFF_FFFF),
                ..Default::default()
            });
        }
        answers.write(AltarAnswer(activate_altar(
            data.db,
            mode.0,
            &m.placed,
            &mut inv,
            stash.as_deref_mut(),
            &mut altar,
        )));
    }
}

#[derive(Clone)]
pub struct Altar {
    pub record: Sym,
    /// `Actor::GetRadius`.
    pub radius: f32,
}
anvil_ecs::components!(Altar);

/// Spawns the altar's gameplay component (grimdawn adds its model on `Added<Altar>`).
pub fn spawn_altar(
    commands: &mut Commands,
    db: &gd_formats::vfs::Database,
    tf: Transform,
    record: &str,
) -> Option<Entity> {
    let rec = db.get(record)?;
    let radius = gd_game_core::combat::get_radius(Some(rec), gd_game_core::combat::ACTOR_RADIUS);
    Some(
        commands
            .spawn((
                tf,
                GlobalTransform::from(tf),
                Altar {
                    record: Sym::new(rec.name),
                    radius,
                },
                crate::player_orders::Interactable::fixed(radius),
            ))
            .id(),
    )
}

/// A use of the dormant altar: the game opens its window at that altar.
#[derive(Clone, Copy)]
pub struct AltarOpen(pub Entity);
anvil_ecs::messages!(AltarOpen);

/// How far the open altar window stays open (`AltarWindow::CloseIfFar`): the use range at the walk's end.
pub fn altar_reach(db: &gd_formats::vfs::Database, a: &Altar, player_radius: f32) -> f32 {
    let usable = gd_game_core::combat::fixed_usable_range(db.get_sym(a.record));
    gd_game_core::player_orders::usable_range(player_radius, a.radius, usable, true)
}

/// Within reach of the interacted altar: stop and use it.
pub fn use_altar(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    #[cfg(feature = "dev")] mut scratch: Local<gd_sim::nav::PathScratch>,
    altar: Res<AltarState>,
    altars: Query<(Entity, &GlobalTransform, &Altar)>,
    mut players: Query<
        (
            &Transform,
            &mut gd_game_actors::movement::MovePath,
            &mut gd_game_core::player_orders::InteractTarget,
            &Combatant,
        ),
        With<Player>,
    >,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    data: Res<gd_game_core::data::GameData>,
    #[cfg(feature = "dev")] nav: Res<Nav>,
    mut open: MessageWriter<AltarOpen>,
    #[cfg(feature = "dev")] mut tested: Local<bool>,
) {
    let Some((ptf, mut path, mut interact, pcb)) = players.single_mut() else {
        return;
    };
    #[cfg(feature = "dev")]
    if hooks.gameplay.use_altar && !*tested && interact.0.is_none() {
        let near = altars
            .iter()
            .map(|(e, gt, a)| {
                (
                    e,
                    gt.translation(),
                    a.radius,
                    gt.translation().distance(ptf.translation),
                )
            })
            .filter(|x| x.3 < 40.0)
            .min_by(|a, b| a.3.total_cmp(&b.3));
        if let Some((e, at, r, _)) = near {
            *tested = true;
            interact.0 = Some(e);
            if let Some(p) = crate::chests::path_near(&nav.0, &mut scratch, ptf.translation, at, r)
            {
                path.points = p;
            }
        }
    }
    let Some(e) = interact.0 else { return };
    let Ok((_, gt, a)) = altars.get(e) else {
        return;
    };
    let usable = gd_game_core::combat::fixed_usable_range(data.db.get_sym(a.record));
    let range = gd_game_core::player_orders::usable_range(
        pcb.radius,
        a.radius,
        usable,
        path.points.is_empty(),
    );
    if ptf.translation.distance(gt.translation()) > range {
        return;
    }
    interact.0 = None;
    path.points.clear();
    #[cfg(feature = "dev")]
    let offer = hooks.items.altar_offer.is_some();
    #[cfg(not(feature = "dev"))]
    let offer = false;
    if !(offer || may_use_altar(data.db, rt.as_deref())) {
        return;
    }
    if altar.activated {
        info!("ascendant: the altar is already active");
        return;
    }
    open.write(AltarOpen(e));
}

/// `MainPlayerCanUseAscendantAltar`: no `ascendantToken` in the game engine record, or the main player
/// holds it.
pub fn may_use_altar(
    db: &gd_formats::vfs::Database,
    rt: Option<&gd_game_core::story::StoryRuntime>,
) -> bool {
    let token = db
        .get("records/game/gameengine.dbr")
        .and_then(|r| r.str("ascendantToken"))
        .unwrap_or_default();
    let allowed = token.is_empty() || rt.is_some_and(|rt| rt.story.player.tokens.contains(token));
    if !allowed {
        info!("ascendant: the altar needs ", token);
    }
    allowed
}

/// The installed formulas reach monster profiles and Lua (`Game.GetAscendantTokenModifier`).
///
/// The altar's paks go to [`gd_sim::actor::Rules::ascendant_paks`]. The dungeon's go to
/// [`gd_sim::actor::Rules::dungeon_paks`]: the ruleset's `difficultyAdjustment*` pak read at the index
/// `dungeonsGenerated` (1-based, tier 0 adds nothing; past the table's end takes its last row), for the monsters
/// flagged `inEndlessDungeon` (`Monster::ContributeGameBalance*Attributes`).
pub fn apply_altar(
    session: crate::session::Session,
    rules: Option<ResMut<gd_game_core::rules::CombatRules>>,
    rt: Option<NonSendMut<gd_game_core::story::StoryRuntime>>,
    data: Res<gd_game_core::data::GameData>,
    mut profiles: ResMut<gd_game_core::combat::Profiles>,
    // (dungeon stamp, ruleset slot) -> its adjustment pak.
    mut pak: Local<Option<((u32, u32), Option<Sym>)>>,
    mut fresh: gd_game_core::session::NewSession,
) {
    let state = &session.altar;
    if fresh.begun() {
        *pak = None;
    }
    // The dungeon pak's column: none without a dungeon, without a pak, or at tier 0.
    let column = rt.as_ref().and_then(|rt| {
        let s = &rt.story;
        let d = s.endless.dungeon.as_ref()?;
        let slot = gd_story::endless::Ruleset::slot(&session.mode());
        let key = (d.id, slot as u32);
        if pak.as_ref().is_none_or(|(k, _)| *k != key) {
            let name = gd_story::endless::Ruleset::load(data.db, &d.ruleset, slot)
                .and_then(|r| data.db.get(r.difficulty_adjustment.as_deref()?))
                .map(|r| Sym::new(r.name));
            *pak = Some((key, name));
        }
        pak.as_ref()?.1?;
        gd_sim::ascendant::adjustment_column(s.endless.generated)
    });
    if let Some(mut rules) = rules {
        let dungeon = column.and_then(|c| Some((pak.as_ref()?.1?, c)));
        let same_dungeon = match dungeon {
            Some((name, c)) => matches!(
                rules.0.dungeon_paks.as_slice(),
                [(p, col, gd_sim::ascendant::Scope::All)] if *p == name && *col == c
            ),
            None => rules.0.dungeon_paks.is_empty(),
        };
        if !same_dungeon || rules.0.ascendant_paks != state.formulas.monster_paks {
            let r = &mut rules.0;
            r.ascendant_paks = state.formulas.monster_paks.clone();
            r.dungeon_paks = dungeon
                .map(|(name, c)| (name, c, gd_sim::ascendant::Scope::All))
                .into_iter()
                .collect();
            profiles.clear_monsters();
        }
    }
    if let Some(mut rt) = rt
        && rt.story.game.ascendant_tokens != state.formulas.tokens
    {
        rt.story.game.ascendant_tokens = state.formulas.tokens.clone();
    }
}

/// `Use` uses the clicked altar, `Altar` applies its offerings.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum AscendantStage {
    Use,
    Altar,
}
anvil_ecs::system_sets!(AscendantStage { Use, Altar });
