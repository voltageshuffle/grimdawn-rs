use super::*;

/// Level of a pet skill: the owner's pet modifier unlocking it, else the
/// pet record's own `skillLevel{n}`.
pub(super) fn modifier_levels(data: &GameData, loadout: &Loadout) -> Vec<(Sym, u32)> {
    let book = loadout.effective_skills(data.db, data.skill_trees());
    book.skills
        .iter()
        .filter_map(|(s, _)| {
            let r = data.db.get_sym(*s)?;
            if r.class != "SkillSecondary_PetModifier" {
                return None;
            }
            let lvl = book.effective_level(data.db, *s);
            if lvl == 0 {
                return None;
            }
            Some((Sym::new(r.str("petSkillName")?), lvl))
        })
        .chain(book.gear_pet_mods.iter().cloned())
        .collect()
}

#[allow(clippy::too_many_arguments)] // ECS system params, one per input
pub(super) fn spawn_pets(
    mut profiles: ResMut<Profiles>,
    mut commands: Commands,
    mut events: MessageReader<SpawnPet>,
    rules: Res<CombatRules>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    owners: Query<(
        &Transform,
        &Loadout,
        Option<&PetStances>,
        Option<&gd_game_core::weapon_pool::SkillLinks>,
        Option<&gd_game_core::skill_buffs::ReceivedBuffs>,
    )>,
    mut pets: Query<(Entity, &Pet, &mut Combatant, &mut Character), Without<Dead>>,
    targets: Query<
        (
            &Transform,
            Option<&gd_game_core::monsters::Monster>,
            Option<&Pet>,
        ),
        Without<Dead>,
    >,
    nav: Res<Nav>,
    time: Res<Time>,
    mut assets: crate::creature::Spawner,
) {
    for ev in events.read() {
        let db = assets.data.db;
        let Some(rec) = db.get_sym(ev.skill) else {
            continue;
        };
        let Ok((otf, loadout, stances, links, owner_buffs)) = owners.get(ev.owner) else {
            continue;
        };
        // The pet object placement measures (`Skill::PreLoadPet`): the level's `spawnObjects`.
        let Some(base_rec) = rec
            .strs_iter("spawnObjects")
            .nth(ev.level_index)
            .or_else(|| rec.strs_iter("spawnObjects").last())
        else {
            continue;
        };
        // `KillExtraPets`: after the new pet joins, the oldest live pets of this skill beyond `GetPetLimit`
        // (0 = unlimited) die through `KillMe(overkillOnDismiss)`. The new pet is not spawned yet: kill while
        // `old + 1 > limit`.
        // `Skill_SpawnQuestPet::SpawnPet`: every unreleased pet of the owner's quest pen is released alive first
        // (`UnJoinLeader(false)`). PORT: `questPetVector` is taken empty (no stock skill sets it).
        let quest = rec.class == "Skill_SpawnQuestPet";
        // `Skill::GetPetLimit`: the modifier-summed `petLimit` / `petBurstSpawn`.
        let summon_mods: Vec<(&gd_formats::arz::Record, usize)> = links
            .map(|l| {
                l.mods_of(ev.skill)
                    .iter()
                    .filter_map(|(m, ml)| assets.data.db.get_sym(*m).map(|r| (r, *ml)))
                    .collect()
            })
            .unwrap_or_default();
        let limit = gd_sim::skills::pet_limit(rec, ev.level_index, &summon_mods).max(0.0) as usize;
        let burst =
            gd_sim::skills::summed_attribute(rec, ev.level_index, &summon_mods, "petBurstSpawn");
        let mut mine: Vec<(Entity, f32)> = pets
            .iter()
            .filter(|(_, p, ..)| p.owner == ev.owner && p.summon == ev.skill && !p.quest && !quest)
            .map(|(e, p, ..)| (e, p.spawned_at))
            .collect();
        // Where and how many: a `Skill_TargetedSpawnPet` packs its summons around the target / point, hit spawners
        // around what they hit, `Skill_SpawnPet` around the owner.
        let target = ev
            .target
            .and_then(|t| targets.get(t).ok())
            .map(|(t, m, p)| {
                let r = m
                    .map(|m| m.record)
                    .or(p.map(|p| p.record))
                    .and_then(|r| assets.data.db.get_sym(r));
                (t.translation, gd_game_core::pets::placement::extents(r))
            });
        let base = assets.data.db.get(base_rec);
        let spots: Vec<Vec3> = if rec.class == "Skill_TargetedSpawnPet" {
            super::placement::targeted_spots(
                assets.data.db,
                &nav,
                rec,
                burst,
                base,
                &super::placement::Aim {
                    caster: otf.translation,
                    point: ev.point,
                    target,
                },
            )
        } else if super::placement::spawns_on_hit(rec.class) {
            super::placement::hit_spots(assets.data.db, &nav, rec, burst, base, ev.point, target)
        } else {
            let count = gd_game_core::pets::placement::spawn_pet_count(
                rec.class,
                limit as u32,
                mine.len() as u32,
                burst.max(0.0) as u32,
            );
            if count == 0 {
                continue;
            }
            // The player's `GetExtents`: its record's `pathingSize` (Small).
            let radii = super::placement::spawn_pet_radii(rec.class, 0.5, base);
            let mut set = super::placement::spawn_pet_set(&nav, otf.translation, radii, count);
            // `GetNewCasterCoords`: the caster keeps its place, the first point is dropped.
            if !set.is_empty() {
                set.remove(0);
            }
            if quest {
                let y = nav.0.ground((ev.point + 2.0 * Vec3::Y).to_array());
                let at = ev.point.with_y(y.unwrap_or(ev.point.y));
                set.iter_mut().for_each(|s| *s = at);
            }
            set
        };
        if spots.is_empty() {
            continue;
        }
        if quest {
            for (e, p, mut cb, _) in &mut pets {
                if p.owner == ev.owner && p.quest {
                    release_quest_pet(&mut commands, e, &mut cb);
                }
            }
        }
        mine.sort_by(|a, b| a.1.total_cmp(&b.1));
        let names = |m: Option<&SymMap<Vec<(Sym, usize)>>>| {
            m.and_then(|m| m.get(&ev.skill))
                .map(|v| v.iter().map(|s| s.0).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let learned = names(links.map(|l| &l.secondaries));
        let gear = names(links.map(|l| &l.item_secondaries));
        // What every summon of this cast shares: the level, the owner's pet bonuses, the time to live and the
        // owner's pet modifier levels.
        let level = progress.as_ref().map_or(1, |p| p.progress.level).max(1);
        let data = *assets.data;
        let owner_bonuses = pet_bonuses_with(&data, loadout, owner_buffs);
        // `Skill_SpawnPet::SpawnPet` → `Monster::SetLifetime`.
        let ttl_mods: Vec<(Sym, usize, bool)> = links
            .map(|l| {
                l.mods_of(ev.skill)
                    .iter()
                    .map(|&(m, li)| {
                        (
                            m,
                            li,
                            loadout
                                .skills
                                .skills
                                .iter()
                                .any(|&(s, lv)| lv > 0 && s == m),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let time_to_live = spawn_time_to_live(assets.data.db, rec, ev.level_index, &ttl_mods);
        let mods = modifier_levels(&assets.data, loadout);
        for at in spots {
            // Each summon picks its record (`SpawnPet` per point).
            let pet_rec = gd_sim::skills::spawn_object(
                assets.data.db,
                rec,
                ev.level_index,
                links.map_or(&[][..], |l| l.mods_of(ev.skill)),
                &learned,
                &gear,
                |n| gd_game_core::rng::u32(0..n),
            )
            .unwrap_or(base_rec);
            let mut gone = Vec::new();
            while limit > 0 && mine.len() >= limit {
                let (old, _) = mine.remove(0);
                if let Ok((_, pet, mut cb, mut ch)) = pets.get_mut(old) {
                    dismiss(
                        &mut commands,
                        old,
                        pet.overkill_on_dismiss,
                        &mut cb,
                        &mut ch,
                    );
                }
                gone.push(old);
            }
            let mini = rec.class == "Skill_SpawnMiniPet";
            let mini_limit = assets.data.engine().mini_pet_limit;
            if mini && mini_limit > 0 {
                let mut minis: Vec<(Entity, f32)> = pets
                    .iter()
                    .filter(|(e, p, ..)| p.owner == ev.owner && p.mini && !gone.contains(e))
                    .map(|(e, p, ..)| (e, p.spawned_at))
                    .collect();
                minis.sort_by(|a, b| a.1.total_cmp(&b.1));
                while minis.len() >= mini_limit {
                    let (old, _) = minis.remove(0);
                    if let Ok((_, pet, mut cb, mut ch)) = pets.get_mut(old) {
                        dismiss(
                            &mut commands,
                            old,
                            pet.overkill_on_dismiss,
                            &mut cb,
                            &mut ch,
                        );
                    }
                }
            }
            let Some(prec) = db.get(pet_rec) else {
                continue;
            };
            let bonuses = bonuses_for(&owner_bonuses, prec);
            let bonuses: Vec<_> = bonuses.iter().map(|(r, li)| (&**r, *li)).collect();
            let Some(profile) = gd_sim::actor::monster_with(
                assets.data.db,
                &rules.0,
                Sym::new(prec.name),
                level,
                gd_sim::actor::Side::Pet,
                &bonuses,
            ) else {
                continue;
            };
            let tf = Transform::from_translation(at).with_rotation(otf.rotation);
            let Some(e) = crate::creature::spawn(
                &mut commands,
                &mut assets,
                tf,
                pet_rec,
                gd_game_core::rng::u32(..),
            ) else {
                continue;
            };
            let lvl = level as f32;
            // Only a skill in the pet's loaded slots has a level (`SkillSecondary_PetModifier::UpdatePetSkill` finds it
            // by name in the pet's skill manager).
            let skill_level = |i: usize, name: &str| {
                if i == 0 {
                    0
                } else {
                    gd_sim::skills::pet_skill_level(prec, i, Sym::new(name), lvl, &mods)
                }
            };
            let mut primary = None;
            let mut auras = Vec::new();
            let mut levels = Vec::new();
            for (i, name) in gd_sim::skills::loaded_skills(prec) {
                let l = skill_level(i, name);
                levels.push((Sym::new(name), l));
                let Some(r) = assets.data.db.get(name) else {
                    continue;
                };
                if l > 0 && r.class == "Skill_BuffAttackRadiusToggled" {
                    auras.push(gd_game_core::casting::DamageAura::new(
                        r,
                        Sym::new(name),
                        (l - 1) as usize,
                        false,
                    ));
                }
                let k = kind_of(r);
                if l > 0
                    && primary.is_none()
                    && matches!(k, Kind::Projectile | Kind::TargetRadius | Kind::Weapon)
                {
                    primary = Some(PetAttack::of(
                        r,
                        Sym::new(name),
                        (l - 1) as usize,
                        k,
                        if k == Kind::Weapon {
                            0.0
                        } else {
                            crate::casting::skill_range(&assets.data, r)
                        },
                    ));
                }
            }
            if !auras.is_empty() {
                commands
                    .entity(e)
                    .put(gd_game_core::casting::DamageAuras(auras));
            }
            if let Some(a) = crate::autocast::SkillAutocasts::of(assets.data.db, &levels) {
                commands.entity(e).put(a);
            }
            // Self buffs (`Monster::InitSkillsInController`): those among `buffSelf{,2,3}SkillName` it has; its AI
            // uses them. No stock pet has a timed one.
            let has_level =
                |name: &str| skill_level(gd_sim::skills::loaded_skill_slot(prec, name), name);
            let mut buff_self = Vec::new();
            for k in [
                "buffSelfSkillName",
                "buffSelf2SkillName",
                "buffSelf3SkillName",
            ] {
                let Some(name) = prec.str(k) else { continue };
                let l = has_level(name);
                let Some(r) = assets.data.db.get(name).filter(|_| l > 0) else {
                    continue;
                };
                if gd_sim::skills::is_toggle(r.class) && r.class != "Skill_BuffAttackRadiusToggled"
                {
                    buff_self.push((Sym::new(name), (l - 1) as usize, true));
                } else if kind_of(r) == Kind::Buff {
                    buff_self.push((Sym::new(name), (l - 1) as usize, false));
                }
            }
            // Initial toggles go on at once (`ControllerMonsterStateStartup::UseInitialSkillIfSet`); damaging ones
            // are on above.
            let mut toggled = Vec::new();
            let mut initial_casts = Vec::new();
            for k in ["initialSkillName", "initial2SkillName"] {
                let Some(name) = prec.str(k) else { continue };
                let l = has_level(name);
                let Some(r) = assets.data.db.get(name).filter(|_| l > 0) else {
                    continue;
                };
                if gd_sim::skills::is_toggle(r.class) {
                    if r.class != "Skill_BuffAttackRadiusToggled" {
                        toggled.push((Sym::new(name), (l - 1) as usize));
                    }
                } else if kind_of(r) != Kind::Unsupported {
                    initial_casts.push((Sym::new(name), (l - 1) as usize));
                }
            }
            let buff_other = prec.str("buffOtherSkillName").and_then(|name| {
                let l = has_level(name);
                let r = assets.data.db.get(name).filter(|_| l > 0)?;
                let li = (l - 1) as usize;
                let inner = gd_sim::skills::profile_name(r).unwrap_or(name);
                let secs = assets.data.db.get(inner).map_or(0.0, |b| {
                    gd_game_core::casting::level_f(b, "skillActiveDuration", li)
                });
                (secs > 0.0).then(|| (Sym::new(name), li, Sym::new(inner), secs))
            });
            // `dyingSkillName` (`StartDyingSkill`).
            let dying = prec
                .str("dyingSkillName")
                .filter(|n| !n.is_empty())
                .and_then(|name| {
                    let l = has_level(name).max(1);
                    let r = assets.data.db.get(name)?;
                    let k = kind_of(r);
                    (!matches!(k, Kind::Unsupported | Kind::Beam | Kind::Toggle))
                        .then(|| (Sym::new(name), (l - 1) as usize, k))
                });
            let mut specials = Vec::new();
            for [skill_key, timeout_key, chance_key, delay_key, range_key] in
                crate::monster_skills::SPECIAL_KEYS[..3].iter().copied()
            {
                let Some(name) = prec.str(skill_key) else {
                    continue;
                };
                let l = skill_level(gd_sim::skills::loaded_skill_slot(prec, name), name);
                let Some(r) = assets.data.db.get(name) else {
                    continue;
                };
                let k = kind_of(r);
                if l == 0 || k == Kind::Unsupported {
                    continue;
                }
                specials.push(PetAttack {
                    // `Monster::InitSkillsInController`: chance, delay and timeout from the pet record (0 when
                    // missing); the delay left starts at 0, the timeout left at the timeout.
                    chance: prec.f32(chance_key).unwrap_or(0.0),
                    band: {
                        let f = |k: &str| prec.f32(k).unwrap_or(0.0);
                        match prec.str(range_key).unwrap_or("") {
                            "ShortRange" => Some((f("shortRangeMin"), f("shortRangeMax"))),
                            "MediumRange" => Some((f("mediumRangeMin"), f("mediumRangeMax"))),
                            "LongRange" => Some((f("longRangeMin"), f("longRangeMax"))),
                            _ => None,
                        }
                    },
                    // The record's delay, no floor: `ChooseBestSkill` rolls only at the engine's moments
                    // (`pet_ai`), not every frame.
                    delay: prec.f32(delay_key).unwrap_or(0.0),
                    timer: 0.0,
                    timeout: prec.f32(timeout_key).unwrap_or(0.0),
                    ..PetAttack::of(
                        r,
                        Sym::new(name),
                        (l - 1) as usize,
                        k,
                        crate::casting::skill_range(&assets.data, r),
                    )
                });
            }
            info!(
                "pet {} level {level}: life {:.0}, primary {:?}, specials {:?}, self buffs {:?}",
                pet_rec.rsplit('/').next().unwrap_or(""),
                profile.sheet.life,
                primary.as_ref().map(|p| &p.skill),
                specials
                    .iter()
                    .map(|s| (&s.skill, s.level_index + 1))
                    .collect::<Vec<_>>(),
                buff_self
                    .iter()
                    .map(|s| (&s.0, s.1 + 1))
                    .collect::<Vec<_>>()
            );
            let dirty = !toggled.is_empty();
            let radius = gd_game_core::combat::get_radius(Some(prec), 0.5);
            // The summon skill's stored stance (`Player::PostPetSpawn`).
            let stored = stances.map_or(Stance::Normal, |s| s.get(ev.skill));
            let (ctl, stance) = match PetController::of_stance(&assets.data, prec, stored) {
                Some(c) => (c, stored),
                None => (
                    PetController::of_stance(&assets.data, prec, Stance::Normal)
                        .expect("Normal always resolves"),
                    Stance::Normal,
                ),
            };
            commands.entity(e).insert((
                Pet {
                    owner: ev.owner,
                    summon: ev.skill,
                    mini,
                    quest,
                    spawned_at: time.elapsed_secs(),
                    time_to_live,
                    found_enemy: false,
                    primary,
                    specials,
                    anger_multiplier: prec.f32("angerMultiplier").unwrap_or(1.0),
                    // `Character::Load` reads both with a default of 1.
                    causes_anger: prec.get("causesAnger").is_none() || prec.bool("causesAnger"),
                    targetable: prec.get("targetable").is_none() || prec.bool("targetable"),
                    portrait: prec.bool("showStatusWidgetWhenPet"),
                    player_scaling: prec.class == "PetPlayerScaling",
                    buff_self,
                    toggled,
                    buffs: gd_game_core::skill_buffs::TimedBuffs::default(),
                    buff_other,
                    ally_due: false,
                    cooldowns: Vec::new(),
                    startup: true,
                    startup_played: false,
                    initial_casts,
                    overkill_on_dismiss: prec.bool("overkillOnDismiss"),
                    gib_threshold: prec.i32("gibThreshold"),
                    held: None,
                    dying,
                    energy: profile.sheet.energy,
                    drain: 0.0,
                    buff_poll: SELF_BUFF_POLL,
                    choose_poll: 0.0,
                    prev_target: None,
                    was_busy: false,
                    joined: false,
                    dirty,
                    owner_buff_bonus: owner_buffs
                        .into_iter()
                        .flat_map(|a| &a.list)
                        .filter(|b| {
                            assets.data.db.get_sym(b.buff).is_some_and(|r| {
                                r.str("petBonusName").is_some_and(|p| !p.is_empty())
                            })
                        })
                        .map(|b| (b.buff, b.level_index))
                        .collect(),
                    record: Sym::new(pet_rec),
                    level,
                    ctl,
                    stance,
                    most_hated: None,
                    moving: None,
                    dodge_timer: 0.0,
                    dodging: false,
                    melee: crate::melee::MeleeAi::new(ctl.pursuit_ms, ctl.random_reposition),
                    walk: crate::melee::Walk::of(Some(prec)),
                    anger: Vec::new(),
                    anger_timer: 0.0,
                    anger_tick: gd_game_core::rng::u32(..251) as f32 / 1000.0,
                    find_timer: 0.0,
                    follow_check: 0.0,
                    following: false,
                    slot: None,
                    path: Vec::new(),
                    repath: 0.0,
                },
                profiles.combatant(profile, radius),
            ));
            mine.push((e, time.elapsed_secs()));
        }
    }
}

/// Pet bonuses are read live: when an owner's loadout changes, a self toggle goes on or an aura buff comes or goes,
/// its pets' profiles are rebuilt. Their current life follows `CharacterBio::UpdateResources` and
/// `CharacterBio::Update` as the player's does ([`crate::player::rebuild_profile`]): the same fraction of the new
/// maximum when `characterLifeModifier` changed, else as it is, held to the new maximum. The profile = the record +
/// pet bonuses + the switched-on self toggles' records ([`Pet::self_stats`]) + the aura buffs on it.
pub(super) fn refresh_profiles(
    mut profiles: ResMut<Profiles>,
    data: Res<GameData>,
    rules: Res<CombatRules>,
    areas: Res<crate::challenge_areas::ChallengeAreas>,
    owners: Query<
        (
            Entity,
            Ref<Loadout>,
            Option<&gd_game_core::skill_buffs::ReceivedBuffs>,
        ),
        Without<Pet>,
    >,
    mut pets: Query<
        (
            &mut Pet,
            &mut Combatant,
            Option<&mut gd_game_core::skill_buffs::ReceivedBuffs>,
            Option<&crate::challenge_areas::AreaRules>,
        ),
        Without<Dead>,
    >,
    mut buff_bonus: Local<Vec<(Sym, usize)>>,
) {
    if pets.is_empty() {
        return;
    }
    for (owner, loadout, owner_buffs) in &owners {
        // The owner's buffs that carry a pet bonus; their coming or going rebuilds its pets' profiles.
        buff_bonus.clear();
        buff_bonus.extend(
            owner_buffs
                .into_iter()
                .flat_map(|a| &a.list)
                .filter(|b| {
                    data.db
                        .get_sym(b.buff)
                        .is_some_and(|r| r.str("petBonusName").is_some_and(|p| !p.is_empty()))
                })
                .map(|b| (b.buff, b.level_index)),
        );
        let mut all = None;
        for (mut pet, mut cb, mut auras, area) in pets.iter_mut().filter(|(p, ..)| p.owner == owner)
        {
            let auras_changed = auras.as_mut().is_some_and(|a| a.take_changed());
            let buffs_changed = pet.owner_buff_bonus != *buff_bonus;
            if !(loadout.is_changed()
                || core::mem::take(&mut pet.dirty)
                || auras_changed
                || buffs_changed)
            {
                continue;
            }
            pet.owner_buff_bonus.clone_from(&buff_bonus);
            let all = all.get_or_insert_with(|| pet_bonuses_with(&data, &loadout, owner_buffs));
            let Some(prec) = data.db.get_sym(pet.record) else {
                continue;
            };
            let bonuses = bonuses_for(all, prec);
            let mut extra: Vec<(&gd_formats::arz::Record, usize)> =
                bonuses.iter().map(|(r, li)| (&**r, *li)).collect();
            extra.extend(pet.self_stats(data.db));
            let received_recs = auras
                .as_ref()
                .map(|a| a.stat_records(data.db))
                .unwrap_or_default();
            extra.extend(received_recs.iter().map(|(r, li)| (&**r, *li)));
            let Some(profile) = gd_sim::actor::monster_with(
                data.db,
                area.map_or(&rules.0, |a| areas.rules_of(*a)),
                pet.record,
                pet.level,
                gd_sim::actor::Side::Pet,
                &extra,
            ) else {
                continue;
            };
            // A pet's bio is the same `CharacterBio`: [`crate::player::rebuild_profile`]'s rule.
            let (old, new) = (&profiles[cb.profile].sheet, &profile.sheet);
            let life = if new.life_modifier != old.life_modifier {
                crate::player::rescaled(cb.life, old.life, new.life)
            } else {
                cb.life
            };
            if new.energy_modifier != old.energy_modifier {
                pet.energy =
                    crate::player::rescaled(pet.energy.min(old.energy), old.energy, new.energy);
            }
            cb.life = life.min(new.life);
            profiles.replace(&mut cb.profile, profile);
        }
    }
}
