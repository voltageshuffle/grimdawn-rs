//! The HUD's view of the player ([`HudValues`] and [`HudVitals`]), assembled in one place from
//! the gameplay state every frame: life and the sheet from the player's
//! `Combatant` profile, skills from its `EffectiveSkills`, energy, the
//! hotbar and its cooldowns from its `Caster`, level / points / gold from `PlayerProgress`,
//! the buff bar from `gd_game::buff_bar::PlayerIcons` and its `Afflictions`
//! (kept in a [`BuffBar`]), the pets' portrait buff icons, the mode label from
//! `GameMode`, the area name from the map's name sector at the player. Gameplay systems never
//! write UI state; the windows read only this view (or the gameplay components directly).
//! The character sheet's row maps (`stats`, `rollovers`, `armor`) are built only while the
//! character window is open (`UiPanels::character`; its rollover hovers live inside that window):
//! a profile change with the window closed only leaves the sheet cache's held inputs behind, and
//! the rows rebuild on the frame the window opens. The HUD's vitals, orbs and cooldowns update
//! every change regardless.
use crate::afflictions::Afflictions;
use crate::prelude::*;
use anvil_platform::collections::ArrayVec;
use gd_game::sheet_dps::{SheetDps, SheetDpsValues};
use gd_game_core::casting::{Caster, SLOTS};
use gd_game_core::combat::{Combatant, Profiles};
use gd_game_core::data::GameData;
use gd_game_core::player::{EffectiveSkills, Player};
use gd_game_core::progress::PlayerProgress;
use gd_game_core::rules::CombatRules;
use gd_game_core::session::LoadedCharacter;
use gd_ui::hud::{HudSlot, SKILL_SLOTS};
use gd_ui::status::{BuffBar, DotIcon, debuff_icons};
use gd_ui::{HudValues, HudVitals};

type PlayerParts<'a> = (
    Entity,
    &'a Combatant,
    Option<&'a EffectiveSkills>,
    Option<&'a Caster>,
    Option<Ref<'a, Afflictions>>,
    Option<Ref<'a, gd_game_core::player::Loadout>>,
    Option<&'a gd_game_core::weapon_pool::PoolCharges>,
    Option<&'a gd_game_core::skill_buffs::ReceivedBuffs>,
    Option<&'a gd_game_core::casting::Shields>,
    Option<&'a gd_game_actors::combo::Combo>,
    Option<Ref<'a, gd_game_core::weapon_pool::SkillLinks>>,
    Option<&'a gd_game_core::casting::PotionOverTime>,
);

/// The buff bar's state kept across frames: the bar, the player's status list ([`gd_game::buff_bar::PlayerIcons`],
/// rewritten in place), the duration-damage icons, each listed record's resolved bitmap and the
/// pets' portrait-icon inputs ([`PetIconInputs`]).
#[derive(Default)]
pub struct BarCache {
    bar: BuffBar,
    icons: gd_game::buff_bar::PlayerIcons,
    listed: Vec<gd_game::buff_bar::Tracked>,
    dots: Vec<DotIcon>,
    /// The duration-damage icon of each combat type ([`debuff_icons`]), built once.
    dot_icons: Vec<Option<Sym>>,
    /// The `afflictions` types with their seconds left and magnitude, rebuilt each frame.
    afflicted: Vec<(gd_sim::attributes::CombatType, f32, i32)>,
    /// A listed icon's bitmap (a `.tex` is its own; else the record's `skillUpBitmapName`, else its display
    /// record's; `None`: no icon).
    bitmaps: gd_formats::sym::SymTable<Option<Sym>>,
    /// The player's living pets' summon records, rebuilt each frame.
    summons: Vec<Sym>,
    pet_icons: Vec<(Entity, PetIconInputs)>,
}

/// One pet's portrait-icon inputs ([`gd_game::buff_bar::pet_icons`]): the icon list changes only
/// when one of these moves. `Pet` and `DamageAuras` change every frame their timers tick, so they cannot gate it.
struct PetIconInputs {
    toggled: Vec<Sym>,
    buffs: Vec<Sym>,
    auras: Vec<Sym>,
    received: (Option<anvil_ecs::change_detection::Tick>, usize),
}

impl PetIconInputs {
    fn matches(
        &self,
        pet: &gd_game_actors::pets::Pet,
        da: Option<&gd_game_core::casting::DamageAuras>,
        received: (Option<anvil_ecs::change_detection::Tick>, usize),
    ) -> bool {
        self.received == received
            && self
                .toggled
                .iter()
                .copied()
                .eq(pet.toggled().iter().map(|(s, _)| *s))
            && self
                .buffs
                .iter()
                .copied()
                .eq(pet.buffs().iter().map(|(s, _, _)| *s))
            && self.auras.iter().copied().eq(da
                .map(|d| d.0.as_slice())
                .unwrap_or_default()
                .iter()
                .map(|a| a.skill))
    }
    fn of(
        pet: &gd_game_actors::pets::Pet,
        da: Option<&gd_game_core::casting::DamageAuras>,
        received: (Option<anvil_ecs::change_detection::Tick>, usize),
    ) -> Self {
        Self {
            toggled: pet.toggled().iter().map(|(s, _)| *s).collect(),
            buffs: pet.buffs().iter().map(|(s, _, _)| *s).collect(),
            auras: da
                .map(|d| d.0.as_slice())
                .unwrap_or_default()
                .iter()
                .map(|a| a.skill)
                .collect(),
            received,
        }
    }
}

fn put<T: PartialEq>(dst: &mut T, new: T) -> bool {
    let differs = *dst != new;
    if differs {
        *dst = new;
    }
    differs
}

