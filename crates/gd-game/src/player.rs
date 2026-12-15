//! The player systems: profile rebuilds, effective skills and item toggles.
use crate::prelude::*;
use gd_formats::save::gdc::Gdc;
use gd_game_core::combat::Combatant;
use gd_game_core::data::GameData;
use gd_game_core::player::{
    EffectiveSkills, ItemToggles, Loadout, Player, PlayerSet, ProfileDirty, SpawnData,
    player_record, skill_book_from_save,
};
use gd_game_core::progress::{LeveledUp, PlayerProgress};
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
    profiles: &mut Profiles,
    data: &GameData,
    rules: &gd_sim::actor::Rules,
    loadout: Loadout,
    level: i32,
) -> Option<(Player, Combatant, Loadout)> {
    let profile = loadout.profile(data, rules, level)?;
    let radius = gd_game_core::combat::get_radius(data.db.get(player_record(loadout.female)), 0.5);
    Some((Player, profiles.combatant(profile, radius), loadout))
}

/// `gdc` None: a new character of sex `female_default`. None when the profile cannot be built.
pub fn spawn_data(
    profiles: &mut Profiles,
    data: &GameData,
    rules: &gd_sim::actor::Rules,
    gdc: Option<&Gdc>,
    female_default: bool,
    unlock: impl FnOnce(&mut SkillBook),
) -> Option<SpawnData> {
    // `Character::Load`: header byte = `GetGender() == 1` (male).
    let female = gdc.map_or(female_default, |g| g.header.sex == 0);
    let level = gdc.map_or(1, |g| g.bio.level as i32);
    let mut skills = skill_book_from_save(data.db, gdc);
    unlock(&mut skills);
    let loadout = Loadout::from_save(data.db, &rules.levels, gdc, female, skills);
    let equipment = gd_game_core::player::worn_looks(data.db, gdc, female);
    Some(SpawnData {
        female,
        equipment,
        bundle: player_bundle(profiles, data, rules, loadout, level)?,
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
        let book = loadout.effective_skills(data.db, data.skill_trees());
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
/// Every item skill removed is stopped: a summon's stop kills its pets ([`crate::pets::StopSummonSkill`]); one on
/// cooldown is stored with its time left (`SkillManager::StoreSkillCooldown`, [`Caster::stored_cooldowns`]) and
/// the cooldown stops running until the skill is granted again, when `Skill::ReplaceCooldownTime` restores it
/// (the game's list is cleared by neither death nor `ImDead`).
/// PORT: pets are known by their summon record, not the skill object, so a record also granted by another
/// worn item (or learned) keeps its pets.
#[allow(clippy::type_complexity)] // the engine system params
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
        let now: Vec<(Sym, u32)> = loadout.item_toggles().collect();
        let sets = gd_sim::items::sets::worn_sets(data.db, &loadout.items);
        // `item_granted` lists each skill once.
        let mut skills: Vec<Sym> = loadout
            .item_granted
            .iter()
            .map(|g| g.skill)
            .filter(|s| loadout.skills.level(*s) == 0)
            .collect();
        skills.sort_unstable();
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
            &gd_sim::items::sets::set_skills(data.db, &loadout.items),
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
                if let (Some(c), Some(r)) = (caster.as_mut(), data.db.get_sym(s)) {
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
            // `SkillManager::RemoveItemSkills` → `StoreSkillCooldown`: a skill on cooldown keeps its time left and
            // total (by skill name) until it is granted again; the cooldown does not run meanwhile.
            if let Some(c) = caster.as_mut()
                && let Some((left, total)) = c.cooldowns.take_running(s)
            {
                match c.stored_cooldowns.iter_mut().find(|k| k.0 == s) {
                    Some(k) => (k.1, k.2) = (left, total),
                    None => c.stored_cooldowns.push((s, left, total)),
                }
            }
        }
        // `SkillManager::AddItemSkills`: a skill granted again takes its stored entry out and, with time left,
        // `Skill::ReplaceCooldownTime(left, total)`.
        if let Some(c) = caster.as_mut()
            && !c.stored_cooldowns.is_empty()
        {
            for &s in skills
                .iter()
                .filter(|s| !current.2.contains(s) || regranted.contains(s))
            {
                if let Some(i) = c.stored_cooldowns.iter().position(|k| k.0 == s) {
                    let (_, left, total) = c.stored_cooldowns.swap_remove(i);
                    c.cooldowns.replace_longer(s, left, total);
                }
            }
        }
        current.0 = now;
        current.1 = sets;
        current.2 = skills;
    }
}

/// The current value of a resource kept as the same fraction of its new maximum (`CharacterBio::Update`: the ratio
/// to the last refresh's maximum is 1 when that was ~0).
pub(crate) fn rescaled(current: f32, old_max: f32, new_max: f32) -> f32 {
    let ratio = if old_max > 1e-4 {
        current / old_max
    } else {
        1.0
    };
    new_max * ratio
}

/// Rebuilds the profile of a [`ProfileDirty`] player. Current life and energy follow `CharacterBio::UpdateResources`
/// and `CharacterBio::Update`: the same fraction of the new maximum when the percent modifier
/// (`characterLifeModifier` / `characterManaModifier`) changed, else as they are (a flat change of the maximum: gear,
/// attribute points), held to the new maximum. A level-up (`Character::ReceiveExperience`: the bio's reload flag)
/// sets life to the new maximum (energy: [`crate::loot::refill_energy`]).
#[inline(never)]
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn rebuild_profile(
    mut profiles: ResMut<Profiles>,
    mut commands: Commands,
    data: Res<GameData>,
    rules: Res<CombatRules>,
    areas: Res<crate::challenge_areas::ChallengeAreas>,
    progress: Option<Res<PlayerProgress>>,
    mut leveled: MessageReader<LeveledUp>,
    mut q: Query<
        (
            Entity,
            &Loadout,
            &mut Combatant,
            Option<&mut gd_game_core::skill_buffs::ReceivedBuffs>,
            Option<&crate::challenge_areas::AreaRules>,
            Option<&gd_game_core::weapon_pool::PoolCharges>,
            Option<&mut gd_game_core::casting::Caster>,
            Option<&gd_game_core::weapon_pool::SkillLinks>,
        ),
        With<ProfileDirty>,
    >,
    devotion: Option<Res<crate::devotion::DevotionState>>,
    inventory: Option<Res<gd_game_core::inventory::Inventory>>,
) {
    for (e, loadout, mut cb, mut auras, area, charges, mut caster, links) in &mut q {
        commands.entity(e).try_strip::<ProfileDirty>();
        let level = progress
            .as_ref()
            .map_or(profiles[cb.profile].level, |p| p.progress.level);
        let rules = area.map_or(&rules.0, |a| areas.rules_of(*a));
        // The player's own aura is a `SkillBuff` on it (`Skill_BuffRadius::Update` adds the caster to its targets;
        // `Skill_BuffRadius::TargetResult`), counted through its skill stats: one buff per name per holder
        // (`CreateUpdateSkillBuff`), so another caster's of that name replaces the player's own when its level +
        // modifiers' levels + devotion level exceed it. The own aura keeps its penalty store while displaced,
        // even after the received buff expires, until a pulse lands; a tie keeps the buff already there.
        let trees = data.skill_trees();
        let mut own = crate::auras::player_emissions(
            data.db,
            loadout,
            &loadout.effective_skills(data.db, trees),
            links,
            devotion.as_deref(),
        );
        own.retain(|e| !e.debuf);
        if let Some(a) = auras.as_deref_mut() {
            a.suppressed_self_auras
                .retain(|b| own.iter().any(|o| o.buff == *b));
            for b in &a.list {
                if own.iter().any(|o| o.buff == b.buff)
                    && own.iter().filter(|o| o.buff == b.buff).all(|o| {
                        b.outranks(gd_game_core::skill_buffs::ReceivedBuff::strength_of(
                            o.level_index,
                            o.mods,
                            o.devotion,
                        ))
                    })
                    && !a.suppressed_self_auras.contains(&b.buff)
                {
                    a.suppressed_self_auras.push(b.buff);
                }
            }
        }
        let kept;
        let replaced = auras
            .as_deref()
            .map_or(&[][..], |a| a.suppressed_self_auras.as_slice());
        let auras = match auras.as_deref() {
            Some(a) if a.list.iter().any(|b| own.iter().any(|o| o.buff == b.buff)) => {
                let mut k = a.clone();
                k.list.retain(|b| {
                    if !own.iter().any(|o| o.buff == b.buff) {
                        return true;
                    }
                    replaced.contains(&b.buff)
                });
                kept = k;
                Some(&kept)
            }
            other => other,
        };
        let Some(p) = loadout.profile_with(
            &data,
            rules,
            level,
            auras,
            charges,
            replaced,
            inventory.as_deref().map(|i| &i.infos),
        ) else {
            continue;
        };
        let (old, new) = (&profiles[cb.profile].sheet, &p.sheet);
        let mut life = if new.life_modifier != old.life_modifier {
            rescaled(cb.life, old.life, new.life)
        } else {
            cb.life
        };
        if let Some(c) = caster.as_mut() {
            let c = c.bypass_change_detection();
            // A new caster holds `f32::MAX` until its first regen tick caps it.
            if new.energy_modifier != old.energy_modifier {
                c.energy = rescaled(c.energy.min(old.energy), old.energy, new.energy);
            }
        }
        if leveled.read().fold(false, |up, l| up | (l.player == e)) {
            life = new.life;
        }
        let life = life.min(new.life);
        profiles.replace(&mut cb.profile, p);
        cb.life = life;
    }
}
