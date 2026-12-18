use super::*;
use anvil_platform::fmt::Fixed;
use gd_formats::anm::Callback;

// Melee swings, then skill hits: (attacker, target, skill, its weapon-pool parent, off-hand swing, damage scale,
// projectile, a debuff's attack: its holder, modifiers and applying skill).
type Todo = (
    Entity,
    Entity,
    Option<(Sym, usize)>,
    Option<(Sym, usize)>,
    bool,
    f32,
    bool,
    bool,
    Option<(Entity, gd_game_core::skill_buffs::Mods, Sym)>,
);

struct Swing {
    attacker: Entity,
    at: Vec3,
    radius: f32,
    side: crate::combat::Side,
    fwd: Vec3,
    is_monster: bool,
    left: bool,
    primary: Option<(Entity, Vec3, f32)>,
}

/// `out` refilled with the records `mods` name, with their level indexes.
fn fill_records(
    db: &'static gd_formats::vfs::Database,
    mods: &[(Sym, usize)],
    out: &mut Vec<(&'static gd_formats::arz::Record, usize)>,
) {
    out.clear();
    out.extend(
        mods.iter()
            .filter_map(|&(m, li)| db.get_sym(m).map(|r| (r, li))),
    );
}

/// Refills `out` with `aff`'s debuffs; empty without afflictions.
fn fill_debuffs(aff: Option<&crate::afflictions::Afflictions>, out: &mut gd_sim::actor::Debuffs) {
    match aff {
        Some(a) => a.fill_debuffs(out),
        None => out.0.clear(),
    }
}

/// Energy absorbed by `who` (`TakeAttack`'s `characterEnergyAbsorptionPercent` share, a counter-attack's too):
/// `CharacterBio::AddManaSlow` puts it into the energy restore pool (held to `manaOverStorageLimit` × `usable`, fed
/// to the energy at max / `manaFeedRate` s by `potion_over_time`). A monster's or pet's bio has `manaOverStorageLimit`
/// 0, so the pool stays empty: they gain none.
fn absorb_energy(
    casters: &mut Query<AnyOf<(&mut gd_game_core::casting::Caster, &mut crate::pets::Pet)>>,
    commands: &mut Commands,
    data: &GameData,
    who: Entity,
    usable: f32,
    amount: f32,
) {
    let Ok((c, _)) = casters.get_mut(who) else {
        return;
    };
    if c.is_some() {
        let cap = gd_game_core::casting::resource_behavior(data).3 * usable;
        commands.queue(move |w: &mut World| {
            if let Some(mut pool) = w.get_mut::<gd_game_core::casting::PotionOverTime>(who) {
                pool.energy = (pool.energy + amount).min(cap);
            } else if let Ok(mut em) = w.get_entity_mut(who) {
                em.insert(gd_game_core::casting::PotionOverTime {
                    life: 0.0,
                    energy: amount.min(cap),
                });
            }
        });
    }
}

/// Per-system buffers, cleared and refilled per hit: the todo / swing lists, the attack's [`Hit`](gd_sim::actor::Hit)
/// and the counter-attack's (reflection, link, retaliation), the damage list a reflection consumes and the target's
/// absorb filters, and the debuffs of the attacker, a debuff's holder, the target, a reflect link and the reflect
/// receiver.
#[derive(Default)]
pub(super) struct HitScratch {
    todo: Vec<Todo>,
    swings: Vec<Swing>,
    resolved: Vec<(Entity, Entity, Vec3, bool, bool)>,
    hit: gd_sim::actor::Hit,
    counter: gd_sim::actor::Hit,
    copy_damage: Vec<gd_sim::combat::Damage>,
    absorb: Vec<gd_sim::combat::Absorb>,
    adeb: gd_sim::actor::Debuffs,
    hdeb: gd_sim::actor::Debuffs,
    tdeb: gd_sim::actor::Debuffs,
    ldeb: gd_sim::actor::Debuffs,
    rdeb: gd_sim::actor::Debuffs,
    own_mods: Vec<(&'static gd_formats::arz::Record, usize)>,
    parent_mods: Vec<(&'static gd_formats::arz::Record, usize)>,
}

#[inline(never)]
pub(super) fn apply_hits(
    mut commands: Commands,
    mut events: MessageReader<AnimCallback>,
    rules: Res<CombatRules>,
    // The main query and the cone fallback's victim view conflict on `Combatant`: the ParamSet keeps them sequential.
    mut qs: ParamSet<(
        Query<
            (
                &Transform,
                &mut Combatant,
                Option<&mut Character>,
                Option<&Monster>,
                Has<Player>,
                Option<&mut crate::afflictions::Afflictions>,
                &mut Attackers,
                crate::combat::SideData,
                // Only a defender with on-hit procs needs the hit's damage types ([`HitLanded::types`]).
                Has<crate::autocast::Autocasts>,
            ),
            Without<Dead>,
        >,
        Query<(Entity, &Transform, &Combatant, crate::combat::VictimSide), Without<Dead>>,
    )>,
    mut states: ResMut<ProxyStates>,
    (profiles, mut rng, mut fresh, mut scratch): (
        Res<Profiles>,
        Local<Option<Rng>>,
        gd_game_core::session::NewSession,
        Local<HitScratch>,
    ),
    mut killed: KillWriter,
    (mut skill_hits, mut ticks, corpses): (
        MessageReader<gd_game_core::casting::SkillHit>,
        MessageReader<crate::skill_buffs::DebuffTick>,
        Query<(&Combatant, Option<&crate::afflictions::Afflictions>), With<Dead>>,
    ),
    marks: Query<(
        Has<gd_game_core::casting::Casting>,
        Has<gd_game_core::casting::RangedWeapon>,
        Has<Invincible>,
        Has<gd_game_core::world::Dummy>,
    )>,
    data: Res<GameData>,
    mut casters: Query<AnyOf<(&mut gd_game_core::casting::Caster, &mut crate::pets::Pet)>>,
    (mut landed, mut made, mut combos, combo_rules, mut counters): (
        MessageWriter<HitLanded>,
        MessageWriter<AttackMade>,
        Query<(
            &mut crate::combo::Combo,
            Option<&mut crate::combo::ComboUse>,
        )>,
        Option<Res<crate::combo::ComboRules>>,
        MessageWriter<CounterHit>,
    ),
    links: Query<(
        &gd_game_core::weapon_pool::SkillLinks,
        Option<&gd_game_core::weapon_pool::PoolCharges>,
    )>,
    picks: Query<&crate::weapon_pool::PoolPick>,
    mut procs: MessageWriter<gd_game_core::casting::ProcCast>,
    (mut shields, reflect_links, mut linked_attacks, loadouts, mut influenced, mut lifes): (
        Query<&mut gd_game_core::casting::Shields>,
        Query<&gd_game_core::reflect_link::ReflectLinks>,
        MessageWriter<LinkedAttack>,
        Query<&gd_game_core::player::Loadout>,
        MessageWriter<Influenced>,
        MessageWriter<LifeSubtracted>,
    ),
) {
    if fresh.begun() {
        *rng = None;
    }
    let rng = rng.get_or_insert_with(|| Rng(gd_game_core::rng::u32(1..0x7FFF_FFFF)));
    let HitScratch {
        todo,
        swings,
        resolved,
        hit,
        counter,
        copy_damage,
        absorb,
        adeb,
        hdeb,
        tdeb,
        ldeb,
        rdeb,
        own_mods,
        parent_mods,
    } = &mut *scratch;
    todo.clear();
    let mtd = data.engine().melee_target_distance;
    swings.clear();
    {
        let q = qs.p0();
        for ev in events.read() {
            if !matches!(ev.name, Callback::RightHandHit | Callback::LeftHandHit)
                || marks.get(ev.entity).is_ok_and(|m| m.0 || m.1)
            {
                continue;
            }
            let Ok((atf, acb, _, amon, _, aaff, _, aside, _)) = q.get(ev.entity) else {
                continue;
            };
            // A skill cast's hit point is the callback's own identity, not the live state: the same step's "End" may
            // already have left `Cast`.
            if ev.cast {
                continue;
            }
            let primary = match acb.target {
                Some(target) => {
                    let Ok((ttf, tcb, ..)) = q.get(target) else {
                        continue;
                    };
                    Some((target, ttf.translation, tcb.radius))
                }
                None => {
                    if !aaff.is_some_and(|a| {
                        matches!(
                            a.cc_state(),
                            Some(gd_sim::attributes::CombatType::Confusion)
                        )
                    }) {
                        continue;
                    }
                    None
                }
            };
            swings.push(Swing {
                attacker: ev.entity,
                at: atf.translation,
                radius: acb.radius,
                side: side_of(&aside),
                fwd: gd_game_core::character::facing_flat(atf),
                is_monster: amon.is_some(),
                left: ev.name == Callback::LeftHandHit,
                primary,
            });
        }
    }
    // The hit-frame re-check (`Skill::IsTargetInRange`); out of reach, the plain attack's 10° cone may catch a foe
    // who stepped in (`ExecuteMeleeAttack` → `GetTargetsInCone`).
    resolved.clear();
    {
        let victims = qs.p1();
        for s in swings.drain(..) {
            let (target, hit_at) = if let Some((t, ttf, tr)) = s.primary
                && crate::combat::in_melee_reach(s.at, ttf, s.radius + tr, mtd)
            {
                (t, ttf)
            } else {
                let cone = crate::combat::target_in_cone(
                    s.at,
                    s.fwd,
                    s.radius,
                    mtd,
                    5.0_f32.to_radians(),
                    victims
                        .iter()
                        .filter(|(e, _, _, v)| *e != s.attacker && s.side.hits(v))
                        .map(|(e, t, c, _)| (e, t.translation, c.radius)),
                );
                match cone {
                    Some(c) => {
                        let Ok((_, ttf, ..)) = victims.get(c) else {
                            continue;
                        };
                        (c, ttf.translation)
                    }
                    None => continue,
                }
            };
            resolved.push((s.attacker, target, hit_at, s.is_monster, s.left));
        }
    }
    for (attacker, target, hit_at, is_monster, left) in resolved.drain(..) {
        // A plain swing is a weapon-pool attack: the pool skill picked at swing start replaces it; the hit point is
        // the playing clip's (`SkillActivatedWeaponPool::StartAction`).
        if let Ok(p) = picks.get(attacker)
            && p.is_for(gd_game_core::casting::default_attack())
            && let Some(pick) = p.pick
            && let Some(cast) =
                crate::weapon_pool::pick_cast(&data, pick, None, hit_at, Some(target), is_monster)
        {
            procs.write(gd_game_core::casting::ProcCast {
                caster: attacker,
                cast,
                left_hand: left,
            });
            continue;
        }
        todo.push((attacker, target, None, None, left, 1.0, false, false, None));
    }
    for h in skill_hits.read() {
        todo.push((
            h.attacker,
            h.target,
            Some((h.skill, h.level_index)),
            h.parent,
            h.left_hand,
            h.scale,
            h.projectile,
            h.fumbled,
            None,
        ));
    }
    for t in ticks.read() {
        todo.push((
            t.caster,
            t.target,
            Some((t.buff, t.level_index)),
            None,
            false,
            1.0,
            false,
            false,
            Some((t.holder, t.mods, t.skill)),
        ));
    }
    let mut q = qs.p0();
    let db: &'static gd_formats::vfs::Database = data.db;
    for (attacker, target, skill, parent, left, damage_scale, projectile, fumbled, debuff) in
        todo.drain(..)
    {
        // A dead caster's debuffs and skills still attack (`StartDyingSkill`; `Character::AttackTarget` has no life
        // check); plain swings need a live attacker.
        let Some((acb, aaff)) = q.get(attacker).ok().map(|a| (a.1, a.5)).or_else(|| {
            corpses
                .get(attacker)
                .ok()
                .filter(|_| debuff.is_some() || skill.is_some())
        }) else {
            continue;
        };
        // `PetPlayerScaling` pets attack as their player owner (`Skill::CollectCombatParameters`).
        let scaling_owner = casters
            .get(attacker)
            .ok()
            .and_then(|(_, p)| p)
            .filter(|p| p.player_scaling)
            .map(|p| p.owner)
            .filter(|&o| q.get(o).is_ok_and(|o| o.4));
        let owner_cb = scaling_owner.and_then(|o| q.get(o).ok()).map(|o| o.1);
        let pcb = owner_cb.unwrap_or(acb);
        // The DoT slots it applies are keyed by that owner's items (`afflictions.rs` `receive`): its totems and
        // turrets share them.
        let key_source = scaling_owner.unwrap_or(attacker);
        let own_prof = &profiles[acb.profile];
        let aprof = &profiles[pcb.profile];
        // A left-hand swing uses the off-hand weapon, and a charged `Skill_WeaponPool_ChargedScaling` attack leaves
        // its passive offensive modifiers out (`gd_sim::actor::Attacker`).
        let hand = left
            .then(|| aprof.off_hand())
            .flatten()
            .unwrap_or_else(|| gd_sim::actor::Attacker::from(&*aprof));
        let swing = skill
            .as_ref()
            .and_then(|&(s, _)| hand.without_skill(s))
            .unwrap_or(hand);
        fill_debuffs(aaff, adeb);
        let holder_da = debuff.as_ref().and_then(|(h, ..)| q.get(*h).ok()).map(
            |(_, hcb, _, _, _, haff, ..)| {
                fill_debuffs(haff, hdeb);
                gd_sim::actor::debuffed_defensive_ability(&profiles[hcb.profile], hdeb)
            },
        );
        if debuff.is_some() && holder_da.is_none() {
            continue;
        }
        let Ok((ttf, mut tcb, mut tch, monster, is_player, mut taff, mut tatk, _, has_procs)) =
            q.get_mut(target)
        else {
            continue;
        };
        if tcb.life <= 0.0 {
            continue;
        }
        let tprof = &profiles[tcb.profile];
        fill_debuffs(taff.as_deref(), tdeb);
        let rec = skill.and_then(|(s, _)| db.get_sym(s));
        let weapon = rec.is_none_or(|r| {
            gd_game_core::casting::kind_of(r) == gd_game_core::casting::Kind::Weapon
        });
        let (alinks, charges) = links
            .get(attacker)
            .ok()
            .map_or((None, None), |(l, c)| (Some(l), c));
        match &debuff {
            Some((_, mods, _)) => fill_records(db, mods, own_mods),
            None => match skill.zip(alinks) {
                Some(((s, _), l)) => fill_records(db, l.mods_of(s), own_mods),
                None => own_mods.clear(),
            },
        }
        let parent_rec = parent.and_then(|(p, li)| {
            let r = db.get_sym(p)?;
            match alinks {
                Some(l) => fill_records(db, l.mods_of(p), parent_mods),
                None => parent_mods.clear(),
            }
            Some((r, li))
        });
        let scale = |r: &gd_formats::arz::Record, s: Sym| charges.map_or(1.0, |c| c.scale(r, s));
        // Combo charges: the use's multiplier (`gd_sim::combo`).
        let hit_combo = match (combo_rules.as_deref(), combos.get_mut(attacker)) {
            (Some(t), Ok((c, u))) => {
                crate::combo::before_hit(&t.0, &c, u.map(|u| u.into_inner()), skill.map(|s| s.0))
            }
            _ => Default::default(),
        };
        let parent_use =
            parent
                .zip(parent_rec)
                .map(|((ps, _), (pr, pli))| gd_sim::actor::SkillUse {
                    record: pr,
                    level_index: pli,
                    mods: parent_mods,
                    parent: None,
                    scale: scale(pr, ps),
                    damage_scale: 1.0,
                    style: gd_sim::combat::AttackKind::Melee,
                    combo: 0.0,
                    hands: alinks.map(|l| l.hands),
                    item_skill: false,
                });
        let mut use_ = rec.zip(skill).map(|(r, (s, li))| gd_sim::actor::SkillUse {
            record: r,
            level_index: li,
            mods: own_mods,
            parent: parent_use.as_ref(),
            // `Skill::GetPotionScale` of a potion secondary (the links' table, resolved on loadout change; a
            // debuff's is its applying skill's, `SkillBuff::GetPotionScale`).
            scale: scale(r, s)
                * alinks.map_or(1.0, |l| {
                    l.potion_scale_of(debuff.as_ref().map_or(s, |d| d.2))
                }),
            damage_scale,
            style: if let Some(holder_da) = holder_da {
                // `SkillBuff_Debuf::Update`: style 4 with a multiplier of at least 1 rolled from the attack's
                // OA and the holder's DA.
                let pth = gd_sim::combat::probability_to_hit(
                    &rules.0.formulas,
                    gd_sim::actor::debuffed_offensive_ability(aprof, adeb),
                    holder_da,
                );
                gd_sim::combat::AttackKind::Debuff(
                    gd_sim::combat::damage_modifier(&rules.0.formulas, pth, rng.unit())
                        .multiplier
                        .max(1.0),
                )
            } else if projectile {
                gd_sim::combat::AttackKind::Ranged
            } else if weapon {
                gd_sim::combat::AttackKind::Melee
            } else {
                gd_sim::combat::AttackKind::Direct
            },
            combo: hit_combo.scale,
            hands: alinks.map(|l| l.hands),
            item_skill: false,
        });
        if let (Some(u), Some((s, _))) = (use_.as_mut(), skill)
            && u.costs_energy()
        {
            u.item_skill = loadouts.get(attacker).is_ok_and(|l| l.is_item_skill(s));
        }
        let mut sh = shields.get_mut(target).ok();
        let tlinks = reflect_links.get(target).ok();
        let own_filters = sh.as_ref().map_or(0, |s| s.0.len());
        absorb.clear();
        absorb.extend(sh.iter().flat_map(|s| s.0.iter().map(|s| s.absorb.clone())));
        absorb.extend(
            tlinks
                .iter()
                .flat_map(|l| l.0.iter())
                .map(|l| gd_sim::combat::Absorb {
                    pct: l.absorb,
                    ..Default::default()
                }),
        );
        let energy = casters
            .get(target)
            .ok()
            .and_then(|(c, p)| c.map(|c| c.energy).or(p.map(|p| p.energy)))
            .map(|e| e.min(tprof.sheet.energy));
        let life_before = tcb.life;
        {
            let tcb = &mut *tcb;
            gd_sim::actor::attack_linked(
                &rules.0,
                swing,
                tprof,
                &mut tcb.life,
                energy,
                &mut tcb.block_cooldown_ms,
                rng,
                &use_,
                adeb,
                tdeb,
                absorb,
                tlinks.map_or(0.0, |l| l.absorb()),
                hit,
                fumbled,
            );
        }
        // `Character::SubtractLife` takes nothing from an invincible character.
        let (_, _, invincible, dummy) = marks.get(target).unwrap_or_default();
        if invincible {
            tcb.life = life_before;
            hit.leeched = 0.0;
            hit.applied.clear();
        }
        if dummy {
            tcb.life = tcb.life.max(1.0);
        }
        // `TakeAttack`'s attacker and `ApplyDamage`'s `RegisterDamage` ([`Attackers`]).
        let master = casters
            .get(attacker)
            .ok()
            .and_then(|(_, p)| p.map(|p| p.owner))
            .unwrap_or(attacker);
        tatk.register(attacker, master, hit.applied_total(), !is_player);
        lifes.write(LifeSubtracted {
            target,
            amount: hit.largest_applied(),
        });
        let tmaster = casters
            .get(target)
            .ok()
            .and_then(|(_, p)| p.map(|p| p.owner))
            .unwrap_or(target);
        if let Some(s) = sh.as_deref_mut()
            && own_filters > 0
        {
            for (f, a) in s.0.iter_mut().zip(&absorb[..own_filters]) {
                f.absorb = a.clone();
            }
            s.drop_spent();
        }
        // Spend, then gain (`SkillTargetResult`, then `IncrementComboCharge`).
        if let (Some(t), Ok((mut c, _))) = (combo_rules.as_deref(), combos.get_mut(attacker))
            && let Some(u) = use_.as_ref()
        {
            let gaining = match u.parent {
                Some(p) if crate::combo::gains_by_parent(u.record) => p,
                _ => u,
            };
            let gain = core::iter::once((gaining.record, gaining.level_index))
                .chain(gaining.mods.iter().copied());
            let melee = weapon && !marks.get(attacker).is_ok_and(|m| m.1);
            let reduction =
                aprof.skill_attribute(gd_sim::actor::SkillAttr::ComboChargeSpendReduction);
            crate::combo::on_hit(
                &t.0,
                &mut c,
                hit_combo,
                reduction,
                rng,
                gain,
                melee,
                aprof.attack_speed,
            );
        }
        made.write(AttackMade {
            attacker,
            target,
            skill: skill.map(|s| s.0),
            parent: parent.map(|p| p.0).or_else(|| debuff.as_ref().map(|d| d.2)),
            critical: hit.critical,
            weapon,
            melee: !projectile && weapon,
            miss: hit.miss,
            blocked: hit.blocked,
            multiplier: hit.multiplier,
            tier: hit.tier,
            total: hit.total,
            offensive_ability: gd_sim::actor::debuffed_offensive_ability(aprof, adeb),
            defensive_ability: gd_sim::actor::debuffed_defensive_ability(tprof, tdeb),
            debuff: debuff.is_some(),
        });
        if !hit.missed {
            // `TakeAttack` style 1 (`ApplyMeleeDamage`): a weapon attack that is not a projectile; style 2 is
            // `ApplyRangedDamage`, whoever fires it.
            let melee = !projectile && weapon;
            let taunt = hit.influence.taunt;
            // The attack's damage types for the defender's on-hit procs
            // (`Skill_PassiveOnHitBuffShield::OnHitActivation`: `GetDamageTypes` of the attack's accumulator
            // with no filter, so every attribute of its list, DoTs and crowd control included, whatever
            // the defenses, the racial pool and the absorb filters left of it; [`Hit::types`]).
            // Only a proc holder's hits carry them.
            let types = if has_procs {
                hit.types & COMBAT_TYPE_BITS
            } else {
                0
            };
            landed.write(HitLanded {
                attacker,
                target,
                skill: skill.map(|s| s.0),
                critical: hit.critical,
                melee,
                blocked: hit.blocked,
                taunt,
                types,
            });
            if hit.influence.convert > 0.0 || hit.influence.disruption > 0.0 {
                influenced.write(Influenced {
                    attacker,
                    target,
                    influence: hit.influence,
                });
            }
        }
        if let Some(a) = taff.as_mut() {
            if !hit.dots.is_empty() || !hit.reflex.is_empty() {
                debug!(
                    attacker,
                    " -> ",
                    target,
                    if is_player { " (player)" } else { "" },
                    ": ",
                    hit.dots.len(),
                    " dots, ",
                    hit.reflex.len(),
                    " reflex"
                );
            }
            a.receive(hit, attacker, key_source, skill.map(|s| s.0));
        }
        if hit.energy_burned > 0.0
            && let Ok((c, p)) = casters.get_mut(target)
        {
            if let Some(mut c) = c {
                c.spend(hit.energy_burned);
            } else if let Some(mut p) = p {
                p.spend(hit.energy_burned);
            }
        }
        // Energy absorption (`CombatManager::TakeAttack`).
        if hit.energy_absorbed > 0.0 {
            absorb_energy(
                &mut casters,
                &mut commands,
                &data,
                target,
                tprof.sheet.usable_energy(),
                hit.energy_absorbed,
            );
        }
        debug!(
            "hit ",
            attacker,
            " -> ",
            target,
            ": ",
            Fixed(tcb.life, 1),
            "/",
            Fixed(tprof.sheet.life, 1),
            " ",
            monster.map_or("-", |m| gd_game_core::leaf(m.record.as_str())),
            " by ",
            skill.map_or("-", |s| gd_game_core::leaf(s.0.as_str()))
        );
        if tcb.life <= 0.0 {
            if let Some(m) = monster
                && data
                    .db
                    .get_sym(m.record)
                    .and_then(|r| r.i32("gibThreshold"))
                    .is_some_and(|t| hit.overkills(life_before, tprof.sheet.life * t as f32 * 0.01))
            {
                commands.entity(target).try_put(super::Overkill);
            }
            kill(
                &mut commands,
                target,
                ttf.translation,
                tch.as_deref_mut(),
                monster,
                is_player,
                &mut states,
                &mut killed,
                Some((attacker, skill.map(|s| s.0))),
            );
        }
        // Life leech: the leech percent of the life removed heals the attacker (`Character::TakeBonus`: heal
        // increase applies, capped at its maximum).
        if hit.leeched > 0.0
            && let Ok((_, mut acb, ..)) = q.get_mut(attacker)
            && acb.life > 0.0
        {
            crate::casting::Bonus {
                life: hit.leeched,
                ..Default::default()
            }
            .apply(&own_prof.sheet, &mut acb.life, None);
        }
        if !hit.link_copy.is_empty()
            && let Some(l) = tlinks
        {
            for link in &l.0 {
                let Ok((ltf, mut lcb, mut lch, lmonster, l_is_player, mut laff, mut latk, ..)) =
                    q.get_mut(link.target)
                else {
                    continue;
                };
                if lcb.life <= 0.0 {
                    continue;
                }
                fill_debuffs(laff.as_deref(), ldeb);
                let lprof = &profiles[lcb.profile];
                gd_sim::actor::link_reflection(
                    &rules.0,
                    tprof,
                    &hit.link_copy,
                    link.reflect,
                    copy_damage,
                );
                // `ReflectLinkDamage` → `Character::AttackTarget`: the caster's attack triggers run; the copy keeps
                // the original attack's skill, weapon ids and crit.
                if link.reflect > 0.0 {
                    linked_attacks.write(LinkedAttack {
                        attacker: target,
                        target: link.target,
                        skill: skill.map(|s| s.0),
                        critical: hit.critical,
                        weapon: rec.as_ref().is_none_or(|r| {
                            gd_game_core::casting::kind_of(r) == gd_game_core::casting::Kind::Weapon
                        }),
                    });
                }
                let mut link_leech = 0.0;
                if gd_sim::actor::reflect(
                    &rules.0,
                    tprof,
                    lprof,
                    &mut lcb.life,
                    copy_damage,
                    rng,
                    ldeb,
                    counter,
                ) {
                    if marks.get(link.target).is_ok_and(|m| m.3) {
                        lcb.life = lcb.life.max(1.0);
                    }
                    latk.register(target, tmaster, counter.applied_total(), !l_is_player);
                    lifes.write(LifeSubtracted {
                        target: link.target,
                        amount: counter.largest_applied(),
                    });
                    debug!(
                        "reflect link ",
                        target,
                        " -> ",
                        link.target,
                        ": ",
                        Fixed(counter.damage, 1)
                    );
                    if let Some(a) = laff.as_mut() {
                        a.receive(counter, target, target, None);
                    }
                    link_leech = counter.leeched;
                    if counter.energy_absorbed > 0.0 {
                        absorb_energy(
                            &mut casters,
                            &mut commands,
                            &data,
                            link.target,
                            lprof.sheet.usable_energy(),
                            counter.energy_absorbed,
                        );
                    }
                    counters.write(CounterHit {
                        attacker: target,
                        target: link.target,
                        hit: counter.summary(),
                    });
                }
                if lcb.life <= 0.0 {
                    kill(
                        &mut commands,
                        link.target,
                        ltf.translation,
                        lch.as_deref_mut(),
                        lmonster,
                        l_is_player,
                        &mut states,
                        &mut killed,
                        Some((target, Some(link.skill))),
                    );
                }
                if link_leech > 0.0
                    && let Ok((_, mut tcb, ..)) = q.get_mut(target)
                    && tcb.life > 0.0
                {
                    crate::casting::Bonus {
                        life: link_leech,
                        ..Default::default()
                    }
                    .apply(&tprof.sheet, &mut tcb.life, None);
                }
            }
        }
        let mut reflect_leech = 0.0;
        if !hit.reflected.is_empty()
            && let Ok((atf, mut acb, mut ach, amonster, a_is_player, mut aaff, mut aatk, ..)) =
                q.get_mut(attacker)
            && acb.life > 0.0
        {
            fill_debuffs(aaff.as_deref(), rdeb);
            core::mem::swap(copy_damage, &mut hit.reflected);
            let made = gd_sim::actor::reflect(
                &rules.0,
                tprof,
                own_prof,
                &mut acb.life,
                copy_damage,
                rng,
                rdeb,
                counter,
            );
            let applied = if made { counter.applied_total() } else { 0.0 };
            aatk.register(target, tmaster, applied, !a_is_player);
            lifes.write(LifeSubtracted {
                target: attacker,
                amount: if made { counter.largest_applied() } else { 0.0 },
            });
            if made {
                debug!(
                    "reflected ",
                    target,
                    " -> ",
                    attacker,
                    ": ",
                    Fixed(counter.damage, 1)
                );
                if let Some(a) = aaff.as_mut() {
                    a.receive(counter, target, target, None);
                }
                reflect_leech = counter.leeched;
                if counter.energy_absorbed > 0.0 {
                    absorb_energy(
                        &mut casters,
                        &mut commands,
                        &data,
                        attacker,
                        own_prof.sheet.usable_energy(),
                        counter.energy_absorbed,
                    );
                }
                counters.write(CounterHit {
                    attacker: target,
                    target: attacker,
                    hit: counter.summary(),
                });
            }
            let attacker_died = acb.life <= 0.0;
            if attacker_died {
                kill(
                    &mut commands,
                    attacker,
                    atf.translation,
                    ach.as_deref_mut(),
                    amonster,
                    a_is_player,
                    &mut states,
                    &mut killed,
                    Some((target, None)),
                );
            }
            if reflect_leech > 0.0
                && let Ok((_, mut tcb, ..)) = q.get_mut(target)
                && tcb.life > 0.0
            {
                crate::casting::Bonus {
                    life: reflect_leech,
                    ..Default::default()
                }
                .apply(&tprof.sheet, &mut tcb.life, None);
            }
            if attacker_died {
                continue;
            }
        }
        // Retaliation on landed melee hits (`TakeAttack` style 1 only: plain swings and weapon skills that are not
        // projectiles, whatever weapon the attacker holds).
        let melee = !projectile && weapon;
        if hit.missed || !melee {
            continue;
        }
        let Ok((atf, mut acb, mut ach, amonster, a_is_player, mut aaff, mut aatk, ..)) =
            q.get_mut(attacker)
        else {
            continue;
        };
        if acb.life <= 0.0 {
            continue;
        }
        let made = gd_sim::actor::retaliate(
            &rules.0,
            tprof,
            own_prof,
            &mut acb.life,
            rng,
            tdeb,
            adeb,
            counter,
        );
        let applied = if made { counter.applied_total() } else { 0.0 };
        aatk.register(target, tmaster, applied, !a_is_player);
        lifes.write(LifeSubtracted {
            target: attacker,
            amount: if made { counter.largest_applied() } else { 0.0 },
        });
        if !made {
            continue;
        }
        debug!(
            "retaliation ",
            target,
            " -> ",
            attacker,
            ": ",
            Fixed(counter.damage, 1)
        );
        if let Some(a) = aaff.as_mut() {
            a.receive(counter, target, target, None);
        }
        let ret_leech = counter.leeched;
        if counter.energy_absorbed > 0.0 {
            absorb_energy(
                &mut casters,
                &mut commands,
                &data,
                attacker,
                own_prof.sheet.usable_energy(),
                counter.energy_absorbed,
            );
        }
        // Retaliation convert joins the attacker to the defender (`TakeAttack` style 3 runs `Execute` alike).
        if counter.influence.convert > 0.0 {
            influenced.write(Influenced {
                attacker: target,
                target: attacker,
                influence: counter.influence,
            });
        }
        counters.write(CounterHit {
            attacker: target,
            target: attacker,
            hit: counter.summary(),
        });
        if acb.life <= 0.0 {
            kill(
                &mut commands,
                attacker,
                atf.translation,
                ach.as_deref_mut(),
                amonster,
                a_is_player,
                &mut states,
                &mut killed,
                Some((target, None)),
            );
        }
        if ret_leech > 0.0
            && let Ok((_, mut tcb, ..)) = q.get_mut(target)
            && tcb.life > 0.0
        {
            crate::casting::Bonus {
                life: ret_leech,
                ..Default::default()
            }
            .apply(&tprof.sheet, &mut tcb.life, None);
        }
    }
}

pub(super) fn block_recovery(time: Res<Time>, mut q: Query<&mut Combatant>, mut carry: Local<f32>) {
    let ms = gd_game_core::session::frame_ms(&mut carry, &time);
    if ms == 0 {
        return;
    }
    for mut c in &mut q {
        if c.block_cooldown_ms > 0 {
            c.block_cooldown_ms -= ms;
        }
    }
}

/// The attacked monster's aggro (`Character::UnderAttack`): every attack, hit or miss, but a debuff's periodic attack
/// (`TakeAttack` style 4; retaliation and reflection, styles 3 and 6, send no [`AttackMade`]). Split from
/// [`apply_hits`] to avoid its conflicting `MonsterAi` access; runs right after it, before the conversion pass clears
/// aggro.
pub(super) fn hit_aggro(
    mut made: MessageReader<AttackMade>,
    mut monsters: Query<(&mut MonsterAi, Has<Dead>)>,
) {
    for m in made.read() {
        if !m.debuff
            && let Ok((mut ai, dead)) = monsters.get_mut(m.target)
            && !dead
        {
            ai.aggro = true;
        }
    }
}
