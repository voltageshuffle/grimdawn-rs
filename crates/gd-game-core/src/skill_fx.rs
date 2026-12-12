//! Skill-effect data and pure resolvers: weapon enchantments ([`WeaponEnchantments`]), the toggle-effect marker
//! ([`ToggleFx`]) and the modifier visual-override resolvers.
//!
//! Modifier visual overrides: every getter takes the last *learned* modifier (only those `IsSkillEnabled`) that
//! sets the field, and only when none does, the last such *gear* modifier (`GetItemSkillModifiers`), else the
//! skill's own field. Per-level lists are indexed by the skill's level (clamped to the list).
use crate::options::GameOptions;
use crate::prelude::*;
use crate::visuals::BuffFx;
use crate::weapon_pool::SkillLinks;
use gd_formats::arz::{Derived, RawValue, Record, Side};
use gd_formats::options::Opt;
use gd_formats::sym::Sym;
use gd_formats::vfs::Database;

/// The weapon enchantments of the buffs on a character: (skill or buff record, `WeaponEnchantmentPak` record),
/// oldest first.
#[derive(Component, Default, Debug)]
pub struct WeaponEnchantments {
    pub list: Vec<(Sym, Sym)>,
    pub sig: u64,
}

impl WeaponEnchantments {
    /// The pak its weapons wear: the newest (`RemoveWeaponEnchantment` hands over the list's last).
    pub fn shown(&self) -> Option<Sym> {
        self.list.last().map(|(_, p)| *p)
    }
}

/// A `WeaponEnchantmentPak` record's values, read once ([`EnchPak::of`]).
pub struct EnchPak {
    /// `projectileName`: what a ranged weapon fires while it is shown.
    pub projectile: Option<Sym>,
    /// `(swipe, hit)` sound paks by [`EnchKind`].
    pub sounds: [(Option<&'static str>, Option<&'static str>); 4],
}

/// Which of a pak's sound pairs a weapon plays (`WeaponEnchantmentPak::Load`).
#[derive(Clone, Copy)]
pub enum EnchKind {
    Melee,
    Ranged1h,
    Ranged2h,
    Staff,
}

impl EnchPak {
    /// `None` for an unknown record.
    pub fn of(db: &Database, pak: Sym) -> Option<&'static EnchPak> {
        static BAKED: Side<EnchPak> = Side::new();
        let rec = db.get_sym(pak)?;
        BAKED.get(rec, || {
            let field = |k: &str| rec.str(k).filter(|s| !s.is_empty());
            EnchPak {
                projectile: rec.str("projectileName").map(Sym::new),
                sounds: [
                    (field("meleeSwipeSound"), field("meleeHitSound")),
                    (field("ranged1hSwipeSound"), field("ranged1hHitSound")),
                    (field("ranged2hSwipeSound"), field("ranged2hHitSound")),
                    (field("staffSwipeSound"), field("staffHitSound")),
                ],
            }
        })
    }

    pub fn sounds(&self, kind: EnchKind) -> (Option<&'static str>, Option<&'static str>) {
        self.sounds[kind as usize]
    }
}

/// On a [`BuffFx`] spawned for a toggle's character effects: the paks it was started from.
#[derive(Component)]
pub struct ToggleFx(pub Vec<&'static str>);

pub fn level_str(rec: &Record, key: &str, li: usize) -> Option<&'static str> {
    gd_sim::stats::level_str(rec, key, li)
}

/// A skill's target effect pak (`Skill::GetTargetFX`): the modifiers' `targetFxPakOverride` (per level, module-doc
/// order), else the skill's own `targetFxPakName` (per level, clamped). `mods`: the enabled gear modifiers, then the
/// learned ones.
pub fn target_fx(rec: &Record, li: usize, mods: &[(&Record, usize)]) -> Option<Sym> {
    mods.iter()
        .rev()
        .find_map(|(m, _)| baked(m).lvl(Lvl::TargetFxOverride, li))
        .or_else(|| baked(rec).lvl(Lvl::TargetFx, li))
}