/// Fills [`HudValues`] and [`HudVitals`] from the sources they show; fields whose source does
/// not exist yet keep their value. [`HudValues`] is written only where a value differs.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
#[inline(never)]
pub fn collect(
    data: Res<GameData>,
    rules: Option<Res<CombatRules>>,
    progress: Res<PlayerProgress>,
    loaded: Option<Res<LoadedCharacter>>,
    travel: (
        Option<Res<crate::riftgates::TravelState>>,
        Res<crate::riftgates::PersonalPortal>,
        Res<gd_game_core::levels::Levels>,
        Query<&Transform, With<Player>>,
        Option<NonSend<gd_game_core::story::StoryRuntime>>,
        Res<gd_game_core::pause::GamePause>,
        Res<gd_ui::menufolder::MenuFolder>,
        (
            Res<gd_ui::gamemenu::GameMenu>,
            Res<gd_ui::state::options::OptionsWindow>,
        ),
    ),
    dps: Res<SheetDpsValues>,
    (row, bindings, panels, profiles): (
        Res<gd_ui::hud::HotbarRow>,
        Res<super::keys::KeyBindings>,
        Res<gd_ui::UiPanels>,
        Res<gd_game_core::combat::Profiles>,
    ),
    (skill_undo, reclaim, devotion_state, stash, factions, devotion_undo): (
        Res<gd_game::points::SkillUndo>,
        Option<Res<gd_game::reclamation::SkillReclamation>>,
        Option<Res<gd_game_core::devotion::DevotionState>>,
        Option<Res<gd_game_core::stash::Stash>>,
        Option<Res<gd_game_core::factions::PlayerFactions>>,
        Res<gd_game::devotion::DevotionUndo>,
    ),
    player: Query<PlayerParts, With<Player>>,
    constitution: Query<&gd_game::constitution::Constitution, With<Player>>,
    (mut hud, mut vitals): (ResMut<HudValues>, ResMut<HudVitals>),
    choice: Res<gd_game_core::session::Choice>,
    (mode, world, inv, combo_rules): (
        Res<gd_game_core::session::GameMode>,
        Option<Res<gd_game_core::save::MapLayout>>,
        Res<gd_game_core::inventory::Inventory>,
        Option<Res<gd_game_actors::combo::ComboRules>>,
    ),
    (pets, mut bar, mut fresh, mut strip_seen): (
        Query<
            (
                Entity,
                &gd_game_actors::pets::Pet,
                Option<&gd_game_core::casting::DamageAuras>,
                Option<Ref<gd_game_core::skill_buffs::ReceivedBuffs>>,
            ),
            Without<gd_game_core::combat::Dead>,
        >,
        Local<BarCache>,
        gd_game_core::session::NewSession,
        Local<StripSeen>,
    ),
    (session, pet_cbs, mut cache, hovered, targets, challenged, areas): (
        Res<gd_game::play_stats::PlayCounts>,
        Query<
            (
                &gd_game_actors::pets::Pet,
                &Combatant,
                Option<&gd_game_core::skill_buffs::ReceivedBuffs>,
            ),
            Without<gd_game_core::combat::Dead>,
        >,
        Local<SheetCache>,
        Res<gd_ui::state::hover::Hovered>,
        Query<(
            Option<Ref<Afflictions>>,
            Option<Ref<gd_game_core::skill_buffs::ReceivedBuffs>>,
            Option<&gd_game_core::monsters::Monster>,
        )>,
        Query<&gd_game_actors::challenge_areas::InChallengeArea, With<Player>>,
        Res<gd_game_actors::challenge_areas::ChallengeAreas>,
    ),
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
) {
    if fresh.begun() {
        *bar = Default::default();
        *cache = Default::default();
        *strip_seen = Default::default();
    }
    let vitals = &mut *vitals;
    let mut changed = false;
    let v = hud.bypass_change_detection();
    if !v.skill_undo.iter().map(String::as_str).eq(skill_undo
        .panes
        .iter()
        .filter(|p| !p.levels.is_empty())
        .map(|p| p.tree.as_str()))
    {
        v.skill_undo = skill_undo.pending();
        changed = true;
    }
    changed |= gd_ui::reclamation::ReclaimView::put(
        &mut v.reclaim,
        reclaim.as_deref(),
        devotion_state.as_deref(),
    );
    let dv = gd_ui::reclamation::DevotionReclaimView::of(reclaim.as_deref(), || {
        stash
            .as_deref()
            .map_or(0, |st| gd_game::devotion::aether_held(&data, &inv, st))
    });
    changed |= put(&mut v.devotion_reclaim, dv);
    changed |= put(&mut v.devotion_undo, devotion_undo.available());
    // The window reads only the first `FACTION_COUNT` entries; a loaded file may carry more.
    if let Some(f) = &factions {
        let list = &f.list[..f.list.len().min(gd_rules::faction::FACTION_COUNT)];
        if v.factions[..] != *list {
            v.factions.clear();
            v.factions.extend_from_slice(list);
            changed = true;
        }
    }
    let name = match &loaded {
        Some(c) => Some(&c.0.header.name),
        None if !choice.name.is_empty() => Some(&choice.name),
        None => None,
    };
    if let Some(n) = name.filter(|n| **n != v.name) {
        v.name.clone_from(n);
        changed = true;
    }
    if let Some(rules) = &rules {
        let p = &progress;
        changed |= put(&mut v.level, p.progress.level as u32);
        changed |= put(
            &mut v.attribute_points,
            p.progress.attribute_points.max(0) as u32,
        );
        changed |= put(&mut v.skill_points, p.progress.skill_points.max(0) as u32);
        // `UIPlayerHud::Update`'s bar value: 100 (a full bar) at the maximum level (`Character::IsMaxLevel`), else
        // (experience − last level's) / (next level's − last level's).
        let at_max = p.progress.level >= rules.0.levels.max_level;
        changed |= put(
            &mut v.experience,
            if at_max {
                1.0
            } else {
                p.progress.fraction(&rules.0.levels)
            },
        );
        changed |= put(&mut v.experience_points, p.progress.experience);
        changed |= put(
            &mut v.experience_next,
            gd_sim::progress::Progress::threshold(&rules.0.levels, p.progress.level),
        );
        changed |= put(
            &mut v.max_level,
            p.progress.level >= rules.0.levels.max_level,
        );
        changed |= put(&mut v.gold, p.gold);
    }
    if mode.is_changed() || choice.is_changed() || loaded.as_ref().is_some_and(|l| l.is_changed()) {
        // The Crucible titles its difficulties differently (`Mode::label_tags_in`).
        let survival = travel
            .4
            .as_ref()
            .is_some_and(|r| r.story.game.survival_mode);
        changed |= put(
            &mut v.mode_tags,
            mode.0.label_tags_in(
                gd_game_core::session::is_hardcore(loaded.as_deref(), &choice),
                survival,
            ),
        );
    }
    let (state, portal, levels, at, story, pause, folder, (menu, options)) = &travel;
    changed |= put(
        &mut v.menu_folder,
        gd_ui::menufolder::FolderView {
            open: folder.open,
            buttons: folder.open && !pause.menu,
        },
    );
    changed |= put(
        &mut v.options_button,
        gd_ui::hud::OptionsButton {
            shown: !options.open,
            down: menu.alone() || options.open,
        },
    );
    // The Shattered Realm's progress bar (`UIEndlessHud`): the floor of the player's region.
    let endless = story.as_ref().map_or(0.0, |rt| {
        let s = &rt.story;
        s.player.region.map_or(0.0, |r| s.endless.progress_of(r))
    });
    changed |= put(&mut v.endless_progress, endless);
    // The area name: the name sector's tag under the player, read from the player's own region's level
    // (`Player::UpdateSelf`; the Shattered Realm's regions overlap main-world ground). `AmbianceManager::Update`:
    // empty where there is no name sector, whatever its "show" flag.
    let region = story.as_ref().and_then(|rt| rt.story.player.region);
    if let (Some(world), Some(tf)) = (&world, at.single()) {
        let tag = match match region {
            Some(r) => levels.sector_entry_in(&world.0, r, tf.translation, 1),
            None => levels.sector_entry(&world.0, tf.translation, 1),
        } {
            Some(gd_formats::map::sector::SectorEntry::Name { tag, .. }) => tag.as_str(),
            _ => "",
        };
        if v.area_tag != tag {
            v.area_tag = tag.to_owned();
            changed = true;
        }
    }
    changed |= gd_ui::challenge::ChallengeHud::refresh(
        &mut v.challenge_area,
        &data,
        challenged.single(),
        &areas,
    );
    if let (Some(state), Some(tf)) = (state, at.single()) {
        // `UIPlayerHud::Update` (the options window or the game menu is up): the active button
        // (`hudActiveTeleportButton`) hides; the plain one stays drawn with its up bitmap (`ButtonStatic::Render`).
        let unlocked = gd_game::riftgates::portal_unlocked(&data, story.as_deref());
        let teleport = gd_game::riftgates::portal_button(
            tf.translation,
            region,
            Some(&**levels),
            state,
            portal,
            unlocked,
        );
        let teleport = if pause.menu {
            teleport
                .filter(|t| !t.active)
                .map(|t| gd_game::riftgates::PortalButton {
                    disabled: false,
                    ..t
                })
        } else {
            teleport
        };
        changed |= put(&mut v.teleport, teleport);
    }
    changed |= put(&mut v.weapon_swap, inv.alternate_enabled);
    vitals.damage_taken_debuff = 0.0;
    changed |= put(&mut v.hotbar_row, row.0);
    if bindings.is_changed() || v.hotbar_labels[0].is_empty() {
        let tags = data.tags();
        changed |= put(
            &mut v.hotbar_labels,
            gd_ui::hud::slot_labels(&bindings, tags),
        );
    }
    if let Some((
        me,
        cb,
        skills,
        caster,
        afflictions,
        loadout,
        pool,
        received,
        shield,
        combo,
        links,
        pot,
    )) = player.single()
    {
        let loadout_changed = loadout.as_ref().is_some_and(|l| l.is_changed());
        let loadout = loadout.as_deref();
        let links_changed = links.as_ref().is_some_and(|l| l.is_changed());
        let links = links.as_deref();
        vitals.health = cb.life;
        vitals.health_max = profiles[cb.profile].sheet.life;
        // The health-gain bar: current life plus the potion restore pool still to drain
        // (`Character::GetPotentialLife`), over the limit.
        vitals.health_gain = ((cb.life + pot.map_or(0.0, |p| p.life))
            / profiles[cb.profile].sheet.life.max(1.0))
        .clamp(0.0, 1.0);
        vitals.constitution_max = profiles[cb.profile].sheet.constitution;
        vitals.constitution = constitution.single().map_or(0.0, |c| c.current);
        // The sheet rows feed only the character window: with it closed `cache.0` keeps the old inputs, so the
        // rows rebuild on the frame the window opens.
        if let Some(rules) = &rules
            && panels.character
        {
            // The first living pet (`GameEngine::GetLocalPetList` order).
            let pet = pet_cbs
                .iter()
                .filter(|p| p.0.owner == me)
                .min_by(|a, b| a.0.spawned_at.total_cmp(&b.0.spawned_at));
            let foes = session.last_foes(loaded.as_deref().map(|c| &c.0.stats), mode.0.difficulty);
            // Recomputed only when the afflictions' change tick moved (a countdown alone is not a change).
            let aff_tick = afflictions.as_ref().map(|a| a.last_changed());
            let red = cache
                .0
                .as_ref()
                .filter(|(_, _, _, _, (t, _))| *t == aff_tick)
                .map(|(_, _, _, _, (_, r))| *r)
                .unwrap_or_else(|| {
                    let mut deb = gd_sim::actor::Debuffs::default();
                    if let Some(a) = &afflictions {
                        a.fill_debuffs(&mut deb);
                    }
                    gd_sim::sheet::Reductions::new(&deb)
                });
            let sheet_changed = cache.0.as_ref().is_none_or(|(p, pet_p, d, f, (_, r))| {
                *p != profiles.key(cb.profile)
                    || *pet_p != pet.map(|b| profiles.key(b.1.profile))
                    || *d != dps.0
                    || !foes.is(f)
                    || *r != red
            });
            if sheet_changed {
                let pet = pet.map(|p| {
                    let bonuses = loadout
                        .and_then(|l| {
                            data.db.get_sym(p.0.record).map(|r| {
                                gd_game_actors::pets::pet_sheet_bonuses(&data, l, received, r)
                            })
                        })
                        .unwrap_or_default();
                    (p.1.profile, p.0.buff_stats(data.db, p.2), bonuses)
                });
                let foes = foes.owned();
                (cache.1, cache.2) = sheet(
                    &profiles,
                    cb,
                    &rules.0,
                    &dps.0,
                    &data,
                    loadout,
                    pet.as_ref(),
                    &red,
                    &foes,
                );
                cache
                    .2
                    .insert(gd_sim::sheet::Row::DPSNumber, dps.0.roll_values());
                cache.3 = gd_sim::sheet::armor_breakdown(&profiles[cb.profile], &rules.0);
                cache.0 = Some((
                    profiles.key(cb.profile),
                    pet.map(|p| profiles.key(p.0)),
                    dps.0.clone(),
                    foes,
                    (aff_tick, red),
                ));
                v.rollovers.clone_from(&cache.2);
                v.armor.clone_from(&cache.3);
                changed = true;
            }
            // `session.is_changed()` is true every frame (`play_ms` ticks), so the play stat rows are keyed
            // on the values they read.
            let ls = loaded.as_deref().map(|c| &c.0.stats);
            let stat_key = (
                (ls.map_or(0, |p| p.play_time) + session.play_seconds) / 60,
                ls.map_or(session.kills, |p| p.kills + session.kills),
                ls.map_or(session.champion_kills, |p| {
                    p.champion_kills + session.champion_kills
                }),
                ls.map_or(session.deaths, |p| p.deaths + session.deaths),
                (ls.map_or(0.0, |p| p.greatest_damage_inflicted)
                    .max(session.greatest_damage_inflicted)
                    .max(0.0)
                    + 0.5)
                    .floor() as i64,
                (ls.map_or(0.0, |p| p.greatest_damage_received)
                    .max(session.greatest_damage_received)
                    .max(0.0)
                    + 0.5)
                    .floor() as i64,
            );
            if sheet_changed
                || cache.5.is_empty()
                || cache.6 != stat_key
                || loadout_changed
                || mode.is_changed()
                || loaded.as_ref().is_some_and(|l| l.is_changed())
            {
                let mut stats = cache.1.clone();
                stats.extend(stat_rows(
                    &data,
                    loaded.as_deref(),
                    &session,
                    Some(&*mode),
                    loadout,
                ));
                cache.5 = stats;
                cache.6 = stat_key;
                if cache.5 != v.stats {
                    debug!(
                        "sheet ",
                        Join(
                            &cache
                                .5
                                .iter()
                                .filter(|(k, _)| {
                                    k.name().ends_with("Number") && !k.name().contains("Resist")
                                })
                                .take(40)
                                .map(|(k, _)| k.name())
                                .collect::<Vec<_>>(),
                            ", "
                        )
                    );
                    publish_rows(&mut v.stats, &cache.5);
                    changed = true;
                }
            }
        }
        if rules.is_some() && v.skill_breakdown != dps.0.breakdown {
            v.skill_breakdown.clone_from(&dps.0.breakdown);
            changed = true;
        }
        let mut skills_changed = false;
        if let Some(s) = skills
            && !v.skills.same(&s.0)
        {
            v.skills.clone_from(&s.0);
            skills_changed = true;
            changed = true;
        }
        if let Some(c) = caster {
            if skills_changed || cache.4 != c.slots {
                v.hotbar = c.slots.map(|s| {
                    s.and_then(|s| gd_ui::hotbar_pick::option_icon(&data, s, &v.skills))
                        .map(|path| Sym::new(&path))
                });
                cache.4 = c.slots;
                changed = true;
            }
            let max = profiles[cb.profile].sheet.energy;
            vitals.energy = c.energy.min(max);
            vitals.energy_max = max;
            vitals.energy_reserved = profiles[cb.profile].sheet.energy_reserve;
            gd_ui::cooldown::slots(c, v.hotbar_row, &mut vitals.cooldowns);
            hot_slot_states(
                &profiles,
                &data,
                &v.skills,
                caster,
                loadout,
                links,
                pool,
                rules.as_deref(),
                cb,
                v.hotbar_row,
                skills_changed
                    || loadout_changed
                    || links_changed
                    || rules.as_ref().is_some_and(|r| r.is_changed()),
                &mut cache.7,
                &mut vitals.hot_slots,
            );
        }
        if let (Some(c), Some(l)) = (caster, loadout) {
            let bar = &mut *bar;
            bar.summons.clear();
            bar.summons
                .extend(pets.iter().filter(|p| p.1.owner == me).map(|p| p.1.summon));
            let st = gd_game::buff_bar::PlayerState {
                loadout: l,
                links,
                pool,
                pets: &bar.summons,
                received,
                shield,
                combo: combo.zip(combo_rules.as_deref().map(|r| &r.0)),
            };
            bar.icons
                .list(data.db, &st, loadout_changed, &mut bar.listed);
            // The icon is the trackable icon (a `.tex`) or the record's up
            // bitmap (`SkillProfile::GetUpBitmapName`); none: no icon
            // (`PlayerStatusIcons::AddIcon`). PORT: else its display record's.
            let bitmaps = &mut bar.bitmaps;
            bar.listed.retain_mut(|t| {
                let icon = t.icon;
                let b = *bitmaps.get_or_insert_with(icon, || {
                    fn up(r: &gd_formats::arz::Record) -> Option<&str> {
                        r.str("skillUpBitmapName")
                    }
                    let name = icon.as_str();
                    if name.ends_with(".tex") {
                        return Some(icon);
                    }
                    data.db
                        .get(name)
                        .and_then(up)
                        .or_else(|| gd_sim::skills::display_record_ref(data.db, name).and_then(up))
                        .filter(|b| !b.is_empty())
                        .map(Sym::new)
                });
                match b {
                    Some(b) => {
                        t.icon = b;
                        true
                    }
                    None => false,
                }
            });
            if bar.dot_icons.is_empty() {
                bar.dot_icons = debuff_icons();
            }
            dot_icons_into(
                afflictions.as_deref(),
                &bar.dot_icons,
                &mut bar.afflicted,
                &mut bar.dots,
            );
            vitals.damage_taken_debuff = afflictions
                .as_deref()
                .map_or(0.0, Afflictions::damage_multiplier);
            bar.bar.update(
                &bar.listed,
                &bar.dots,
                |s| c.cooldowns.get(s).copied().unwrap_or(0.0),
                &mut vitals.status,
            );
        }
        let mut n = 0;
        for (e, pet, da, ab) in pets.iter().filter(|p| p.1.owner == me) {
            let received = (
                ab.as_ref().map(|r| r.last_changed()),
                ab.as_ref().map_or(0, |r| r.list.len()),
            );
            let stale = bar
                .pet_icons
                .get(n)
                .is_none_or(|(pe, k)| *pe != e || !k.matches(pet, da, received));
            if stale {
                let icons = gd_game::buff_bar::pet_icons(data.db, da, Some(pet), ab.as_deref());
                let key = PetIconInputs::of(pet, da, received);
                match bar.pet_icons.get_mut(n) {
                    Some(slot) => *slot = (e, key),
                    None => bar.pet_icons.push((e, key)),
                }
                match v.pet_buffs.get_mut(n) {
                    Some((pe, list)) if *pe == e && list.iter().eq(icons.iter().copied()) => {}
                    Some(slot) => {
                        *slot = (e, icons.iter().map(|s| (*s).to_owned()).collect());
                        changed = true;
                    }
                    None => {
                        v.pet_buffs
                            .push((e, icons.iter().map(|s| (*s).to_owned()).collect()));
                        changed = true;
                    }
                }
            }
            n += 1;
        }
        bar.pet_icons.truncate(n);
        if v.pet_buffs.len() != n {
            v.pet_buffs.truncate(n);
            changed = true;
        }
    }
    let hovered_parts = hovered
        .entity
        .filter(|_| hovered.kind == gd_ui::state::hover::Kind::Character)
        .and_then(|e| targets.get(e).ok());
    let target = hovered_parts.and(hovered.entity);
    strip_seen.retarget(target);
    if let Some((a, r, m)) = hovered_parts {
        let src = (
            r.as_ref().map(|r| r.last_changed()),
            r.as_ref().map_or(0, |r| r.list.len()),
            a.as_ref().map(|a| a.last_changed()),
        );
        if strip_seen.src != src {
            if bar.dot_icons.is_empty() {
                bar.dot_icons = debuff_icons();
            }
            strip_seen.strip = target_strip(data.db, m, r.as_deref(), a.as_deref(), &bar.dot_icons);
            strip_seen.src = src;
        } else if let Some(r) = &r {
            for (k, d) in &mut strip_seen.strip {
                if let StripKey::Buff(rec) = *k
                    && let Some(b) = r.list.iter().find(|b| b.buff == rec)
                {
                    d.secs = countdown_secs(b.left, b.total);
                }
            }
        }
        strip_seen.merge();
    }
    let strip = &strip_seen.strip;
    if v.target_debuffs.len() != strip.len()
        || !v.target_debuffs.iter().eq(strip.iter().map(|e| &e.1))
    {
        v.target_debuffs.clear();
        v.target_debuffs.extend(strip.iter().map(|e| e.1));
        changed = true;
    }
    #[cfg(feature = "dev")]
    if let Some(h) = hooks.ui.sundered {
        vitals.damage_taken_debuff = h;
    }
    if changed {
        hud.set_changed();
    }
}

