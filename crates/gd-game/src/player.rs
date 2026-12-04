//! The player systems: profile rebuilds, effective skills and item toggles.
use crate::prelude::*;
use gd_formats::save::gdc::Gdc;
use gd_game_core::combat::Combatant;
use gd_game_core::data::GameData;
use gd_game_core::player::{
    EffectiveSkills, ItemToggles, Loadout, Player, PlayerSet, ProfileDirty, SpawnData,
    player_record, skill_book_from_save,
};
use gd_game_core::progress::PlayerProgress;
use gd_game_core::rules::CombatRules;
use gd_sim::skills::SkillBook;

pub struct PlayerStatePlugin;

impl Plugin for PlayerStatePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                rebuild_profile.run_if(resource_exists::<gd_game_core::rules::CombatRules>),
                loadout_changes,
            )
                .after(PlayerSet),
        );
    }
}

/// The gameplay components of the player entity: the marker, its loadout and its combat state (profile at
/// `level`, full life, `Actor::GetRadius`). None when the profile cannot be built.
pub fn player_bundle(
    data: &GameData,
    rules: &gd_sim::actor::Rules,
    loadout: Loadout,
    level: i32,
) -> Option<(Player, Combatant, Loadout)> {
    let profile = loadout.profile(data, rules, level)?;
    let radius = gd_game_core::combat::get_radius(data.db.get(player_record(loadout.female)), 0.5);
    Some((
        Player,
        Combatant::new(alloc::sync::Arc::new(profile), radius),
        loadout,
    ))
}

/// `gdc` None: a new character of sex `female_default`. None when the profile cannot be built.
pub fn spawn_data(
    data: &GameData,
    rules: &gd_sim::actor::Rules,
    gdc: Option<&Gdc>,
    female_default: bool,
    unlock: impl FnOnce(&mut SkillBook),
) -> Option<SpawnData> {
    // `Character::Load`: header byte = `GetGender() == 1` (male).
    let female = gdc.map_or(female_default, |g| g.header.sex == 0);
    let level = gdc.map_or(1, |g| g.bio.level as i32);
    let mut skills = skill_book_from_save(&data.db, gdc);
    unlock(&mut skills);
    let loadout = Loadout::from_save(&data.db, &rules.levels, gdc, female, skills);
    let equipment = loadout
        .items
        .iter()
        .map(|i| gd_sim::items::illusion::look_record(i).to_owned())
        .collect();
    Some(SpawnData {
        female,
        equipment,
        bundle: player_bundle(data, rules, loadout, level)?,
    })
}

/// The effective skills of a changed loadout, then its unequipped toggles.
fn loadout_changes(
    mut s: ParamSet<(
        (
            Commands,
            Res<GameData>,
            Query<
                (Entity, &Loadout, Option<&mut EffectiveSkills>),
                (With<Player>, Changed<Loadout>),
            >,
        ),
        (
            Commands,
            Res<GameData>,
            Query<
                (
                    Entity,
                    Option<&Transform>,
                    &mut Loadout,
                    Option<&mut ItemToggles>,
                    Option<&mut gd_game_core::casting::Caster>,
                ),
                (With<Player>, Changed<Loadout>),
            >,
        ),
    )>,
) {
    let (a0, a1, a2) = s.p0();
    derive_effective_skills(a0, a1, a2);
    let (a0, a1, a2) = s.p1();
    unequipped_toggles(a0, a1, a2);
}

/// Also adds [`EffectiveSkills`] to a newly spawned player.
pub fn derive_effective_skills(
    mut commands: Commands,
    data: Res<GameData>,
    mut q: Query<
        (Entity, &Loadout, Option<&mut EffectiveSkills>),
        (With<Player>, Changed<Loadout>),
    >,
) {
    for (e, loadout, current) in &mut q {
        let book = loadout.effective_skills(&data.db, &data.skill_trees());
        match current {
            Some(mut c) => {
                if !c.0.same(&book) {
                    c.0 = book;
                }
            }
            None => {
                commands.entity(e).put(EffectiveSkills(book));
            }
        }
    }
}