/// The modifiers whose visual overrides apply to `skill`, in the order the resolvers take them: the gear ones (only
/// the enabled), then the learned ones.
pub fn override_mods<'a>(
    db: &'a Database,
    links: Option<&SkillLinks>,
    book: Option<&gd_sim::skills::SkillBook>,
    skill: Sym,
) -> Vec<(&'a Record, usize)> {
    let mut out = Vec::new();
    override_mods_into(db, links, book, skill, &mut out);
    out
}

/// [`override_mods`] into the caller's reused buffer (cleared first).
pub fn override_mods_into<'a>(
    db: &'a Database,
    links: Option<&SkillLinks>,
    book: Option<&gd_sim::skills::SkillBook>,
    skill: Sym,
    out: &mut Vec<(&'a Record, usize)>,
) {
    out.clear();
    let names = links.map_or(&[][..], |l| l.mods_of(skill));
    let learned = |m: Sym| book.is_none_or(|b| b.level(m) > 0);
    for want_learned in [false, true] {
        out.extend(
            names
                .iter()
                .filter(|(m, _)| learned(*m) == want_learned)
                .filter_map(|&(m, ml)| db.get_sym(m).map(|r| (r, ml))),
        );
    }
}

/// The single-valued effect fields ([`Baked::one`]), by the key they read.
#[derive(Clone, Copy)]
pub enum One {
    LightningOverride,
    Lightning,
    FragmentsOverride,
    Fragments,
    Particle1Override,
    Particle2Override,
    Particle3Override,
    Particle1,
    Particle2,
    Particle3,
    Attach1,
    Attach2,
    Attach3,
    Beam,
    StartEffect,
    EndEffect,
    CastAura,
    ChaosBeam,
    ActivatedAura,
    BonusEffect,
    TrailEffect,
    EffectEntity,
    ExplosionEffect,
    FxMesh,
    GroundEffect,
    MutatorFx,
    WaveFxPak,
    WaveFxPakOverride,
    WaveEffect,
    WaveEffectOverride,
    LineEffect,
    LineEffectOverride,
    ProjectileFxOverride,
    AdditionalProjectileFx,
    WarmUpEffect,
}

const ONE_KEYS: [&str; 35] = [
    "lightningOverride",
    "lightningName",
    "projectileFragmentsOverride",
    "projectileFragmentsName",
    "particleEffect1Override",
    "particleEffect2Override",
    "particleEffect3Override",
    "particleEffectName1",
    "particleEffectName2",
    "particleEffectName3",
    "particleEffectAttachPoint1",
    "particleEffectAttachPoint2",
    "particleEffectAttachPoint3",
    "beamName",
    "startEffect",
    "endEffect",
    "skillCastAuraName",
    "chaosBeamName",
    "skillActivatedAuraName",
    "skillBonusEffectName",
    "trailEffect",
    "effectEntity",
    "explosionEffect",
    "fxMesh",
    "groundEffect",
    "mutatorFx",
    "fxPakName",
    "waveFxPakOverride",
    "waveEffectName",
    "waveEffectOverride",
    "lineEffectName",
    "lineEffectOverride",
    "projectileFXOverride",
    "additionalProjectileFX",
    "warmUpEffectName",
];

/// The per-level effect fields ([`Baked::lvl`]), by the key they read.
#[derive(Clone, Copy)]
pub enum Lvl {
    TargetFxOverride,
    TargetFx,
    ProjectileOverride,
    Projectile,
    RadiusEffect,
    Cone,
    RadiusEffectNames,
    ChargeAura,
    EndBuffSelf,
    Warmup,
}

