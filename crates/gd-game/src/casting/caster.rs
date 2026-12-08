use super::*;

/// Death and the no-action states end what a character's skills have running:
/// - `SkillManager::ImDead`: the current skill is cleared and every active-list and item-list
///   skill gets `Skill::StopSkill` (a channel stops, a charge is cancelled: no hit).
/// - `TakeStunAction::Execute` (sleep, knockdown, immobilize) → `SkillManager::StopCurrentSkill`:
///   a running current skill gets `StopSkill`; a charge cut short keeps what it paid.
///
/// PORT: a dead character's pending [`Casting`] / ally cast would go off on the death
/// animation's `End`, so it ends here, the frame after the character was marked.
#[allow(clippy::type_complexity)]
pub(super) fn stop_skills(
    mut commands: Commands,
    dead: Query<
        Entity,
        (
            With<Dead>,
            Or<(
                With<Casting>,
                With<crate::monster_skills::AllyCast>,
                With<Channel>,
                With<WarmPaid>,
                With<Charge>,
                With<PathCharge>,
            )>,
        ),
    >,
    stunned: Query<
        Entity,
        (
            With<crate::movement::Stunned>,
            Without<Dead>,
            Or<(
                With<Channel>,
                With<Charge>,
                With<PathCharge>,
                With<WarmPaid>,
            )>,
        ),
    >,
) {
    for e in &dead {
        commands.entity(e).try_remove::<(
            Casting,
            crate::monster_skills::AllyCast,
            Channel,
            Charge,
            PathCharge,
            WarmPaid,
        )>();
    }
    for e in &stunned {
        commands
            .entity(e)
            .try_remove::<(Channel, Charge, PathCharge, WarmPaid)>();
    }
}

#[derive(Component)]
pub struct Projectile {
    pub(crate) attacker: Entity,
    /// Its record (the impact sounds).
    pub(crate) record: String,
    pub(crate) skill: Sym,
    pub(crate) level_index: usize,
    /// The weapon hand selected at launch, retained through flight and fragmentation.
    pub(crate) left_hand: bool,
    pub(super) vel: Vec3,
    /// `ProjectileBase.fumbled`, rolled at launch (`ApplyFumbleDamage`).
    pub(crate) fumbled: bool,
    pub(super) left: f32,
    pub(crate) explosion: f32,
    pub(crate) impact_fx: Option<String>,
    pub(crate) flight_fx: Option<Entity>,
    /// Drops explode on reaching the ground.
    pub(super) drop: bool,
    pub(crate) hostile: bool,
    /// Its caster's side, kept for when the caster is gone.
    pub(crate) side: Option<crate::combat::Side>,
    /// `projectileFragmentsName` with `...LaunchNumberMin/Max` and `projectileFragmentRadius`: fragments
    /// fly off level with the ground, 360° / count apart plus ±30° jitter, starting the radius out
    /// (`ProjectileBase::ProcessFragmentation`).
    pub(super) fragments: Vec<(String, u32, u32, f32)>,
    /// Never hits this entity (a fragment's parent target).
    pub(super) exclude: Option<Entity>,
    /// Chance (%) to pierce a target and fly on (`projectilePiercing`).
    pub(crate) pierce: f32,
    pub(super) passed: Vec<Entity>,
    pub(crate) parent: Option<(Sym, usize)>,
    /// Where it was launched (range falloff).
    pub(crate) origin: Vec3,
    /// A `Skill_AttackProjectileDebuf`'s buff, landed on what it hits instead of an attack.
    pub(super) debuf: Option<ProjectileDebuf>,
    /// The ray radius it hits with, now: `radius` × (1 + `grow` / 2); a target counts when the
    /// ray from the last position passes within its bounding box
    /// (`ProjectileBase::GetTargetsAlongPath`).
    pub(crate) touch: f32,
    /// `actorRadius`.
    pub(super) radius: f32,
    /// `ProjectileBase.growth`: `projectileScaleFactor` per second since launch, up to the factor
    /// (`ProjectileBase::UpdateSelf`; `grow_max` is the factor, 0: it never grows).
    pub(super) grow: f32,
    pub(super) grow_max: f32,
    /// `minimumDistance` (`ProjectileFireballLike::Load`, `ProjectileGrenade::Load`): a target nearer
    /// than this to the launch point is not found along the path.
    pub(super) min_distance: f32,
    /// `explodeOnMiss`: stopped by the world (or at the end of its flight) it still explodes.
    pub(crate) explode_on_miss: bool,
    /// Its skill is a `Skill_AttackProjectileSpawnPet`: its end summons.
    pub(crate) spawns_pet: bool,
    /// A `Skill_AttackProjectileChain`'s spark list, collected at launch: the impact attacks
    /// every entry (`Skill_AttackProjectileChain::TargetResult`).
    pub(crate) chain: Vec<Entity>,
}