/// An item toggle whose item comes off (`SkillManager::RemoveItemSkills`): one that was on starts its cooldown
/// (`Skill::StartCooldown`, no character part) and stops (`skillDeactivatedSound`); its off / dispelled state
/// goes with the skill object, and a new item skill starts off, then on at the next update (`AutoActivateNow`).
/// A set's toggle still granted after its piece count changed is removed and granted again the same way
/// (`ItemSet::SkillAugmentInstall` / `SkillAugmentRemove`); dormant in stock.
///
/// Every item skill removed is stopped: a summon's stop kills its pets ([`crate::pets::StopSummonSkill`]).
/// PORT: pets are known by their summon record, not the skill object, so a record also granted by another
/// worn item (or learned) keeps its pets.
#[allow(clippy::type_complexity)]
pub fn unequipped_toggles(
    mut commands: Commands,
    data: Res<GameData>,
    mut q: Query<
        (
            Entity,
            Option<&Transform>,
            &mut Loadout,
            Option<&mut ItemToggles>,
            Option<&mut gd_game_core::casting::Caster>,
        ),
        (With<Player>, Changed<Loadout>),
    >,
) {
    for (e, tf, mut loadout, current, caster) in &mut q {
        let now = loadout.item_toggles(&data.db);
        let sets = gd_sim::items::sets::worn_sets(&data.db, &loadout.items);
        let mut skills: Vec<Sym> = gd_sim::skills::item_skill_grants(&data.db, &loadout.items)
            .into_iter()
            .map(|g| g.skill)
            .filter(|s| loadout.skills.level(*s) == 0)
            .collect();
        skills.sort_unstable();
        skills.dedup();
        let Some(mut current) = current else {
            commands.entity(e).try_put(ItemToggles(now, sets, skills));
            continue;
        };
        if current.0 == now && current.1 == sets && current.2 == skills {
            continue;
        }
        let regranted = gd_sim::items::sets::regranted_set_skills(
            &current.1,
            &sets,
            &gd_sim::items::sets::set_skills(&data.db, &loadout.items),
        );
        let kept_again = |s: Sym| now.iter().any(|n| n.0 == s) && regranted.contains(&s);
        let gone: Vec<(Sym, u32)> = current
            .0
            .iter()
            .filter(|&&(s, _)| {
                (!now.iter().any(|n| n.0 == s) || kept_again(s)) && loadout.skills.level(s) == 0
            })
            .copied()
            .collect();
        let mut caster = caster;
        for &(s, level) in &gone {
            let was_on = !loadout.skills.switched_off(s);
            if was_on {
                if let (Some(c), Some(r)) = (caster.as_mut(), data.db.get(s.as_str())) {
                    let li = level.max(1) as usize - 1;
                    let cd = crate::casting::cooldown_for(r, li, &[], 0.0);
                    c.cooldowns.start(s, cd, 1);
                }
                if let Some(pak) = crate::combat_sounds::deactivate(&data, s) {
                    commands.write_message(gd_game_core::visuals::PlaySound {
                        pak,
                        at: tf.map(|t| t.translation),
                    });
                }
            }
            debug!("item toggle {s} gone with its item (was on: {was_on})");
        }
        if gone.iter().any(|(s, _)| {
            loadout.skills.inactive.contains(s) || loadout.skills.dispelled.contains(s)
        }) {
            for (s, _) in &gone {
                loadout.skills.inactive.remove(s);
                loadout.skills.dispelled.remove(s);
            }
        }
        // A regranted set toggle is a new item skill: off until the next update's auto toggle.
        for &(s, _) in gone.iter().filter(|g| kept_again(g.0)) {
            loadout.skills.inactive.insert(s);
        }
        loadout.skills.touched();
        for &s in current
            .2
            .iter()
            .filter(|s| !skills.contains(s) || regranted.contains(s))
        {
            debug!("item skill {s} gone with its item: stopped");
            commands.write_message(crate::pets::StopSummonSkill { owner: e, skill: s });
        }
        current.0 = now;
        current.1 = sets;
        current.2 = skills;
    }
}

/// Life keeps its fraction of the maximum.
#[inline(never)]
pub fn rebuild_profile(
    mut commands: Commands,
    data: Res<GameData>,
    rules: Res<CombatRules>,
    progress: Option<Res<PlayerProgress>>,
    mut q: Query<
        (
            Entity,
            &Loadout,
            &mut Combatant,
            Option<&gd_game_core::skill_buffs::ReceivedBuffs>,
            Option<&crate::challenge_areas::AreaRules>,
            Option<&gd_game_core::weapon_pool::PoolCharges>,
        ),
        With<ProfileDirty>,
    >,
) {
    for (e, loadout, mut cb, auras, area, charges) in &mut q {
        commands.entity(e).try_strip::<ProfileDirty>();
        let level = progress
            .as_ref()
            .map_or(cb.profile.level, |p| p.progress.level);
        // In a challenge area: its mutators.
        let rules = area.map_or(&rules.0, |a| &a.0);
        let Some(p) = loadout.profile_with(&data, rules, level, auras, charges) else {
            continue;
        };
        let frac = cb.life / cb.profile.sheet.life.max(1.0);
        cb.profile = alloc::sync::Arc::new(p);
        cb.life = (frac * cb.profile.sheet.life).max(1.0);
    }
}