const LVL_KEYS: [&str; 10] = [
    "targetFxPakOverride",
    "targetFxPakName",
    "projectileOverride",
    "skillProjectileName",
    "radiusEffectName",
    "coneName",
    "radiusEffectNames",
    "skillChargeAura",
    "endBuffSelfNames",
    "warmupFxPakName",
];

/// A skill or modifier record's effect names, interned once (the per-cast resolvers never intern).
pub struct Baked {
    one: [Option<Sym>; ONE_KEYS.len()],
    /// Per level (`level_str`: a non-string or empty entry is `None`).
    lvl: [Box<[Option<Sym>]>; LVL_KEYS.len()],
    /// The non-empty `fxChanges`.
    changes: Box<[Sym]>,
    /// The non-empty `projectileNames` (`Skill_AttackProjectileDebuf`).
    debuf: Box<[Sym]>,
    /// The non-empty `skillProjectileName`s.
    projectiles: Box<[Sym]>,
    /// The non-empty `radiusEffectName`s.
    radius_names: Box<[Sym]>,
    /// The first non-empty `charFxPakSelfNames`.
    self_fx: Option<Sym>,
    /// The first `charFxPakOtherNames`.
    other_fx: Option<Sym>,
}

impl Baked {
    fn of(r: &Record) -> Self {
        Self {
            one: ONE_KEYS.map(|k| r.str(k).map(Sym::new)),
            lvl: LVL_KEYS.map(|k| {
                r.get(k)
                    .unwrap_or(&[])
                    .iter()
                    .map(|v| match v {
                        RawValue::Str(s) if !s.is_empty() => Some(Sym::new(s)),
                        _ => None,
                    })
                    .collect()
            }),
            changes: r.strs_iter("fxChanges").map(Sym::new).collect(),
            debuf: r.strs_iter("projectileNames").map(Sym::new).collect(),
            projectiles: r.strs_iter("skillProjectileName").map(Sym::new).collect(),
            radius_names: r.strs_iter("radiusEffectName").map(Sym::new).collect(),
            self_fx: r.strs_iter("charFxPakSelfNames").next().map(Sym::new),
            other_fx: r.strs_iter("charFxPakOtherNames").next().map(Sym::new),
        }
    }

    fn one(&self, k: One) -> Option<Sym> {
        self.one[k as usize]
    }

    /// `level_str`: entry `li`, the last past the end.
    pub fn lvl(&self, k: Lvl, li: usize) -> Option<Sym> {
        let l = &self.lvl[k as usize];
        l.get(li).or_else(|| l.last()).copied().flatten()
    }
}

/// `rec`'s [`Baked`] effect names.
pub fn baked(rec: &Record) -> Derived<'_, Baked> {
    static BAKED: Side<Baked> = Side::new();
    BAKED.get_or_fresh(rec, || Baked::of(rec))
}

/// `rec`'s single-valued effect name `k`.
pub fn name(rec: &Record, k: One) -> Option<Sym> {
    baked(rec).one(k)
}

/// The last of `mods` that sets `k`.
pub fn override_name(mods: &[(&Record, usize)], k: One) -> Option<Sym> {
    override_sym(mods, k)
}

fn override_sym(mods: &[(&Record, usize)], k: One) -> Option<Sym> {
    mods.iter().rev().find_map(|(m, _)| baked(m).one(k))
}

/// `Skill::AddModifierFXChanges`: the `fxChanges` list of the last modifier that has one, to `f`.
pub fn fx_changes<R>(mods: &[(&Record, usize)], f: impl FnOnce(&[Sym]) -> R) -> Option<R> {
    let b = mods
        .iter()
        .rev()
        .map(|(m, _)| baked(m))
        .find(|b| !b.changes.is_empty())?;
    Some(f(&b.changes))
}

/// The first [`fx_changes`] entry when that list has at least `min_len` entries.
pub fn fx_head(mods: &[(&Record, usize)], min_len: usize) -> Option<Sym> {
    fx_changes(mods, |v| (v.len() >= min_len).then(|| v[0])).flatten()
}