/// One shown hot slot's inputs that change only with the profile (a skill, gear, weapon or form change mints a
/// new `Arc`).
pub struct HotStatic {
    slot: HudSlot,
    skill: Sym,
    is_default: bool,
    learned: bool,
    /// A learned or granted toggle (`Loadout::skill_active`'s static half).
    toggle: bool,
    energy: EnergyRule,
    cost: f32,
    weapons_ok: bool,
    charged: bool,
}

/// Whether a skill's class skips the energy check (`gd_sim::skill_tooltip::ignores_energy`), resolved once from its class.
#[derive(Clone, Copy)]
enum EnergyRule {
    Always,
    WhenActive,
    Never,
}

impl EnergyRule {
    fn of(class: &str) -> Self {
        use gd_sim::skill_tooltip::ignores_energy;
        if ignores_energy(class, false) {
            Self::Always
        } else if ignores_energy(class, true) {
            Self::WhenActive
        } else {
            Self::Never
        }
    }

    fn ignores(self, active: bool) -> bool {
        match self {
            Self::Always => true,
            Self::WhenActive => active,
            Self::Never => false,
        }
    }
}

/// [`hot_slot_states`]' cache: the profile key, hotbar row and slots its [`HotStatic`]s were built from (the other
/// inputs invalidate it when they change).
#[derive(Default)]
pub struct HotCache(
    Option<((u32, u32), usize, [Option<Sym>; SLOTS])>,
    ArrayVec<HotStatic, SKILL_SLOTS>,
);

