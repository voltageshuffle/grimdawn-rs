use super::*;

/// The player's damage toggles (`Skill_BuffAttackRadiusToggled`, learned or a worn item's) as its [`DamageAuras`]
/// while they are on; a timed aura keeps running. An aura that stays on keeps its tick timer.
pub(super) fn player_damage_toggles(
    mut commands: Commands,
    data: Res<GameData>,
    mut q: Query<
        (
            Entity,
            &Loadout,
            &gd_game_core::player::EffectiveSkills,
            Option<&mut DamageAuras>,
        ),
        (
            With<Player>,
            Or<(
                Changed<Loadout>,
                Changed<gd_game_core::player::EffectiveSkills>,
            )>,
        ),
    >,
) {
    for (e, l, eff, auras) in &mut q {
        let want: Vec<(Sym, usize)> = l
            .skills_and_item_toggles()
            .filter(|&(s, lv)| {
                lv > 0
                    && data
                        .db
                        .get_sym(s)
                        .is_some_and(|r| r.class == "Skill_BuffAttackRadiusToggled")
                    && l.skill_active(data.db, s)
            })
            .map(|(s, _)| {
                let li = l.skill_level(data.db, eff, s).max(1) as usize - 1;
                (s, li)
            })
            .collect();
        let toggle = |a: &DamageAura| {
            a.left.is_none()
                && data
                    .db
                    .get_sym(a.skill)
                    .is_some_and(|r| r.class == "Skill_BuffAttackRadiusToggled")
        };
        let have: Vec<(Sym, usize)> = auras
            .as_ref()
            .map(|a| {
                a.0.iter()
                    .filter(|a| toggle(a))
                    .map(|a| (a.skill, a.level_index))
                    .collect()
            })
            .unwrap_or_default();
        if have == want {
            continue;
        }
        let new: Vec<DamageAura> = want
            .iter()
            .filter(|w| !have.contains(w))
            .filter_map(|&(s, li)| data.db.get_sym(s).map(|r| DamageAura::new(r, s, li, false)))
            .collect();
        match auras {
            Some(mut a) => {
                a.0.retain(|x| {
                    !toggle(x) || want.iter().any(|w| w.0 == x.skill && w.1 == x.level_index)
                });
                a.0.extend(new);
            }
            None => {
                commands.entity(e).try_put(DamageAuras(new));
            }
        }
    }
}

#[derive(Default)]
pub(super) struct AuraScratch {
    /// The grid's bodies' entities, in `all`'s order.
    ids: Vec<Entity>,
    near: Vec<usize>,
    targets: Vec<(Entity, Vec3)>,
    grid: crate::combat::grid::BodyGrid,
}

#[allow(clippy::too_many_arguments)] // the engine system params
pub(super) fn damage_auras(
    mut commands: Commands,
    time: Res<Time>,
    mut q: Query<(Entity, &GlobalTransform, &mut DamageAuras), Without<Dead>>,
    all: Query<
        (
            Entity,
            &GlobalTransform,
            &Combatant,
            crate::combat::VictimSide,
        ),
        Without<Dead>,
    >,
    sides: Query<crate::combat::SideData>,
    players: Query<(), With<Player>>,
    mut hits: MessageWriter<SkillHit>,
    mut scratch: Local<AuraScratch>,
) {
    let dt = time.delta_secs();
    let AuraScratch {
        ids,
        near,
        targets,
        grid,
    } = &mut *scratch;
    // Indexed at the first pass; candidates in `all`'s order keep the shuffle's draws the full scan's.
    ids.clear();
    let mut indexed = false;
    for (e, gt, mut auras) in &mut q {
        auras.0.retain_mut(|a| {
            a.left.is_none_or(|l| {
                a.left = Some(l - dt);
                l - dt > 0.0
            })
        });
        for a in &mut auras.0 {
            a.timer -= dt;
            if a.timer > 0.0 {
                continue;
            }
            a.timer += a.interval;
            let side = crate::combat::Side::lookup(&sides, e, a.hostile);
            if !indexed {
                indexed = true;
                ids.extend(all.iter().map(|f| f.0));
                grid.rebuild(all.iter().map(|(_, t, c, _)| c.body_box(&t.affine())));
            }
            let at = gt.translation();
            grid.near(at, a.radius, near);
            targets.clear();
            targets.extend(near.iter().filter_map(|&i| {
                let (t, gt, _, v) = all.get(ids[i]).ok()?;
                (t != e && side.hits(&v) && grid.body(i).meets_sphere(at.to_array(), a.radius))
                    .then(|| (t, gt.translation()))
            }));
            if let Some(n) = a.max_targets {
                gd_game_core::rng::shuffle(targets);
                targets.truncate(n);
            }
            for &(t, at) in targets.iter() {
                hits.write(SkillHit {
                    left_hand: false,
                    attacker: e,
                    target: t,
                    skill: a.skill,
                    level_index: a.level_index,
                    parent: None,
                    scale: 1.0,
                    projectile: false,
                    fumbled: false,
                });
                // `SkillActivated::CameraShake` per bolt: the player's own shake, or an `Actor` event that shakes
                // only a camera that sees it.
                if let Some((secs, amp)) = a.shake {
                    commands.write_message(gd_game_core::visuals::CameraShake {
                        ms: (secs * 1000.0).trunc(),
                        amp,
                        at: gt.translation(),
                        own: players.contains(e),
                    });
                }
                if let Some(l) = a.bolt {
                    commands.spawn(gd_game_core::visuals::PendingBolt {
                        record: l,
                        from: gt.translation() + Vec3::Y * 1.5,
                        to: at + Vec3::Y,
                    });
                }
            }
        }
    }
}