fn fx_change_at(mods: &[(&Record, usize)], li: usize) -> Option<Sym> {
    mods.iter().rev().find_map(|(m, _)| {
        let b = baked(m);
        b.changes
            .get(li.min(b.changes.len().checked_sub(1)?))
            .copied()
    })
}

/// The projectile record a projectile skill fires at `li` (`CreateProjectile`): the `fxChanges` entry, else
/// `Skill::GetProjectileName` (`projectileOverride`, else the skill's `skillProjectileName`).
pub fn projectile_name(rec: &Record, li: usize, mods: &[(&Record, usize)]) -> Option<Sym> {
    fx_change_at(mods, li)
        .or_else(|| {
            mods.iter()
                .rev()
                .find_map(|(m, _)| baked(m).lvl(Lvl::ProjectileOverride, li))
        })
        .or_else(|| baked(rec).lvl(Lvl::Projectile, li))
}

/// `Skill_AttackProjectileDebuf::GetProjectileName`: `projectileNames` at `li`, the last past the end.
pub fn debuf_projectile(wrapper: &Record, li: usize) -> Option<Sym> {
    let b = baked(wrapper);
    b.debuf.get(li).or_else(|| b.debuf.last()).copied()
}

/// The `skillProjectileName` entry `li` among the non-empty ones, the last past the end (a dispel's burst effect).
pub fn listed_projectile(rec: &Record, li: usize) -> Option<Sym> {
    let b = baked(rec);
    b.projectiles
        .get(li)
        .or_else(|| b.projectiles.last())
        .copied()
}

/// The `skillProjectileName` entry `li` among the non-empty ones, the first past the end (a lasting area's
/// `ProjectileAreaEffect`).
pub fn area_projectile(rec: &Record, li: usize) -> Option<Sym> {
    let b = baked(rec);
    b.projectiles
        .get(li)
        .or_else(|| b.projectiles.first())
        .copied()
}

/// A `SkillBuff_DebufRadius` profile's `radiusEffectName` entry `li` among the non-empty ones, the last past the end.
pub fn listed_radius_effect(rec: &Record, li: usize) -> Option<Sym> {
    let b = baked(rec);
    b.radius_names
        .get(li)
        .or_else(|| b.radius_names.last())
        .copied()
}

/// `SkillBuff::ReceiveActiveUpdate`: an installed buff shows its `skillCastAuraName` loop while active.
pub fn buff_cast_aura(rec: &Record) -> Option<Sym> {
    rec.class
        .starts_with("SkillBuff")
        .then(|| baked(rec).one(One::CastAura))
        .flatten()
}

/// The skill's `skillActivatedAuraName`.
pub fn activated_aura(rec: &Record) -> Option<Sym> {
    baked(rec).one(One::ActivatedAura)
}

/// The skill's `skillBonusEffectName` (`Skill_GiveBonus`).
pub fn bonus_effect(rec: &Record) -> Option<Sym> {
    baked(rec).one(One::BonusEffect)
}

/// A channel skill's `endEffect`.
pub fn end_effect(rec: &Record) -> Option<Sym> {
    baked(rec).one(One::EndEffect)
}

/// The first non-empty `charFxPakSelfNames` entry.
pub fn self_fx(rec: &Record) -> Option<Sym> {
    baked(rec).self_fx
}

/// The first `charFxPakOtherNames` entry.
pub fn other_fx(rec: &Record) -> Option<Sym> {
    baked(rec).other_fx
}

/// `Skill::GetProjectileFragmentsName`: `projectileFragmentsOverride`, else the skill's `projectileFragmentsName`.
pub fn fragments_name(rec: &Record, mods: &[(&Record, usize)]) -> Option<Sym> {
    override_sym(mods, One::FragmentsOverride).or_else(|| baked(rec).one(One::Fragments))
}