/// The shown hot slots' state overlays ([`gd_ui::hud::HotSlotState`],
/// `HotSlotOptionSkill::GetStatus` / `HotSlotButton::Update`): the low-energy blue highlight (never for a
/// running buff, toggle or aura), the wrong-weapon red highlight, the unlearned dark rect, and the charged pool skills'
/// charge count. The usability is the hot-slot tooltip's (`gd_sim::skill_tooltip::hot_state`). `cache`
/// ([`HotStatic`]) is rebuilt when its key moved or `inputs_changed`.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn hot_slot_states(
    profiles: &Profiles,
    data: &GameData,
    book: &gd_sim::skills::SkillBook,
    caster: Option<&Caster>,
    loadout: Option<&gd_game_core::player::Loadout>,
    links: Option<&gd_game_core::weapon_pool::SkillLinks>,
    pool: Option<&gd_game_core::weapon_pool::PoolCharges>,
    rules: Option<&CombatRules>,
    cb: &Combatant,
    row: usize,
    inputs_changed: bool,
    cache: &mut HotCache,
    out: &mut ArrayVec<gd_ui::hud::HotSlotState, SKILL_SLOTS>,
) {
    use gd_sim::skill_tooltip::{HotState, hot_state};
    use gd_ui::hud::{HotSlotState, SlotLook};
    out.clear();
    let Some(c) = caster else {
        return;
    };
    let key = profiles.key(cb.profile);
    let stale = inputs_changed
        || match &cache.0 {
            Some((p, r, s)) => *p != key || *r != row || *s != c.slots,
            None => true,
        };
    if stale {
        cache.1 = hot_statics(profiles, data, book, c, loadout, links, rules, cb, row);
        cache.0 = Some((key, row, c.slots));
    }
    out.extend(cache.1.iter().map(|s| {
        let active = loadout.is_some_and(|l| {
            l.buffs.running(s.skill) || (s.toggle && !l.skills.switched_off(s.skill))
        });
        let ignores = s.energy.ignores(active);
        let energy_ok = s.is_default || ignores || c.energy >= s.cost;
        let cooling = c.cooldowns.get(s.skill).is_some_and(|l| *l > 0.0);
        let state = hot_state(energy_ok, cooling, s.weapons_ok);
        let look = if !s.learned {
            SlotLook::Dark
        } else {
            match state {
                HotState::LowMana => SlotLook::Blue,
                HotState::Configuration => SlotLook::Red,
                _ => SlotLook::None,
            }
        };
        let usable = s.learned && (active || state == HotState::Ready);
        let charges = s
            .charged
            .then(|| pool.and_then(|p| p.0.get(&s.skill)).map(|ch| ch.count))
            .flatten();
        HotSlotState {
            slot: s.slot,
            look,
            usable,
            charges,
        }
    }));
}