/// The life / energy part of a skill's `GAME::Bonus` (`GetSkillModifierData`: the record at the level plus its
/// modifiers'), given with `Character::TakeBonus(bonus, slow = false)` by `Skill_BuffRadius::TargetResult`,
/// `Skill_BuffOther::TargetResult`, `Skill_GiveBonus::TargetResult` and `Skill_BuffSelfToggled::ReceiveActiveUpdate`.
/// A held buff's periodic one is [`Bonus::buff_duration`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bonus {
    pub life: f32,
    pub life_pct: f32,
    pub life_slow: f32,
    pub mana: f32,
    pub mana_pct: f32,
    pub mana_slow: f32,
}

impl Bonus {
    /// `f`: the record's value at the level plus its modifiers'.
    pub fn of(f: impl Fn(&str) -> f32) -> Self {
        Self {
            life: f("skillLifeBonus"),
            life_pct: f("skillLifePercent"),
            life_slow: f("skillLifePercentSlow"),
            mana: f("skillManaBonus"),
            mana_pct: f("skillManaPercent"),
            mana_slow: f("skillManaPercentSlow"),
        }
    }

    pub fn of_record(
        db: &gd_formats::vfs::Database,
        rec: &Record,
        li: usize,
        mods: &[(Sym, usize)],
    ) -> Self {
        let mods: Vec<(&Record, usize)> = mods
            .iter()
            .filter_map(|(m, l)| db.get_sym(*m).map(|r| (r, *l)))
            .collect();
        Self::of(|k| level_f(rec, k, li) + mods.iter().map(|(r, l)| level_f(r, k, *l)).sum::<f32>())
    }

    /// A held buff's bonus every 1000 ms (`SkillBuff::Update`, first at once; `Skill_BuffSelfToggled::Update`,
    /// timer zeroed by `ReceiveActiveUpdate`): `skillLifeBonusBuffDuration` / `skillLifePercentBuffDuration`, when
    /// either is non-zero.
    pub fn buff_duration(f: impl Fn(&str) -> f32) -> Self {
        Self {
            life: f("skillLifeBonusBuffDuration"),
            life_pct: f("skillLifePercentBuffDuration"),
            ..default()
        }
    }

    pub fn is_zero(&self) -> bool {
        *self == Self::default()
    }

    /// `CharacterBio::TakeBonus` with `slow = false`: life + % of max life × (1 + healing increase + % healing
    /// increase), energy + % of max energy, + the flat energy, life + flat × (1 + healing increase), + the slow %
    /// of max life × (1 + healing increase) and energy + the slow % of max energy, all at once; each capped at the
    /// maximum. `energy`: the holder's current energy (monsters keep none here).
    pub fn apply(
        &self,
        sheet: &gd_sim::stats::CharacterSheet,
        life: &mut f32,
        energy: Option<&mut f32>,
    ) {
        let (lmax, emax) = (sheet.life, sheet.energy);
        let h = sheet.heal_increase * 0.01;
        *life = (*life + bonus_life(sheet, 0.0, self.life_pct)).min(lmax);
        *life = (*life + self.life * (1.0 + h)).min(lmax);
        *life = (*life + (self.life_slow * 0.01 * lmax * (1.0 + h)).max(0.0)).min(lmax);
        if let Some(e) = energy {
            *e = (*e + self.mana_pct * 0.01 * emax).min(emax);
            *e = (*e + self.mana).min(emax);
            *e = (*e + self.mana_slow * 0.01 * emax).min(emax);
        }
    }

