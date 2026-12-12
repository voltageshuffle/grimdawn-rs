use super::*;

/// The modifiers of `skill` on `caster`: (record, level index, from gear), the learned ones first
/// (`Skill.modifiers`), then the gear's (`Skill.itemSkillModifiers`, level index 0).
pub fn warm_up_modifiers(w: &World, caster: Entity, skill: Sym) -> Vec<(Sym, usize, bool)> {
    let Some(links) = w.get::<gd_game_core::weapon_pool::SkillLinks>(caster) else {
        return Vec::new();
    };
    let learned = |m: Sym| {
        w.get::<Loadout>(caster)
            .is_some_and(|l| l.skills.skills.iter().any(|&(s, lv)| lv > 0 && s == m))
    };
    let (mine, gear): (Vec<_>, Vec<_>) = links
        .mods_of(skill)
        .iter()
        .map(|&(m, li)| (m, li, !learned(m)))
        .partition(|x| !x.2);
    mine.into_iter().chain(gear).collect()
}

pub(super) fn start_warm_up(
    commands: &mut Commands,
    data: &GameData,
    caster: Entity,
    rec: &Record,
    skill: Sym,
    li: usize,
    at: Transform,
) {
    if let Some(pak) = rec.str("skillWarmUpSound") {
        commands.write_message(gd_game_core::visuals::PlaySound {
            pak,
            at: Some(at.translation),
        });
    }
    let data = *data;
    let rec = rec.clone();
    commands.queue(move |w: &mut World| {
        let mods = warm_up_modifiers(w, caster, skill);
        // Gear modifiers that are off (`IsSkillEnabled`) still start their paks, at level index 0.
        let off = w
            .get::<gd_game_core::weapon_pool::SkillLinks>(caster)
            .map_or(&[][..], |l| l.off_mods_of(skill));
        let db = &data.db;
        // `CreateWarmUpFx`: the skill's world pak, then each modifier's.
        let warmup = |r: &Record, li| {
            gd_game_core::skill_fx::baked(r).lvl(gd_game_core::skill_fx::Lvl::Warmup, li)
        };
        let paks: Vec<Sym> = warmup(&rec, li)
            .into_iter()
            .chain(
                mods.iter()
                    .map(|(m, mli, _)| (m, mli))
                    .chain(off.iter().map(|(m, mli)| (m, mli)))
                    .filter_map(|(m, mli)| db.get_sym(*m).and_then(|r| warmup(r, *mli))),
            )
            .collect();
        if !paks.is_empty() {
            let mut c = w.commands();
            for pak in &paks {
                spawn_fx(&mut c, &data, *pak, at);
            }
            w.flush();
        }
        // `WarmUpEffect`: the first gear, then learned, modifier with an effect wears it instead.
        let owner = mods
            .iter()
            .filter(|m| m.2)
            .chain(mods.iter().filter(|m| !m.2))
            .find_map(|(m, ..)| db.get_sym(*m).filter(|r| warm_up_effect(r).is_some()));
        let from = owner.unwrap_or(&rec);
        let effect = warm_up_effect(from).map(|n| {
            (
                data.db.get_sym(n).and_then(|r| CharPak::of(&data, r)),
                from.str("warmUpEffectAttachPoint")
                    .filter(|p| !p.is_empty()),
            )
        });
        if let Some(old) = w
            .get_entity_mut(caster)
            .ok()
            .and_then(|mut e| e.take::<WarmUp>())
        {
            for f in old.fx {
                if let Ok(mut f) = w.get_entity_mut(f) {
                    f.insert(gd_game_core::visuals::StopEmitting);
                }
            }
            w.entity_mut(caster)
                .remove::<gd_game_core::visuals::Hidden>();
        }
        let Ok(_) = w.get_entity(caster) else { return };
        let mut fx = Vec::new();
        for (n, point) in effect.iter().flat_map(|(pak, point)| {
            pak.iter()
                .flat_map(|p| &*p.effects)
                .map(move |&(n, p)| (n.sym(), p.or(*point)))
        }) {
            let bind = point.and_then(|p| {
                w.get::<Character>(caster)
                    .and_then(|c| attach_point_bind(c.mesh(w.resource::<Assets<Msh>>()), p))
            });
            let at = bind.unwrap_or(Vec3::Y);
            gd_game_core::visuals::notify_world(w, n.as_str());
            let spec = gd_game_core::visuals::EffectSpec {
                despawn_when_complete: true,
                ..gd_game_core::visuals::EffectSpec::record(n)
            };
            // Riding the posed attach point (`Actor::Attach` by name), as the other character effects do.
            let marker = gd_game_core::visuals::BuffFx {
                owner: caster,
                skill,
                toggled: false,
                point: bind.and(point),
            };
            let f = w
                .spawn((spec, Transform::from_translation(at), marker))
                .id();
            w.entity_mut(f).insert(ChildOf(caster));
            fx.push(f);
        }
        let mut e = w.entity_mut(caster);
        e.insert(WarmUp { skill, fx });
        if rec.class == "Skill_AttackWeaponBlink" {
            e.insert(gd_game_core::visuals::Hidden);
        }
    });
}

/// `WarmUpEnd`: the move that carried the warm-up ended.
pub(super) fn end_warm_ups(
    mut commands: Commands,
    q: Query<(
        Entity,
        &WarmUp,
        Option<&crate::movement::MoveToUseSkill>,
        Option<&Charge>,
        Option<&PathCharge>,
    )>,
) {
    for (e, w, mv, charge, path) in &q {
        if mv.is_some_and(|m| m.warm_up.is_some() && m.skill == w.skill)
            || charge.is_some_and(|c| c.skill == w.skill)
            || path.is_some_and(|p| p.skill == w.skill)
        {
            continue;
        }
        for f in &w.fx {
            commands
                .entity(*f)
                .try_put(gd_game_core::visuals::StopEmitting);
        }
        commands
            .entity(e)
            .try_remove::<(WarmUp, gd_game_core::visuals::Hidden)>();
    }
}

/// `rec`'s baked `warmUpEffectName`, an empty field read as none.
fn warm_up_effect(rec: &Record) -> Option<Sym> {
    gd_game_core::skill_fx::name(rec, gd_game_core::skill_fx::One::WarmUpEffect)
        .filter(|s| !s.as_str().is_empty())
}