/// The shown hot slots' [`HotStatic`]s: evade, the two potions, the row's slots, then the two mouse slots.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn hot_statics(
    profiles: &Profiles,
    data: &GameData,
    book: &gd_sim::skills::SkillBook,
    c: &Caster,
    loadout: Option<&gd_game_core::player::Loadout>,
    links: Option<&gd_game_core::weapon_pool::SkillLinks>,
    rules: Option<&CombatRules>,
    cb: &Combatant,
    row: usize,
) -> ArrayVec<HotStatic, SKILL_SLOTS> {
    use gd_game_core::casting::{SLOT_LEFT, SLOT_RIGHT, SLOT_ROW2, energy_potion, health_potion};
    use gd_sim::skill_tooltip::SkillTipCtx;
    let tags = data.tags();
    let ctx = SkillTipCtx {
        db: data.db,
        trees: data.skill_trees(),
        tags,
        book,
        player: rules.map(|r| (&r.0, &profiles[cb.profile])),
        pet_bonuses: &[],
    };
    let evade = gd_game_core::fixed_sym!(crate::evade::EVADE);
    let slot = |n: usize| c.slots.get(n).copied().flatten();
    let shown = HudSlot::SKILL.into_iter().map(|s| {
        let skill = match s {
            HudSlot::Evade => Some(evade),
            HudSlot::PriPotion => Some(health_potion()),
            HudSlot::SecPotion => Some(energy_potion()),
            HudSlot::PriSkill => slot(SLOT_LEFT),
            HudSlot::SecSkill => slot(SLOT_RIGHT),
            _ => slot(s.index() - HudSlot::Hot1.index() + row * SLOT_ROW2),
        };
        (s, skill)
    });
    let grants = loadout.map(|l| gd_sim::skills::item_skill_grants(data.db, &l.items));
    let mut out = ArrayVec::new();
    for (slot, skill) in shown {
        let Some(skill) = skill else { continue };
        let is_default = skill == evade || skill == health_potion() || skill == energy_potion();
        let level = book.level(skill);
        let gear = grants
            .as_deref()
            .map_or(0, |g| gd_sim::skills::granted_level(g, skill));
        // An unlearned slotted skill that worn gear or a form grants for a while (`Skill.grantedByItem`).
        let granted = !is_default
            && level == 0
            && loadout.is_some_and(|l| {
                let form = l
                    .granted
                    .iter()
                    .filter(|(g, _)| *g == skill)
                    .map(|(_, lv)| *lv)
                    .max()
                    .unwrap_or(0);
                gear.max(form) > 0
            });
        let learned = is_default || level > 0 || granted;
        let rec = data.db.get(skill.as_str());
        let class = rec.as_ref().map_or("", |r| r.class);
        out.push(HotStatic {
            slot,
            toggle: loadout.is_some_and(|l| l.skills.level(skill) > 0 || gear > 0)
                && gd_sim::skills::is_toggle(class),
            cost: if is_default {
                0.0
            } else {
                gd_sim::skill_tooltip::energy_cost(&ctx, skill.as_str(), granted)
            },
            weapons_ok: match (links, rec.as_ref()) {
                (Some(l), Some(rec)) => l.weapons_allow(data.db, rec, skill),
                _ => true,
            },
            charged: class.starts_with("Skill_WeaponPool_Charged")
                && class != "Skill_WeaponPool_ChargedFinale",
            skill,
            is_default,
            learned,
            energy: EnergyRule::of(class),
        });
    }
    out
}