/// `Skill::GetParticleEffect1` / `…2` / `…3` (`slot` 0..3): `particleEffect{n}Override`, else the skill's
/// `particleEffectName{n}`.
pub fn particle_effect(rec: &Record, slot: usize, mods: &[(&Record, usize)]) -> Option<Sym> {
    const OVERRIDE: [One; 3] = [
        One::Particle1Override,
        One::Particle2Override,
        One::Particle3Override,
    ];
    const NAME: [One; 3] = [One::Particle1, One::Particle2, One::Particle3];
    override_sym(mods, OVERRIDE[slot]).or_else(|| baked(rec).one(NAME[slot]))
}

/// `Skill::GetParticleEffectAttach1` / `…2` / `…3`: the skill's `particleEffectAttachPoint{n}` (no override).
pub fn particle_attach(rec: &Record, slot: usize) -> Option<Sym> {
    const POINT: [One; 3] = [One::Attach1, One::Attach2, One::Attach3];
    baked(rec).one(POINT[slot])
}

/// `Skill::GetLightning`: `lightningOverride`, else the skill's `lightningName`.
pub fn lightning(rec: &Record, mods: &[(&Record, usize)]) -> Option<Sym> {
    override_sym(mods, One::LightningOverride).or_else(|| baked(rec).one(One::Lightning))
}

/// `SkillActivated::AddProjectileEffects`: `projectileFXOverride`, else the skill's `additionalProjectileFX`.
pub fn projectile_fx(rec: &Record, mods: &[(&Record, usize)]) -> Option<Sym> {
    override_sym(mods, One::ProjectileFxOverride)
        .or_else(|| baked(rec).one(One::AdditionalProjectileFx))
}

/// The effects a cast adds to its projectile (`AddProjectileEffects`): a weapon-pool attack's pool `parent`'s
/// first (with the parent's own modifiers), then the skill's ([`projectile_fx`] each).
pub fn projectile_effects<'a>(
    db: &'a Database,
    links: Option<&SkillLinks>,
    book: Option<&gd_sim::skills::SkillBook>,
    rec: &Record,
    mods: &[(&Record, usize)],
    parent: Option<Sym>,
    scratch: &mut Vec<(&'a Record, usize)>,
) -> [Option<Sym>; 2] {
    let parent_fx = parent.and_then(|p| {
        let r = db.get_sym(p)?;
        override_mods_into(db, links, book, p, scratch);
        projectile_fx(r, scratch)
    });
    [parent_fx, projectile_fx(rec, mods)]
}

/// The radius family's effect at `li` (`CreateVisualEffect`): the `fxChanges` entry, else the skill's
/// `radiusEffectName` (per level, clamped).
pub fn radius_effect(rec: &Record, li: usize, mods: &[(&Record, usize)]) -> Option<Sym> {
    fx_change_at(mods, li).or_else(|| baked(rec).lvl(Lvl::RadiusEffect, li))
}

/// A beam skill's `beamName`, `startEffect` and `endEffect` (`Skill_AttackSpellBeam::ActivateNow`): an
/// `fxChanges` list of three or more replaces all three by its first entries.
pub fn beam_effects(rec: &Record, mods: &[(&Record, usize)]) -> [Option<Sym>; 3] {
    fx_changes(mods, |v| {
        (v.len() >= 3).then(|| [0, 1, 2].map(|i| Some(v[i])))
    })
    .flatten()
    .unwrap_or_else(|| {
        let b = baked(rec);
        [One::Beam, One::StartEffect, One::EndEffect].map(|k| b.one(k))
    })
}

/// `Skill_AttackSpellCone::ActivateNow`: the cone effect is `coneName` at `li` (clamped), replaced by
/// the first `fxChanges` entry when a modifier has a list.
pub fn cone_effect(rec: &Record, li: usize, mods: &[(&Record, usize)]) -> Option<Sym> {
    fx_head(mods, 1).or_else(|| baked(rec).lvl(Lvl::Cone, li))
}