    pub fn apply_to(&self, w: &mut World, who: Entity) {
        if self.is_zero() || w.get::<Dead>(who).is_some() {
            return;
        }
        let mut energy = w
            .get::<Caster>(who)
            .map(|k| k.energy)
            .or_else(|| w.get::<crate::pets::Pet>(who).map(|p| p.energy));
        let Some(c) = w.get::<Combatant>(who) else {
            return;
        };
        let mut life = c.life;
        self.apply(
            &w.resource::<Profiles>()[c.profile].sheet,
            &mut life,
            energy.as_mut(),
        );
        w.get_mut::<Combatant>(who).expect("read above").life = life;
        debug!("bonus on {who}: {self:?} -> life {life:.0}");
        if let Some(e) = energy {
            if let Some(mut k) = w.get_mut::<Caster>(who) {
                k.energy = e;
            } else if let Some(mut p) = w.get_mut::<crate::pets::Pet>(who) {
                p.energy = e;
            }
        }
    }

    pub fn queue(self, commands: &mut Commands, who: Entity) {
        if !self.is_zero() {
            commands.queue(move |w: &mut World| self.apply_to(w, who));
        }
    }
}

fn loadout_toggles(
    db: &gd_formats::vfs::Database,
    l: &Loadout,
    effective: &gd_sim::skills::SkillBook,
) -> Vec<(Sym, usize)> {
    let mut out = Vec::new();
    for (s, lv) in l.skills_and_item_toggles() {
        if lv > 0 && l.skill_active(db, s) {
            let li = l.skill_level(db, effective, s).max(1) as usize - 1;
            out.push((s, li));
        }
    }
    out
}

pub(super) fn shields_and_buff_heals(
    mut s: ParamSet<(
        (Res<Time>, Query<&mut Shields>),
        (
            Commands,
            Res<Time>,
            Res<GameData>,
            Query<
                (
                    Entity,
                    Option<Ref<Loadout>>,
                    Option<Ref<gd_game_core::player::EffectiveSkills>>,
                    Option<&gd_game_core::weapon_pool::SkillLinks>,
                    Option<&crate::monster_skills::MonsterSkills>,
                    Option<&crate::pets::Pet>,
                    Option<&mut SelfBuffHeals>,
                    Option<&mut SelfBuffToggles>,
                ),
                (
                    Without<Dead>,
                    With<Combatant>,
                    Or<(
                        With<Caster>,
                        With<Loadout>,
                        With<crate::monster_skills::MonsterSkills>,
                        With<crate::pets::Pet>,
                    )>,
                ),
            >,
        ),
    )>,
    mut on: Local<Vec<(Sym, usize)>>,
) {
    let (a0, a1) = s.p0();
    shields(a0, a1);
    let (a0, a1, a2, a3) = s.p1();
    self_buff_heals(a0, a1, a2, a3, &mut on);
}

/// A skill record's class as [`self_buff_heals`] keeps it, baked once per record: (a self buff or a `SkillBuff`,
/// a `Skill_BuffRadius*`).
fn heal_class(rec: &Record) -> (bool, bool) {
    static BAKED: gd_formats::arz::Side<(bool, bool)> = gd_formats::arz::Side::new();
    *BAKED.get_or_fresh(rec, || {
        (
            is_self_buff_class(rec.class) || rec.class.starts_with("SkillBuff"),
            rec.class.starts_with("Skill_BuffRadius"),
        )
    })
}