/// A timed skill debuff's icon text (`PlayerStatusIcons::RefreshIcon` type 0): `ms / 1000 + 1` while under 3000 ms are
/// left and the total is known.
fn countdown_secs(left: f32, total: f32) -> Option<u8> {
    let ms = (left * 1000.0) as i32;
    (ms < 3000 && total > 0.0).then(|| (ms / 1000 + 1) as u8)
}

/// What an icon of the target's debuff strip is: an own skill, a received buff record or a DoT icon bitmap
/// ([`StripSeen`]).
#[derive(Clone, Copy, PartialEq)]
pub enum StripKey {
    Own(Sym),
    Buff(Sym),
    Dot(Sym),
}

#[derive(Default)]
pub struct StripSeen {
    target: Option<Entity>,
    keys: Vec<StripKey>,
    /// The last [`target_strip`] output and its inputs: the received buffs' change tick and count (their timers
    /// tick without a change tick, `gd_game_actors::skill_buffs::run_buffs`; an expiry only shrinks the list) and the
    /// afflictions' change tick.
    strip: Vec<(StripKey, gd_ui::status::TargetDebuff)>,
    src: (
        Option<anvil_ecs::change_detection::Tick>,
        usize,
        Option<anvil_ecs::change_detection::Tick>,
    ),
}

impl StripSeen {
    /// `PlayerStatusIcons::AddIcon` / `PlayerStatusIcons::AddDotIcon`: each update refreshes an icon in place (same
    /// skill / same duration-damage type), appends the new ones in the update's order ([`target_strip`]) and drops
    /// the ones gone, also across a target change (`PlayerStatusIcons::TickIcons`). PORT: a skill icon is keyed by
    /// its buff record, not the buff's object id; the dropped icons show one update less.
    fn retarget(&mut self, target: Option<Entity>) {
        if self.target != target {
            self.target = target;
            self.keys.retain(|k| matches!(k, StripKey::Dot(_)));
            self.src = Default::default();
            self.strip.clear();
        }
    }