/// `Skill_AttackRadiusSpin::ApplyCastVisualEffects`: the spin's cast aura, the profile's
/// `skillCastAuraName`, replaced by the `fxChanges` entry at `li`.
pub fn spin_aura(rec: &Record, li: usize, mods: &[(&Record, usize)]) -> Option<Sym> {
    fx_change_at(mods, li).or_else(|| baked(rec).one(One::CastAura))
}

/// `Skill_AttackRadiusGrow::ApplyCastVisualEffects`: the grow step of `radius`, the last
/// `radiusEffectSize` entry it reaches (0 when it reaches none).
pub fn grow_step(rec: &Record, radius: f32) -> usize {
    rec.f32s_iter("radiusEffectSize")
        .enumerate()
        .filter(|(_, s)| radius >= *s)
        .last()
        .map_or(0, |(i, _)| i)
}

/// `Skill_AttackRadiusGrow::ApplyCastVisualEffects`: the effect of grow step `step`, `radiusEffectNames` at the
/// step (clamped; none without the list), replaced by the `fxChanges` entry at the step.
pub fn grow_effect(rec: &Record, step: usize, mods: &[(&Record, usize)]) -> Option<Sym> {
    let b = baked(rec);
    if b.lvl[Lvl::RadiusEffectNames as usize].is_empty() {
        return None;
    }
    fx_change_at(mods, step).or_else(|| b.lvl(Lvl::RadiusEffectNames, step))
}

/// `Skill_WeaponPool_ChargedScaling::SetChargeEffect`: the effect of `charges` charges (none at 0),
/// `SkillProfile::GetChargeAuraName` (`skillChargeAura` at `charges` − 1, clamped) replaced by the `fxChanges`
/// entry there.
pub fn charge_aura(rec: &Record, charges: u32, mods: &[(&Record, usize)]) -> Option<Sym> {
    let i = (charges as usize).checked_sub(1)?;
    fx_change_at(mods, i).or_else(|| baked(rec).lvl(Lvl::ChargeAura, i))
}

/// `Skill_AttackSpellChaos::Update`: each new beam's `ChaosBeam` record, the first `fxChanges` entry
/// when a modifier has a list, else `chaosBeamName`.
pub fn chaos_beam(rec: &Record, mods: &[(&Record, usize)]) -> Option<Sym> {
    fx_head(mods, 1).or_else(|| baked(rec).one(One::ChaosBeam))
}

/// The looping aura of a timed self buff (the skill record), `None` for any other record.
pub fn timed_aura(rec: &Record) -> Option<Sym> {
    (rec.class == "Skill_BuffSelfDuration")
        .then(|| activated_aura(rec))
        .flatten()
}

/// The projectile a ranged weapon (`base`: its `basicProjectileName`) fires: the shown weapon enchantment's
/// `projectileName` if it has one (`Weapon::GetProjectileName`; read only for `Ranged1h` / `Ranged2h`), else `base`.
pub fn weapon_projectile(
    db: &Database,
    base: Sym,
    ench: Option<&WeaponEnchantments>,
    player: bool,
    options: &GameOptions,
) -> Sym {
    ench.filter(|_| enchantment_visible(options, player))
        .and_then(|w| w.shown())
        .and_then(|p| EnchPak::of(db, p)?.projectile)
        .unwrap_or(base)
}

/// Whether the weapon enchantment shows: only the main player's is cleared by `toggledWeaponEffects`.
pub fn enchantment_visible(options: &GameOptions, player: bool) -> bool {
    !player || options.flag(Opt::ToggledWeaponEffects)
}

/// Whether a toggled skill's character effect shows: `toggledAurasSelf` hides only the player's.
pub fn toggle_fx_visible(options: &GameOptions, fx: &BuffFx, owner_is_player: bool) -> bool {
    !fx.toggled || !owner_is_player || options.flag(Opt::ToggledAurasSelf)
}