impl Projectile {
    /// Attacker, hostile, record: what `ProjectileBase::NotifyMonsters` reads.
    pub fn owner(&self) -> (Entity, bool, &str) {
        (self.attacker, self.hostile, &self.record)
    }
}

pub(super) fn init_caster(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    players: Query<Entity, (With<Player>, Without<Caster>)>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    data: Res<GameData>,
) {
    for e in &players {
        let mut slots: [Option<Sym>; SLOTS] = Default::default();
        let page = |bar: &gd_formats::save::gdc::HotSlotBar| {
            let mut p: [Option<Sym>; SLOTS] = Default::default();
            for (i, s) in bar.slots.iter().take(SLOTS).enumerate() {
                // The potion / evade / scroll options as their records.
                use gd_formats::save::gdc::HotSlot;
                p[i] = match s {
                    HotSlot::Skill { skill, .. } if !skill.is_empty() => Some(Sym::new(skill)),
                    HotSlot::Plain(2) => Some(health_potion()),
                    HotSlot::Plain(3) => Some(energy_potion()),
                    HotSlot::Plain(5) => Some(gd_game_core::fixed_sym!(crate::evade::EVADE)),
                    HotSlot::Scroll { a, .. } if !a.is_empty() => Some(Sym::new(a)),
                    _ => None,
                };
            }
            p
        };
        // Each bar is the page of one skill set (`id`); the player starts in set 0.
        let mut sets = alloc::collections::BTreeMap::new();
        if let Some(c) = loaded.as_ref() {
            for bar in &c.0.ui.bars {
                sets.insert(bar.id as i32, page(bar));
            }
            if !sets.contains_key(&0)
                && let Some(b) = c.0.ui.bars.first()
            {
                sets.insert(0, page(b));
            }
        }
        if let Some(p) = sets.remove(&0) {
            slots = p;
        } else if loaded.is_none() {
            // A new character: the hotbar the game gives it.
            slots = page(&gd_formats::save::gdc::HotSlotBar {
                id: 0,
                slots: crate::save::new_hotbar(),
            });
        }
        #[cfg(feature = "dev")]
        for (n, rec) in &hooks.gameplay.slot {
            if *n < SLOTS {
                slots[*n] = Some(Sym::new(rec));
            }
        }

        let mut caster = Caster {
            slots,
            energy: f32::MAX,
            // `CharacterBio` starts untainted and empty-pooled, loaded or new.
            drain: 0.0,
            untainted: true,
            cooldowns: Cooldowns::default(),
            stored_cooldowns: Vec::new(),
            sets,
            set: 0,
            shown: 0,
        };
        // Weapon set II active: its mouse slots are the shown ones.
        if loaded
            .as_ref()
            .and_then(|c| c.0.inventory.data.as_ref())
            .is_some_and(|d| d.use_alternate != 0)
        {
            crate::weapon_sets::swap_mouse_slots(&mut caster);
        }
        if caster.slots[SLOT_LEFT].is_none() {
            caster.slots[SLOT_LEFT] = Some(default_attack());
        }
        info!(
            "hotbar: {:?}",
            caster
                .slots
                .iter()
                .map(|s| s
                    .map(|p| p.as_str())
                    .map(|p| p.rsplit('/').next().unwrap_or(p)))
                .collect::<Vec<_>>()
        );
        let spell = spell_left(&data, &caster);
        let mut ec = commands.entity(e);
        ec.put(caster);
        if spell {
            ec.put(SpellAttacker);
        }
    }
}

pub(super) fn sync_spell_attacker(
    mut commands: Commands,
    data: Res<GameData>,
    players: Query<(Entity, &Caster, Has<SpellAttacker>), (With<Player>, Changed<Caster>)>,
) {
    for (e, caster, has) in &players {
        match (spell_left(&data, caster), has) {
            (true, false) => {
                commands.entity(e).try_put(SpellAttacker);
            }
            (false, true) => {
                commands.entity(e).try_strip::<SpellAttacker>();
            }
            _ => {}
        }
    }
}