    /// Orders [`Self::strip`] by [`Self::keys`] (a shown icon keeps its place; the new ones append in the
    /// update's order) and refreshes the keys.
    fn merge(&mut self) {
        let mut n = 0;
        for i in 0..self.keys.len() {
            if let Some(j) = self.strip[n..].iter().position(|e| e.0 == self.keys[i]) {
                self.strip.swap(n, n + j);
                self.keys.swap(n, i);
                n += 1;
            }
        }
        self.keys.truncate(n);
        self.keys.extend(self.strip[n..].iter().map(|e| e.0));
    }
}

/// The debuff strip of the target info widget in one update's order (`PlayerStatusIcons::Update`): the target's active
/// skills (its own: no `SkillBuff_Debuf` among a monster's), then its UI temp skill list, then the item skill list,
/// then its duration-damage types (normal DoTs in insertion order, then the fixed-damage ones, [`Afflictions::status`];
/// one icon per type, no text). The temp skill list holds the buffs received (`SkillManager::CreateRemoveSkillBuff`:
/// after every buff made or removed the list `SkillManager.tempSkillList` is rebuilt from the buff map's list;
/// PORT: creation order, not the engine's MSVC bucket order — display only); the strip takes its
/// `SkillBuff_Debuf`s without `hideFromUI` (`SkillBuff::IsTempTrackable`, `SkillBuff::LoadResources`). A debuff's icon
/// is its own record's `skillUpBitmapName` (the first of a list; `Skill::GetTrackableIcon` is empty for buffs, then
/// `SkillProfile::GetUpBitmapName(1)` of the buff's own profile): a debuff record without one shows nothing (the stock
/// pet auras of the Arcane Seal and the Elemental Seeker, item bleed vulnerabilities). A timed one under 3 s left shows
/// `ms / 1000 + 1` in red. Keys: [`StripKey`] (an own skill, the buff record, the DoT icon; [`StripSeen`]). The
/// active list (Game.dll `SkillManager::GetActiveSkillList`: list `SkillManager.activeSkillList` first) gets every own
/// skill set to a level above 0 (`Skill::SetSkillLevel` → `AddToActiveList`; received buffs and sub-skills are flagged
/// `Skill.notInActiveList` by `CreateSkillBuff` / `AddSubSkills` and stay off it), in load order: for a monster its
/// `skillName1..` with a level ([`gd_sim::actor::monster_skill_levels`]); the strip shows those that are
/// `SkillBuff_Debuf`s, untimed (stock: Ordarion `cult_h01`'s `ordarion_chaosdrain_buff`). A monster's temp list is its
/// [`ReceivedBuffs`](gd_game_core::skill_buffs::ReceivedBuffs) like the player's. The item skill list adds nothing in stock
/// data (no `itemSkillName` / augment skill is a `SkillBuff_Debuf`; their debuffs land on the hit target's temp list).
/// PORT: the order the buffs were made is the received-buff list (newest first) walked backwards; buffs removed earlier
/// do not count.
pub fn target_strip(
    db: &gd_formats::vfs::Database,
    monster: Option<&gd_game_core::monsters::Monster>,
    received: Option<&gd_game_core::skill_buffs::ReceivedBuffs>,
    afflictions: Option<&Afflictions>,
    dot_icons: &[Option<Sym>],
) -> Vec<(StripKey, gd_ui::status::TargetDebuff)> {
    let icon_of = |path: Sym| {
        static ICONS: gd_formats::arz::Side<Option<Sym>> = gd_formats::arz::Side::new();
        db.get_sym(path)
            .filter(|r| gd_game_core::skill_buffs::is_debuff(r) && !r.bool("hideFromUI"))
            .and_then(|r| {
                *ICONS.get_or_fresh(r, || {
                    r.str("skillUpBitmapName")
                        .and_then(|i| i.split(';').next())
                        .filter(|i| !i.is_empty())
                        .map(Sym::new)
                })
            })
    };
    let mut out: Vec<(StripKey, gd_ui::status::TargetDebuff)> = monster
        .and_then(|m| {
            db.get_sym(m.record)
                .map(|r| gd_sim::actor::monster_skill_levels(r, m.level))
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(skill, _)| {
            let icon = icon_of(skill)?;
            Some((
                StripKey::Own(skill),
                gd_ui::status::TargetDebuff { icon, secs: None },
            ))
        })
        .collect();
    use gd_ui::status::TargetDebuff;
    for b in received.into_iter().flat_map(|r| r.list.iter().rev()) {
        let Some(icon) = icon_of(b.buff) else {
            continue;
        };
        out.push((
            StripKey::Buff(b.buff),
            TargetDebuff {
                icon,
                secs: countdown_secs(b.left, b.total),
            },
        ));
    }
    let (mut afflicted, mut dots) = (Vec::new(), Vec::new());
    dot_icons_into(afflictions, dot_icons, &mut afflicted, &mut dots);
    for d in dots {
        let icon = d.icon;
        out.push((StripKey::Dot(icon), TargetDebuff { icon, secs: None }));
    }
    out
}

/// The sheet rows that only change with the profile, the first pet or the
/// DPS values, and the hot slots / merged rows derived from them. The row maps are rebuilt only
/// while the character window is open; the held inputs are the ones they were last built from,
/// so a change with the window closed rebuilds on the frame it opens.
#[derive(Default)]
pub struct SheetCache(
    /// The sheet's inputs: the player's and the pet's profile ([`Profiles::key`]), the
    /// DPS values, the last foes and the resistance reduction with the afflictions' change tick it
    /// was read at.
    Option<(
        (u32, u32),
        Option<(u32, u32)>,
        SheetDps,
        gd_sim::sheet::LastFoes,
        (
            Option<anvil_ecs::change_detection::Tick>,
            gd_sim::sheet::Reductions,
        ),
    )>,
    gd_sim::sheet::Rows<String>,
    gd_sim::sheet::Rows<gd_sim::sheet::RollValues>,
    gd_sim::sheet::ArmorBreakdown,
    /// The caster's hot slots the hotbar icons were built from.
    [Option<Sym>; SLOTS],
    /// Sheet rows + play stat rows (what `HudValues::stats` shows).
    gd_sim::sheet::Rows<String>,
    /// The play-stat values the stat rows were built from (the minute of play time, kills, champion
    /// kills, deaths, the rounded greatest damage dealt / taken).
    (u32, u32, u32, u32, i64, i64),
    HotCache,
);

fn publish_rows(dst: &mut gd_sim::sheet::Rows<String>, rows: &gd_sim::sheet::Rows<String>) {
    dst.retain(|k, _| rows.contains(k));
    for (k, v) in rows.iter() {
        match dst.get_mut(k) {
            Some(old) => {
                if old != v {
                    old.clone_from(v);
                }
            }
            None => dst.insert(k, v.clone()),
        }
    }
}

/// The page III Stats rows: the save's play stats plus this session's
/// (`PlayCounts::apply`), the greatest monster of the current difficulty
/// (`PlayCounts::greatest`), the worn items' levels.
fn stat_rows(
    data: &GameData,
    loaded: Option<&LoadedCharacter>,
    session: &gd_game::play_stats::PlayCounts,
    mode: Option<&gd_game_core::session::GameMode>,
    loadout: Option<&gd_game_core::player::Loadout>,
) -> gd_sim::sheet::Rows<String> {
    let mut ps = loaded.map(|c| c.0.stats.clone());
    if let Some(ps) = &mut ps {
        session.apply(ps);
    }
    let difficulty = mode.map_or(0, |m| m.0.difficulty);
    let st = gd_sim::sheet::SheetStats {
        play_seconds: ps.as_ref().map_or(session.play_seconds, |p| p.play_time),
        kills: ps.as_ref().map_or(session.kills, |p| p.kills),
        champion_kills: ps
            .as_ref()
            .map_or(session.champion_kills, |p| p.champion_kills),
        greatest_damage_dealt: ps.as_ref().map_or(session.greatest_damage_inflicted, |p| {
            p.greatest_damage_inflicted
        }),
        greatest_damage_taken: ps.as_ref().map_or(session.greatest_damage_received, |p| {
            p.greatest_damage_received
        }),
        deaths: ps.as_ref().map_or(session.deaths, |p| p.deaths),
        greatest_monster: session
            .greatest(loaded.map(|c| &c.0.stats), difficulty)
            .name
            .into_owned(),
        // `Player::GetItemLevel` divides by every attached item; `Item::Load` reads `itemLevel` with default 0.
        item_levels: loadout
            .map(|l| {
                l.items
                    .iter()
                    .map(|i| {
                        data.db
                            .get(&i.base_name)
                            .and_then(|r| r.f32("itemLevel"))
                            .unwrap_or(0.0)
                    })
                    .collect()
            })
            .unwrap_or_default(),
    };
    gd_sim::sheet::stat_rows(&st)
}

/// The character window's numbers (the profile's sheet, the DPS rows, the
/// skill bonus rows and the pet bonus rows) and the rollovers.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn sheet(
    profiles: &Profiles,
    cb: &Combatant,
    rules: &gd_sim::actor::Rules,
    dps: &SheetDps,
    data: &GameData,
    loadout: Option<&gd_game_core::player::Loadout>,
    pet: Option<&(
        u32,
        Vec<(anvil_platform::borrow::Cow<gd_formats::arz::Record>, usize)>,
        Vec<(anvil_platform::borrow::Cow<gd_formats::arz::Record>, usize)>,
    )>,
    reduction: &gd_sim::sheet::Reductions,
    foes: &gd_sim::sheet::LastFoes,
) -> (
    gd_sim::sheet::Rows<String>,
    gd_sim::sheet::Rows<gd_sim::sheet::RollValues>,
) {
    let (mut stats, rollovers) = gd_sim::sheet::numbers_and_rollovers(
        &profiles[cb.profile],
        rules,
        dps.number(),
        dps.attacks_per_second,
        &reduction.resistance,
        foes,
        dps.weapon_hands,
    );
    if let Some(l) = loadout {
        let (all, masteries) =
            gd_sim::skills::sheet_augments(data.db, data.skill_trees(), &l.items);
        stats.extend(gd_sim::sheet::augment_rows(all, masteries));
        fn refs<'a>(
            v: &'a [(anvil_platform::borrow::Cow<gd_formats::arz::Record>, usize)],
        ) -> Vec<(&'a gd_formats::arz::Record, usize)> {
            v.iter().map(|(r, li)| (&**r, *li)).collect()
        }
        stats.extend(gd_sim::sheet::pet_rows(
            data.db,
            &pet.map_or_else(Vec::new, |p| refs(&p.2)),
            &pet.map_or_else(Vec::new, |p| refs(&p.1)),
            pet.map(|p| &profiles[p.0]),
            rules,
        ));
    }
    use gd_sim::sheet::Row;
    for (n, sk) in [&dps.left, &dps.right].into_iter().enumerate() {
        if let Some((tag, _)) = sk {
            stats.insert([Row::ListSkillTag0, Row::ListSkillTag1][n], tag.clone());
            // `CharacterWindow::UpdatePage2`: red while the character's outgoing damage is reduced.
            let red = if reduction.damage { "^r" } else { "" };
            stats.insert(
                [Row::ListSkillDmg0, Row::ListSkillDmg1][n],
                format!(red, SheetDps::hit_text(dps.hits[n])),
            );
        }
    }
    // The Weapon Damage row (`CharacterWindow::CombineHandDamage`'s rounded pair): `IntFormat` only when both ends
    // are equal; unlike the skill rows it has no "min is 0" case.
    let (lo, hi) = dps.weapon_hit;
    stats.insert(Row::ListAvgDmg, gd_sim::sheet::dash(lo, hi, ""));
    (stats, rollovers)
}

/// The duration-damage / debuff / crowd-control types with seconds left,
/// one icon per bitmap, written into `v` (none without afflictions).
fn dot_icons_into(
    a: Option<&Afflictions>,
    icons: &[Option<Sym>],
    scratch: &mut Vec<(gd_sim::attributes::CombatType, f32, i32)>,
    v: &mut Vec<DotIcon>,
) {
    v.clear();
    let Some(a) = a else { return };
    a.status_detail(scratch);
    for &(ty, secs, magnitude) in scratch.iter() {
        let Some(icon) = icons[ty as usize - 1] else {
            continue;
        };
        match v.iter_mut().find(|x| x.icon == icon) {
            Some(x) => x.left = x.left.max(secs),
            None => v.push(DotIcon {
                icon,
                left: secs,
                ty,
                magnitude,
            }),
        }
    }
}