/// `Skill_BuffSelfToggled::Update`: while a self buff is on, every 1000 ms (the first in the update after it went
/// on) its holder takes [`Bonus::buff_duration`]. Runs for the player's timed buffs and switched-on self toggles,
/// a monster's / pet's timed buffs and toggles.
#[allow(clippy::type_complexity)] // ECS query tuple
pub(super) fn self_buff_heals(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    mut q: Query<
        (
            Entity,
            Option<Ref<Loadout>>,
            Option<Ref<gd_game_core::player::EffectiveSkills>>,
            Option<&gd_game_core::weapon_pool::SkillLinks>,
            Option<&crate::monster_skills::MonsterSkills>,
            Option<&crate::pets::Pet>,
            Option<&mut SelfBuffHeals>,
            Option<&mut SelfBuffToggles>,
        ),
        (
            Without<Dead>,
            With<Combatant>,
            Or<(
                With<Caster>,
                With<Loadout>,
                With<crate::monster_skills::MonsterSkills>,
                With<crate::pets::Pet>,
            )>,
        ),
    >,
    on: &mut Vec<(Sym, usize)>,
) {
    let dt = time.delta_secs();
    let db = &data.db;
    for (e, loadout, effective, links, ms, pet, heals, mut toggle_cache) in &mut q {
        let fresh_toggles: Vec<(Sym, usize)>;
        let loadout_on: &[(Sym, usize)] = match (loadout.as_deref(), effective.as_deref()) {
            (Some(l), Some(eff)) => match toggle_cache.as_mut() {
                Some(c) => {
                    if loadout.as_ref().is_some_and(|r| r.is_changed())
                        || effective.as_ref().is_some_and(|r| r.is_changed())
                    {
                        c.0 = loadout_toggles(db, l, eff);
                    }
                    &c.0
                }
                None => {
                    fresh_toggles = loadout_toggles(db, l, eff);
                    commands
                        .entity(e)
                        .try_put(SelfBuffToggles(fresh_toggles.clone()));
                    &fresh_toggles
                }
            },
            _ => &[],
        };
        let timed = loadout
            .as_deref()
            .map(|l| l.buffs.list.as_slice())
            .or(ms.map(|m| m.buffs.list.as_slice()))
            .or(pet.map(|p| p.buffs()))
            .unwrap_or_default();
        let toggled = ms
            .map(|m| m.toggled())
            .or(pet.map(|p| p.toggled()))
            .unwrap_or_default();
        on.clear();
        on.extend(
            timed
                .iter()
                .filter(|b| b.2 > 0.0)
                .map(|b| (b.0, b.1))
                .chain(loadout_on.iter().chain(toggled).copied()),
        );
        // A buff another character put in the timed list is a `SkillBuff` (same bonus); so is the player's own
        // radius buff, which the engine's pass puts on the player too.
        on.retain(|(s, _)| {
            db.get_sym(*s).is_some_and(|r| {
                let (any, radius) = heal_class(r);
                any || (loadout.is_some() && radius)
            })
        });
        let Some(mut heals) = heals else {
            if !on.is_empty() {
                commands.entity(e).try_put(SelfBuffHeals::default());
            }
            continue;
        };
        heals.0.retain(|(s, _)| on.iter().any(|o| o.0 == *s));
        for &(s, li) in on.iter() {
            let t = match heals.0.iter_mut().find(|h| h.0 == s) {
                Some((_, t)) => {
                    *t -= dt;
                    t
                }
                None => {
                    heals.0.push((s, 0.0));
                    &mut heals.0.last_mut().expect("just pushed").1
                }
            };
            if *t > 0.0 {
                continue;
            }
            *t = 1.0;
            let Some(rec) = db.get_sym(s).map(|r| {
                gd_sim::skills::profile_name(r)
                    .and_then(|b| db.get(b))
                    .unwrap_or(r)
            }) else {
                continue;
            };
            let mods: Vec<(&Record, usize)> = links
                .map_or(&[][..], |l| l.mods_of(s))
                .iter()
                .filter_map(|(m, l)| db.get_sym(*m).map(|r| (r, *l)))
                .collect();
            Bonus::buff_duration(|k| {
                level_f(rec, k, li) + mods.iter().map(|(r, l)| level_f(r, k, *l)).sum::<f32>()
            })
            .queue(&mut commands, e);
        }
    }
}

pub(super) fn shields(time: Res<Time>, mut q: Query<&mut Shields>) {
    let dt = time.delta_secs();
    for mut s in &mut q {
        if s.0.iter().all(|s| s.left.is_none()) {
            continue;
        }
        for s in &mut s.0 {
            if let Some(l) = s.left.as_mut() {
                *l -= dt;
            }
        }
        s.0.retain(|s| s.left.is_none_or(|l| l > 0.0));
    }
}