/// The player's energy, one `CharacterBio::Update` tick:
/// - `CharacterBio::GetManaRegenValue`: the sheet's `energy_regen_per_sec` (a negative one drains);
/// - the restore pool ([`PotionOverTime`]) releases `max / manaFeedRate` per second, the drain pool
///   ([`Caster::drain`]) `max / manaDrainRate` per second (`playerresourcebehavior.dbr`; stock 1 s, so a full bar
///   a second), `max` being the maximum less the toggles' reserve (`CharacterBio::GetManaReserve`);
/// - in one expression, `energy = clamp(((regen + energy) + restore release) − drain release, 0, max)`.
///
/// Energy spent is not taken at once: `Skill::SubtractManaCost`, every other skill payment
/// (`Skill::GetManaCost` → `SkillManager::SubtractMana`), a toggle's upkeep
/// (`SkillActivatedBuffSelf::ApplyActiveCosts`: `skillActiveManaCost` × the frame, then the skill ends when
/// `GetCurrentMana` ≤ 0: every toggle with an energy cost switches off, [`end_costly_toggles`]) and an enemy's
/// mana burn (`CombatAttributeAbsDamage_ManaBurn::Execute`, at most the current energy) are queued by
/// [`Caster::spend`]. Everything that reads the energy sees the current mana only, as the game does:
/// `Skill::IsManaAvailable` (`GetCurrentMana` ≥ cost), a channel's stop (`GetCurrentMana` under its cost), the
/// HUD orb and the character window (`GetCurrentMana`), so several casts in quick succession can pass while the
/// drain is pending. The shapeshift form pays its own ([`crate::shapeshift`]), so its share is not taken twice.
///
/// Untainted bio: while [`Caster::untainted`] the update holds the energy at the full maximum (the reserve is
/// not taken off) and empties both pools instead of the tick above (`CharacterBio::Update` with the bio's
/// tainted flag clear). The flag is cleared by [`Caster::spend`] (a free skill included), by an attack on or by
/// the player, a potion, an attribute point or a lost life point ([`crate::constitution`]); it is not saved, so
/// a loaded character starts untainted, and `Character::StartRespawn` does not reset it (the death already
/// cleared it). PORT: a restore pool already present counts as a bonus taken (`Character::TakeBonus`).
#[allow(clippy::type_complexity)]
pub(super) fn regen_and_cooldowns(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    mut q: Query<(
        Entity,
        &mut Caster,
        &Combatant,
        Option<&crate::shapeshift::Shapeshifted>,
        Option<&mut Loadout>,
        Option<&mut PotionOverTime>,
        Has<Dead>,
    )>,
    (mut rates, mut fresh): (Local<Option<(f32, f32)>>, gd_game_core::session::NewSession),
) {
    // A new session may run another mod's records.
    if fresh.begun() {
        *rates = None;
    }
    let (feed, drain_rate) = *rates.get_or_insert_with(|| {
        let behavior = data.db.get("records/game/playerresourcebehavior.dbr");
        (
            resource_behavior(&data).2,
            behavior
                .and_then(|r| r.f32("manaDrainRate"))
                .unwrap_or(1.0)
                .max(0.01),
        )
    });
    let dt = time.delta_secs();
    for (e, mut c, cb, form, loadout, mut pool, dead) in &mut q {
        let c = c.bypass_change_detection();
        c.cooldowns.tick(dt);
        // `CharacterBio::Update` regenerates only while life is above 0.
        if dead {
            continue;
        }
        let cost = cb.profile.active_costs[1] - form.map_or(0.0, |f| f.drain());
        if cost > 1.0e-3 {
            c.spend(cost * dt);
        }
        let sheet = &cb.profile.sheet;
        c.untainted &= pool.is_none();
        if c.untainted {
            c.energy = sheet.energy;
            c.drain = 0.0;
            continue;
        }
        // Held to max − the switched-on toggles' reserve × (1 − reduction %), at least 0
        // (`CharacterBio::GetManaReserve`).
        let max = sheet.usable_energy();
        let regen = sheet.energy_regen_per_sec * dt;
        let restore = pool.as_mut().map_or(0.0, |p| {
            let release = (max / feed * dt).min(p.energy);
            p.energy = (p.energy - release).max(0.0);
            release
        });
        let release = (max / drain_rate * dt).min(c.drain);
        c.drain = (c.drain - release).max(0.0);
        c.energy = (((regen + c.energy) + restore) - release).max(0.0).min(max);
        if cost > 1.0e-3
            && c.energy <= 0.0
            && let Some(mut l) = loadout
        {
            end_costly_toggles(&mut commands, &data, e, &mut l);
        }
    }
}

/// `ApplyActiveCosts` with no energy left: the toggles with a `skillActiveManaCost` end (switched off).
#[cold]
fn end_costly_toggles(commands: &mut Commands, data: &GameData, e: Entity, l: &mut Loadout) {
    let mut ended = false;
    let toggles = l
        .skills
        .skills
        .iter()
        .filter(|(_, lv)| *lv > 0)
        .map(|&(s, _)| s)
        .chain(l.item_toggles(&data.db).into_iter().map(|t| t.0))
        .collect::<Vec<_>>();
    for s in toggles {
        let Some(r) = data.db.get(s.as_str()) else {
            continue;
        };
        if r.class == "Skill_Shapeshift"
            || !gd_sim::skills::is_toggle(&r.class)
            || l.skills.switched_off(s)
        {
            continue;
        }
        let prof = gd_sim::skills::profile_record_ref(&data.db, s.as_str()).unwrap_or(r);
        if gd_sim::stats::level_value(prof, "skillActiveManaCost", 0).unwrap_or(0.0) > 0.0 {
            l.skills.inactive.insert(s);
            ended = true;
        }
    }
    if ended {
        l.skills.touched();
        commands.entity(e).put(ProfileDirty);
    }
}
