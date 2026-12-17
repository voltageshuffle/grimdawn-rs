//! The casting data (the cast systems are gd-game-actors's `casting`).
use crate::prelude::*;

pub fn attach_point_bind(
    body: &gd_formats::msh::Mesh,
    name: &str,
) -> Option<anvil_scene::math::Vec3> {
    let p = body.attach_point(name)?;
    let parent = p
        .parent_bone
        .map_or(gd_formats::msh::Coords::IDENTITY, |i| body.bones[i].abs);
    Some(anvil_scene::math::Vec3::from(parent.mul(&p.coords).origin))
}

/// A character's damage-absorbing combat filters, in the order they were added (`CombatManager::AddCombatFilter`);
/// `CombatManager::ApplyDamage` runs each in turn on each damage application. Each skill is its own filter, so a
/// recast keeps its place.
#[derive(Default, Clone)]
pub struct Shields(pub Vec<Shield>);
anvil_ecs::components!(Shields);

/// One filter of [`Shields`]: its skill (or buff) record, absorb and seconds left.
///
/// - [`ShieldKind::Buff`]: a self buff's damage absorption (`damageAbsorptionPercent` %, then `damageAbsorption`
///   flat, a pool for `Skill_BuffSelfShield` that ends the shield when spent) for the types its
///   `…DamageQualifier` flags list (none = all). Ends with `skillActiveDuration` or when the skill stops.
/// - [`ShieldKind::Potion`]: a charge potion's absorb (`absorbShieldPercentHealth`), trackable while the pool
///   lasts (`Skill_ChargePotion::IsTrackable`: absorb left / the last potion's amount).
/// - [`ShieldKind::Shrine`]: a Shattered Realm shrine buff's.
#[derive(Clone)]
pub struct Shield {
    pub skill: Sym,
    pub absorb: gd_sim::combat::Absorb,
    pub left: Option<f32>,
    pub kind: ShieldKind,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ShieldKind {
    Buff,
    Potion(f32),
    Shrine,
}

impl Shields {
    /// `AddCombatFilter`: the skill's filter takes the new values in its place, or joins at the end.
    pub fn add(&mut self, s: Shield) {
        match self
            .0
            .iter_mut()
            .find(|x| x.kind_matches(&s) && x.skill == s.skill)
        {
            Some(x) => *x = s,
            None => self.0.push(s),
        }
    }

    pub fn potion(&self) -> Option<&Shield> {
        self.0
            .iter()
            .find(|s| matches!(s.kind, ShieldKind::Potion(_)))
    }

    pub fn filter(&mut self, ty: gd_sim::attributes::CombatType, v: f32) -> f32 {
        self.0.iter_mut().fold(v, |v, s| s.absorb.filter(ty, v))
    }

    pub fn drop_spent(&mut self) {
        if self.0.iter().any(|s| s.absorb.spent()) {
            self.0.retain(|s| !s.absorb.spent());
        }
    }
}

impl Shield {
    fn kind_matches(&self, o: &Shield) -> bool {
        core::mem::discriminant(&self.kind) == core::mem::discriminant(&o.kind)
    }
}

use crate::data::GameData;
use crate::visuals::{BuffFx, EffectSpec};
use gd_formats::arz::Record;
use gd_formats::sym::Sym;
use gd_formats::sym::SymMap;
use gd_sim::beam::SpellBeam;

/// Hotbar slots of a save bar (47): 0–9 keys 1–0, 10 left mouse, 12 right mouse, 11 / 13 the left / right mouse
/// of the alternate weapon set, 24 / 25 the health / energy potions, 46 evade; 14–23 the second row's keys.
/// Keys 1–0 fire whichever row the HUD shows, flipped by ToggleHotSlotBar (`UIPlayerHud::PressHotSlotButton`).
pub const SLOT_LEFT: usize = 10;
pub const SLOT_RIGHT: usize = 12;
pub const SLOT_ROW2: usize = 14;
pub const SLOTS: usize = 24;
pub const DEFAULT_ATTACK: &str = "records/skills/default/defaultweaponattack.dbr";

/// [`DEFAULT_ATTACK`], [`HEALTH_POTION`] and [`ENERGY_POTION`] as interned names.
pub fn default_attack() -> Sym {
    crate::fixed_sym!(DEFAULT_ATTACK)
}

pub fn health_potion() -> Sym {
    crate::fixed_sym!(HEALTH_POTION)
}

pub fn energy_potion() -> Sym {
    crate::fixed_sym!(ENERGY_POTION)
}

/// The player's main hand holds a ranged weapon: weapon attacks fire its `basicProjectileName`.
#[derive(Clone)]
pub struct RangedWeapon {
    pub projectile: Sym,
    /// The off-hand pistol's projectile, when a second ranged weapon is equipped.
    pub off_projectile: Option<Sym>,
    /// The Long range profile (`GetWeaponRangeProfile`): `longRange` + the 0.5 tolerance; the game adds both
    /// radii on top (`Character::GetTargetDistance`).
    pub reach: f32,
}
anvil_ecs::components!(RangedWeapon);

impl RangedWeapon {
    pub fn projectile_for(&self, left_hand: bool) -> Sym {
        if left_hand {
            self.off_projectile.unwrap_or(self.projectile)
        } else {
            self.projectile
        }
    }
}

#[derive(Clone)]
pub struct SkillHit {
    pub attacker: Entity,
    pub target: Entity,
    pub skill: Sym,
    pub level_index: usize,
    pub parent: Option<(Sym, usize)>,
    pub scale: f32,
    pub left_hand: bool,
    /// `TakeAttack` style 2: projectile block, deflect.
    pub projectile: bool,
    /// `ProjectileBase.fumbled`: the projectile left the shooter's impaired aim (`TakeAttack` misses it).
    pub fumbled: bool,
}
anvil_ecs::messages!(SkillHit);

#[derive(Clone)]
pub struct SpawnPet {
    pub owner: Entity,
    pub skill: Sym,
    pub level_index: usize,
    pub point: Vec3,
    /// `ActivateNow`'s target id: a `Skill_TargetedSpawnPet` packs its summons around it.
    pub target: Option<Entity>,
}
anvil_ecs::messages!(SpawnPet);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Weapon,
    SelfRadius,
    TargetRadius,
    Projectile,
    Drop,
    Buff,
    /// `Skill_TargetedSpawnPet`, `Skill_SpawnPet`, ….
    Pet,
    /// `Skill_AttackWave`: a travelling, widening band.
    Wave,
    /// `Skill_AttackLineFan`: a fan of travelling lines that burst at the end of their life.
    LineFan,
    /// `Skill_AttackLine`: a point travelling at the target that hits around it every period.
    Line,
    /// `Skill_BuffAttackRadiusDrop` (Devastation): `projectileLaunchNumber` drops every `skillTargetInterval`
    /// for `skillActiveDuration` within `skillTargetRadius` of the point.
    Storm,
    /// `Skill_AttackProjectileAreaEffect` (Sigil of Destruction): an area of `projectileExplosionRadius` at the
    /// point hitting every `targetInterval` ms (`ProjectileAreaEffect::UpdateSelf`) for `skillActiveDuration`.
    Area,
    /// `Skill_CharonGeysers`: areas at the level's geyser markers around the caster.
    Geysers,
    /// `Skill_AttackPattern`: delayed spots around a centre that run the skill's secondaries.
    Pattern,
    /// `Skill_TurretFireControl`: the caster's turrets around it use a special.
    TurretFire,
    /// `SkillChanneled` subclasses: channelled while held ([`Channel`]).
    Beam,
    /// Toggled skills: a use flips them; the player's are auto toggles.
    Toggle,
    /// `Skill_AttackChain::ActivateNow`: the target, then each of the `sparkMaxNumber` jumps rolls
    /// `sparkChance` (a miss spends the jump) and picks a random unhit foe within `sparkGap`, with a
    /// `lightningName` bolt between each.
    Chain,
    /// `Skill_AttackPathCharge` and leaps / teleports: a dash to the point, then a radius hit ([`PathCharge`]).
    PathCharge,
    /// `Skill_DispelMagic` (Nullification): around the point (`projectileExplosionRadius`).
    Dispel,
    /// Instant effects on the caster: `Skill_GiveBonus`, `Skill_RefreshCooldown`.
    Instant,
    /// `Skill_Shapeshift`: toggles the form.
    Shapeshift,
    /// `Skill_AttackSpellReflectLink` (Mark of Torment): a link to the target.
    ReflectLink,
    Unsupported,
}

pub fn kind_of(rec: &Record) -> Kind {
    let c = rec.class;
    match c {
        "Skill_WPAttack_BasicAttack" => Kind::Weapon,
        // `Skill_Kick::TargetResult`: the record's own `weaponDamagePct` and flat offense, no weapon pool.
        "Skill_Kick" => Kind::Weapon,
        _ if c.starts_with("Skill_WeaponPool") => Kind::Weapon,
        _ if c.starts_with("Skill_WPAttack") || c.starts_with("Skill_AttackWeapon") => Kind::Weapon,
        "Skill_AttackProjectileDrop" => Kind::Drop,
        "Skill_BuffAttackRadiusDrop" => Kind::Storm,
        "Skill_AttackProjectileAreaEffect" => Kind::Area,
        "Skill_CharonGeysers" => Kind::Geysers,
        "Skill_TurretFireControl" => Kind::TurretFire,
        "Skill_AttackPattern" => Kind::Pattern,
        "Skill_AttackSpellBeam"
        | "Skill_AttackSpellCone"
        | "Skill_AttackSpellDrain"
        | "Skill_AttackRadiusGrow"
        | "Skill_AttackRadiusSpin" => Kind::Beam,
        "Skill_AttackRadiusLeap"
        | "Skill_AttackRadiusDisengage"
        | "Skill_AttackRadiusTeleport"
        | "Skill_AttackSpellTeleportSelf" => Kind::PathCharge,
        // The target foe alone, no radius (`Skill_AttackSpellChaos::ActivateNow` needs a foe).
        "Skill_AttackSpellChaos" | "Skill_AttackSpellChaosSpawnPet" => Kind::TargetRadius,
        "Skill_AttackLineFan" => Kind::LineFan,
        "Skill_AttackLine" => Kind::Line,
        "Skill_BuffSelfImmobilize" | "Skill_BuffSelfShield" | "Skill_BuffAttackRadiusLightning" => {
            Kind::Buff
        }
        "Skill_GiveBonus" | "Skill_RefreshCooldown" | "SkillActivated_Suicide" => Kind::Instant,
        "Skill_Shapeshift" => Kind::Shapeshift,
        "Skill_AttackSpellReflectLink" => Kind::ReflectLink,
        "Skill_DispelMagic" => Kind::Dispel,
        "Skill_AttackPathCharge" => Kind::PathCharge,
        "Skill_AttackChain" => Kind::Chain,
        // The target entity alone (`Skill_AttackSpell::ActivateNow` lists just it).
        "Skill_AttackSpell" => Kind::TargetRadius,
        // Swaps places with its target first.
        "Skill_AttackSpellTeleport" => Kind::TargetRadius,
        // A timed damaging aura: a buff plus [`DamageAura`]s for its duration.
        "Skill_BuffAttackRadiusDuration" => Kind::Buff,
        _ if gd_sim::skills::is_toggle(c) => Kind::Toggle,
        _ if c.starts_with("Skill_AttackRadiusLightning") => Kind::TargetRadius,
        "Skill_AttackBuffRadius" if rec.bool("pointBlank") => Kind::SelfRadius,
        "Skill_AttackBuffRadius" => Kind::TargetRadius,
        // Hits around the target point (1 m without `skillTargetRadius`).
        "Skill_AttackBuff" => Kind::TargetRadius,
        "Skill_TargetedSpawnPet"
        | "Skill_SpawnPet"
        | "Skill_SpawnMiniPet"
        | "Skill_SpawnPetMonster"
        | "Skill_MonsterGenerator"
        | "Skill_AktaiosMirage" => Kind::Pet,
        "Skill_AttackWave" => Kind::Wave,
        "Skill_AttackRadius" => Kind::SelfRadius,
        _ if c.starts_with("Skill_AttackProjectile") => Kind::Projectile,
        "Skill_BuffSelfDuration" | "Skill_BuffSelfSick" | "Skill_BuffRadius" => Kind::Buff,
        "Skill_BuffSelfColossus" => Kind::Buff,
        _ => Kind::Unsupported,
    }
}

/// Running cooldowns by skill (or scroll key): seconds left, the total they started with and the skill's
/// cooldown charges (`Skill.cooldownLeft` / `cooldownTotal`; a refresh shortens only the left time).
///
/// Charges (`cooldownCharges`, modifier-summed; `Skill::StartCooldown` / `EndCooldown`): a use spends one charge
/// and starts the cooldown only while none runs; each finished cooldown gives a charge back and starts the next
/// while charges are still spent (`SetChargeCooldown`). A skill is usable while it has an unspent charge and no
/// disruption's cooldown runs on it ([`Self::replace`]). `StartCooldown` treats 0.1 s or less as none.
// Dense: `tick` sweeps every running cooldown each frame, a handful per caster.
#[derive(Clone, Default)]
pub struct Cooldowns(gd_formats::sym::SymDenseMap<Cooldown>);

#[derive(Clone)]
struct Cooldown {
    left: f32,
    total: f32,
    used: u32,
    max: u32,
    disrupted: bool,
}

impl Cooldowns {
    pub fn insert(&mut self, skill: Sym, secs: f32) {
        self.start(skill, secs, 1);
    }
    /// `SkillManager::RemoveItemSkills`: takes the running cooldown of `skill` out as (left, total).
    pub fn take_running(&mut self, skill: Sym) -> Option<(f32, f32)> {
        let c = self.0.get(&skill).filter(|c| c.left > 0.0)?;
        let out = (c.left, c.total);
        self.0.remove(&skill);
        Some(out)
    }
    /// `Skill::ReplaceCooldownTime`: a cooldown of `left` s (total `total`) that is longer than the one running.
    pub fn replace_longer(&mut self, skill: Sym, left: f32, total: f32) {
        if left <= 0.0 || self.0.get(&skill).is_some_and(|c| c.left >= left) {
            return;
        }
        self.0.insert(
            skill,
            Cooldown {
                left,
                total: if total > 0.0 { total } else { left },
                used: 1,
                max: 1,
                disrupted: false,
            },
        );
    }
    pub fn start(&mut self, skill: Sym, secs: f32, charges: u32) {
        if secs <= 0.1 {
            return;
        }
        let max = charges.max(1);
        let c = self.0.entry(skill).or_insert(Cooldown {
            left: 0.0,
            total: 0.0,
            used: 0,
            max,
            disrupted: false,
        });
        c.max = max;
        c.used = (c.used + 1).min(max);
        if c.left <= 0.0 {
            c.left = secs;
            c.total = secs;
        }
    }
    /// No disruption runs, and no cooldown runs or a charge is left.
    pub fn usable(&self, skill: Sym) -> bool {
        self.0
            .get(&skill)
            .is_none_or(|c| !c.disrupted && c.used < c.max)
    }
    pub fn get(&self, skill: Sym) -> Option<&f32> {
        self.0.get(&skill).map(|c| &c.left)
    }
    pub fn left_of(&self, skill: Sym) -> Option<f32> {
        self.0.get(&skill).map(|c| c.left)
    }
    pub fn contains_key(&self, skill: Sym) -> bool {
        self.0.contains_key(&skill)
    }
    /// 0..1 (`Skill::GetCooldownCompletion`).
    pub fn completion(&self, skill: Sym) -> Option<f32> {
        self.0.get(&skill).map(|c| {
            if c.total > 0.0 {
                (1.0 - c.left / c.total).clamp(0.0, 1.0)
            } else {
                1.0
            }
        })
    }
    /// `Skill::EndCooldown(ms)`: `secs` off the time left of the cooldown of any of `names`, the total kept.
    /// False when none runs.
    pub fn shorten(&mut self, names: &[Sym], secs: f32) -> bool {
        let Some(&k) = names.iter().find(|n| self.0.contains_key(*n)) else {
            return false;
        };
        let c = self.0.get_mut(&k).expect("found above");
        c.left -= secs;
        Self::end(&mut self.0, k);
        true
    }
    pub fn any_of(&self, names: &[Sym]) -> bool {
        names.iter().any(|n| self.0.contains_key(n))
    }
    pub fn tick(&mut self, dt: f32) {
        self.0.retain(|_, c| {
            c.left -= dt;
            c.left > 0.0 || Self::recharge(c)
        });
    }
    /// A cooldown reached 0: a charge comes back; while charges are still spent the next cooldown starts
    /// (`SetChargeCooldown`), else the entry ends (false). A disruption's cooldown holds no charge of its own.
    fn recharge(c: &mut Cooldown) -> bool {
        c.disrupted = false;
        c.used = c.used.saturating_sub(1);
        if c.used > 0 {
            c.left = c.total;
        }
        c.used > 0
    }
    fn end(map: &mut gd_formats::sym::SymDenseMap<Cooldown>, k: Sym) {
        let Some(c) = map.get_mut(&k) else { return };
        if c.left > 0.0 {
            return;
        }
        if !Self::recharge(c) {
            map.remove(&k);
        }
    }
    /// `SkillManager::RefreshCooldown`: every running cooldown shortens by `secs` (`EndCooldown`), the `except`
    /// keys skipped (the caster's own skill; the item list's potions).
    pub fn refresh_all(&mut self, secs: f32, except: &[Sym]) {
        self.0.retain(|k, c| {
            if except.contains(&k) {
                return true;
            }
            c.left -= secs;
            c.left > 0.0 || Self::recharge(c)
        });
    }
    /// `Skill::ReplaceCooldownTime(ms, 0)` (disruption's): `skill` cools down for `secs` unless its running
    /// cooldown has more left. A replaced cooldown blocks the skill until it ends, charges left or not
    /// (`Skill::SetAvailability`: the cooldown flag is `cooldownLeft > 0`, apart from the "no charge" flag). PORT: the
    /// engine keeps it in a timer of its own (`Skill.cooldownLeft`, ending it gives a charge only while no charge
    /// cooldown runs) beside the charge cooldown; here a charged skill's one timer is replaced.
    pub fn replace(&mut self, skill: Sym, secs: f32) {
        if secs <= 0.0 {
            return;
        }
        match self.0.get_mut(&skill) {
            Some(c) => {
                if c.left < secs {
                    c.left = secs;
                    c.total = secs;
                    c.disrupted = true;
                }
            }
            None => {
                self.0.insert(
                    skill,
                    Cooldown {
                        left: secs,
                        total: secs,
                        used: 0,
                        max: 1,
                        disrupted: true,
                    },
                );
            }
        }
    }
}

pub fn replace_cooldown(list: &mut Vec<(Sym, f32)>, skill: Sym, secs: f32) {
    if secs <= 0.0 {
        return;
    }
    match list.iter_mut().find(|c| c.0 == skill) {
        Some(c) => c.1 = c.1.max(secs),
        None => list.push((skill, secs)),
    }
}

/// The player's energy: `CharacterBio`'s mana fields.
///
/// - [`Caster::energy`] is the current mana (`CharacterBio::GetCurrentMana`): what every affordability check
///   (`Skill::IsManaAvailable`), a channel's "energy left under the cost" stop, `SkillActivatedBuffSelf::
///   ApplyActiveCosts`' "out of energy" check and the HUD orb read. Energy still queued in [`Caster::drain`] is in
///   none of them.
/// - [`Caster::spend`] is `SkillManager::SubtractMana`: every skill cost (`Skill::SubtractManaCost` and the
///   callers that pay `Skill::GetManaCost` directly), a toggle's upkeep and an enemy's mana burn queue their energy
///   in the drain pool (`CharacterBio.manaDrain`), which `CharacterBio::Update` empties into the energy (gd-game-actors's
///   `casting::caster`).
/// - [`Caster::untainted`] is the inverse of `CharacterBio.tainted` (`CharacterBio::GetTaintedBio`): set until the
///   character first takes an attack, starts a skill, takes a bonus, loses life or spends energy; while set,
///   `CharacterBio::Update` holds life, energy and constitution at their maxima. Never saved: a loaded or new
///   character starts untainted, and the flag lives on the player entity so a new session starts it afresh.
#[derive(Clone)]
pub struct Caster {
    pub slots: [Option<Sym>; SLOTS],
    pub energy: f32,
    /// Energy spent and not yet taken off [`Caster::energy`] (`CharacterBio.manaDrain`).
    pub drain: f32,
    pub untainted: bool,
    pub cooldowns: Cooldowns,
    /// `SkillManager.storedSkillCooldowns` (`StoreSkillCooldown`): (item skill, seconds left, total) of the item
    /// skills taken off while on cooldown, frozen until the skill is granted again. Small and flat, touched only on
    /// an equipment change; never cleared by death (only a new session, which builds a new player, empties it).
    pub stored_cooldowns: Vec<(Sym, f32, f32)>,
    /// The hotbar pages of the skill sets that are not displayed (`PlayerHotSlotCtrl`'s per-set `SkillSet` map,
    /// key = set id); `slots` is the displayed page, of set [`Caster::shown`].
    pub sets: anvil_platform::collections::SortedMap<i32, [Option<Sym>; SLOTS]>,
    /// `PlayerHotSlotCtrl.activeSkillSet` (0 = `kDefaultSkillSet`).
    pub set: i32,
    /// `PlayerHotSlotCtrl.displayedSkillSet`: [`Caster::set`] unless Show Alternate Hot Slot Set shows another
    /// page. Every slot read, use and bind goes to the displayed page.
    pub shown: i32,
}
anvil_ecs::components!(Caster);

impl Caster {
    /// `SkillManager::SubtractMana`: `cost` joins the drain pool and the bio is tainted. Called for every payment,
    /// a free skill's included.
    #[inline]
    pub fn spend(&mut self, cost: f32) {
        self.drain += cost;
        self.untainted = false;
    }

    /// `PlayerHotSlotCtrl::SetActiveSkillSet`: shows the page of set `id` (true when it was created); the
    /// displayed page goes back to the active set's.
    pub fn set_active_set(&mut self, id: i32) -> bool {
        if id == self.set {
            return false;
        }
        self.set = id;
        self.show_page(id)
    }

    fn show_page(&mut self, id: i32) -> bool {
        if id == self.shown {
            return false;
        }
        let page = core::mem::take(&mut self.slots);
        self.sets.insert(self.shown, page);
        self.shown = id;
        match self.sets.remove(&id) {
            Some(page) => {
                self.slots = page;
                false
            }
            None => true,
        }
    }

    /// `PlayerHotSlotCtrl::NextDisplayedSkillSet`: the set map's entry after the displayed id, past the end the
    /// active set's page.
    pub fn next_displayed_set(&mut self) {
        let next = self
            .sets
            .keys()
            .copied()
            .filter(|k| *k > self.shown)
            .min()
            .unwrap_or(self.set);
        self.show_page(next);
    }

    pub fn reset_displayed_set(&mut self) {
        self.show_page(self.set);
    }

    pub fn pages(&self) -> Vec<(i32, &[Option<Sym>; SLOTS])> {
        let mut v: Vec<_> = self.sets.iter().map(|(k, p)| (*k, p)).collect();
        v.push((self.shown, &self.slots));
        v.sort_by_key(|p| p.0);
        v
    }
}

#[derive(Clone)]
pub struct ProcCast {
    pub caster: Entity,
    pub cast: Casting,
    pub left_hand: bool,
}
anvil_ecs::messages!(ProcCast);

#[derive(Clone, Copy)]
pub struct Casting {
    pub skill: Sym,
    pub level_index: usize,
    pub kind: Kind,
    pub point: Vec3,
    pub target: Option<Entity>,
    pub hostile: bool,
    /// Weapon-pool parent, or for a secondary buff cast its applying wrapper; the latter is consumed at fire.
    pub parent: Option<(Sym, usize)>,
}
anvil_ecs::components!(Casting);

/// A weapon charge's warm-up paid its cost and started its cooldown; the cast it arrives at
/// (`Use::ArrivedWarm`, naming [`Casting::skill`]) fires without paying again
/// (`Skill_AttackWeaponCharge::ActivateNow`: only the first hit iteration pays). Whatever replaces or cancels
/// its move drops the marker.
pub struct WarmPaid(pub Sym);
anvil_ecs::components!(WarmPaid);

/// The cast whose animation may still be playing after its hit fired it: a later swipe callback of that
/// animation still belongs to the skill.
#[derive(Clone)]
pub struct LastCast {
    pub skill: Sym,
    pub weapon: bool,
    pub anim: gd_sim::anim::AnimType,
}
anvil_ecs::components!(LastCast);

pub struct SpellAttacker;
anvil_ecs::components!(SpellAttacker);

/// What learned modifiers add to a projectile skill: `projectilePiercing`, further fragment sets
/// (`Skill_ProjectileModifier` `projectileFragmentsName`) and visual overrides.
#[derive(Clone, Default)]
pub struct ProjMods {
    pub pierce: f32,
    pub fragments: Vec<(Sym, u32, u32)>,
    pub fragments_name: Option<Sym>,
    /// [`crate::skill_fx::projectile_effects`]: the pool parent's, then the skill's.
    pub effects: [Option<Sym>; 2],
}

impl ProjMods {
    /// The `pierce` and `fragments` the learned modifiers of `book` add to each skill they modify, in book
    /// order; kept in [`SkillLinks::proj`](crate::weapon_pool::SkillLinks::proj) and rebuilt with it.
    pub fn learned(
        db: &gd_formats::vfs::Database,
        parents: &SymMap<Sym>,
        book: &gd_sim::skills::SkillBook,
    ) -> SymMap<ProjMods> {
        let mut out = SymMap::<ProjMods>::default();
        for &(s, l) in &book.skills {
            let (Some(&skill), true) = (parents.get(&s), l != 0) else {
                continue;
            };
            let Some(rec) = db.get_sym(s) else {
                continue;
            };
            let li = book.effective_level(db, s).max(1) as usize - 1;
            let m = out.entry(skill).or_default();
            m.pierce += level_f(rec, "projectilePiercing", li);
            if let Some(name) = rec.str("projectileFragmentsName").map(Sym::new) {
                let lo = level_f(rec, "projectileFragmentsLaunchNumberMin", li).max(0.0) as u32;
                let hi = (level_f(rec, "projectileFragmentsLaunchNumberMax", li) as u32).max(lo);
                m.fragments.push((name, lo, hi));
            }
        }
        out
    }
}

/// [`gd_sim::skills::profile_name`] of `rec` as a [`Sym`], interned once per record.
pub fn profile_sym(rec: &Record) -> Option<Sym> {
    static BAKED: gd_formats::arz::Side<Option<Sym>> = gd_formats::arz::Side::new();
    *BAKED.get_or_fresh(rec, || gd_sim::skills::profile_name(rec).map(Sym::new))
}

pub fn level_f(rec: &Record, k: &str, li: usize) -> f32 {
    gd_sim::stats::level_value(rec, k, li).unwrap_or(0.0)
}

pub fn spell_left(data: &GameData, caster: &Caster) -> bool {
    caster.slots[SLOT_LEFT]
        .filter(|&s| s != default_attack())
        .and_then(|s| data.db.get_sym(s))
        .is_some_and(|r| kind_of(r) != Kind::Unsupported)
}

/// Use a hotbar slot: at `target` (the character under the cursor: a foe, or one's own pet) or the ground
/// `point`; `force` is Shift + left button (attack in place); `scripted` marks test-hook casts (their channels
/// end after 2 s).
///
/// The aim by the skill's [`TargetType`](gd_sim::skills::TargetType)
/// (`ControllerPlayerState::DefaultRequestSkillAction`):
/// - `Ally`: the friend under the cursor, else the request fails (`Skill_GiveBonus::GetValidTarget`): no
///   cast, no cost;
/// - `Enemy` with a friend under the cursor and no foe: refused silently (`Skill::CanTargetFriendAsEnemy`);
/// - otherwise the foe (if any) and the point;
/// - then `SkillActivatedSpell::GetValidTarget` ([`gd_sim::skills::request_aim`]): a `targetingMode` `Point`
///   or ground-only spell drops the foe, any other is refused without a foe.
///
/// PORT: the friend is one's own living pet.
#[derive(Clone)]
pub struct CastRequest {
    pub slot: usize,
    pub target: Option<Entity>,
    pub point: Vec3,
    pub force: bool,
    pub scripted: bool,
}
anvil_ecs::messages!(CastRequest);

/// A press on a pet portrait with a hot slot armed: the armed slot's skill is requested on the pet.
///
/// `PlayerPortrait::HandleMouseEvent`: with a slot armed and the hot slots not disabled, a left or right press
/// sets the pet as the controller's combat ally, clears its combat enemy and runs
/// `ControllerPlayer::HandleActionFromMouse` at the pet; `ActivateSuperSkill` takes (and clears) the armed slot
/// and requests its skill, aimed like any request. PORT: the friend is the player's own pet (no party frames).
#[derive(Clone, Copy, PartialEq)]
pub struct CastOnAlly {
    pub ally: Entity,
}
anvil_ecs::messages!(CastOnAlly);

/// The wrapper skill a hot slot cast ran as its `buffSkillName` record (`Casting::skill` is `buff`): what the
/// `CastBuff` / `CastDebuf` triggers classify. The last use's, instant ones included.
#[derive(Clone)]
pub struct CastWrapper {
    pub buff: Sym,
    pub wrapper: Sym,
}
anvil_ecs::components!(CastWrapper);

/// The wrapper a pending animated hot slot cast runs under: its cooldown's key and its item-skill check at the
/// fire. Set with the [`Casting`] only, so an instant cast during the animation does not change it.
#[derive(Clone)]
pub struct CastCooldownKey(pub CastWrapper);
anvil_ecs::components!(CastCooldownKey);

#[derive(Clone, Copy)]
pub struct SkillNotReady;
anvil_ecs::messages!(SkillNotReady);

/// A channelled skill (`SkillChanneled` subclasses): it ticks every `timeBetweenAttacks` ms (default 100) ÷ cast
/// speed (Spin: ÷ attack speed); each tick pays the full `skillManaCost` and the channel stops when the energy
/// left is under it; releasing the key ends it. The engine's timer (all five `Update`s): `timer -= frame ms; if
/// timer <= 0 { timer = (int)(timeBetweenAttacks / speed); tick }`: the overshoot is dropped and there is one
/// tick per update at most, so the rate follows the frame time; don't "fix" it. PORT: the period is not cut to
/// whole ms; the beam turns to the cursor at once. Death and a stun end the channel. A cone's strikes, energy
/// and target are its cone entry's; each re-request retargets it (`Skill_AttackSpellCone::GetValidTarget`).
pub struct Channel {
    pub skill: Sym,
    pub kind: ChannelKind,
    /// `gd_sim::turn::speed_multiplier` of the record (1 without one), read once at the start.
    pub turn_mult: f32,
    /// The grow radius' record values, read once at the start (used by [`ChannelKind::Grow`] only).
    pub grow: GrowRadius,
    pub level_index: usize,
    pub slot: usize,
    pub tick: f32,
    pub scripted: bool,
    pub input_held: bool,
    pub input_aim: Option<Vec3>,
    pub aim: Option<Vec3>,
    pub held: f32,
    pub target: Option<Entity>,
}
anvil_ecs::components!(Channel);

/// The channelled classes that differ in how a tick acts, resolved from the record's class once at the start.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChannelKind {
    Beam,
    Cone,
    Spin,
    Grow,
    Drain,
    Other,
}

impl ChannelKind {
    pub fn of(class: &str) -> Self {
        match class {
            "Skill_AttackSpellBeam" => Self::Beam,
            "Skill_AttackSpellCone" => Self::Cone,
            "Skill_AttackRadiusSpin" => Self::Spin,
            "Skill_AttackRadiusGrow" => Self::Grow,
            "Skill_AttackSpellDrain" => Self::Drain,
            _ => Self::Other,
        }
    }
}

/// `Skill_AttackRadiusGrow::Update`: `skillTargetRadius` plus `radiusIncrement` per `timeBetweenGrow` ms
/// (default 100) ÷ cast speed, up to `explosionRadius`. The record values are read once at the channel's start.
#[derive(Clone, Copy, Default)]
pub struct GrowRadius {
    /// `skillTargetRadius` (at least 1).
    pub base: f32,
    /// `timeBetweenGrow` ms (default 100, at least 1).
    pub period: f32,
    /// `radiusIncrement`.
    pub step: f32,
    /// `explosionRadius` (default and at least `base`).
    pub cap: f32,
}

impl GrowRadius {
    pub fn of(rec: &Record, li: usize) -> Self {
        let base = level_f(rec, "skillTargetRadius", li).max(1.0);
        Self {
            base,
            period: rec.f32("timeBetweenGrow").unwrap_or(100.0).max(1.0),
            step: rec.f32("radiusIncrement").unwrap_or(0.0),
            cap: rec.f32("explosionRadius").unwrap_or(base).max(base),
        }
    }

    #[inline]
    pub fn at(&self, held: f32, spell_speed: f32) -> f32 {
        let steps = (held * 1000.0 * spell_speed.max(0.2) / self.period).floor();
        (self.base + steps * self.step).min(self.cap)
    }
}

/// The cone's frustum (`Skill_AttackSpellCone::BuildFrustum`): the near face at `near`, the far face at `far`,
/// each `w0` / `w1` wide along `right` and `h` high along `up`, facing `fwd`. True when the box `b` meets it.
/// PORT: a plane test against the foe's world box.
#[allow(
    clippy::too_many_arguments,
    reason = "flat scalar args beat a params struct on this path"
)]
pub fn cone_frustum_meets_box(
    near: Vec3,
    far: Vec3,
    fwd: Vec3,
    right: Vec3,
    up: Vec3,
    w0: f32,
    w1: f32,
    h: f32,
    b: &gd_sim::bounds::Aabb,
) -> bool {
    let c = Vec3::from(b.center);
    let half = Vec3::from(b.half);
    let reach = |n: Vec3| n.abs().dot(half);
    // Outward normal and a point of each plane.
    let side = |axis: Vec3, other: Vec3, a: f32, b: f32| {
        let (p, q) = (near + axis * a * 0.5, far + axis * b * 0.5);
        let n = (q - p).cross(other).normalize_or_zero();
        (if n.dot(axis) < 0.0 { -n } else { n }, p)
    };
    let planes = [
        (-fwd, near),
        (fwd, far),
        side(right, up, w0, w1),
        side(-right, up, w0, w1),
        side(up, right, h, h),
        side(-up, right, h, h),
    ];
    planes.iter().all(|(n, p)| (c - *p).dot(*n) <= reach(*n))
}

/// `state` (a `Local` of the calling system) holds the start time and the entries left.
#[cfg(feature = "dev")]
pub fn test_cast(
    state: &mut Option<(anvil_platform::time::Instant, Vec<(f32, usize)>)>,
    hooks: &crate::hooks::Hooks,
) -> Option<usize> {
    let st = state.get_or_insert_with(|| {
        (
            anvil_platform::time::Instant::now(),
            hooks.gameplay.cast.clone(),
        )
    });
    let now = st.0.elapsed().as_secs_f32();
    let i = st.1.iter().position(|(t, _)| now >= *t)?;
    Some(st.1.remove(i).1)
}

/// `f` on the record key `k` + `suffix`, built on the stack (stat names are short).
fn with_suffix<R>(k: &str, suffix: &str, f: impl FnOnce(&str) -> R) -> R {
    let mut buf = [0u8; 64];
    let n = k.len() + suffix.len();
    debug_assert!(n <= buf.len());
    buf[..k.len()].copy_from_slice(k.as_bytes());
    buf[k.len()..n].copy_from_slice(suffix.as_bytes());
    f(core::str::from_utf8(&buf[..n]).unwrap_or_default())
}

/// A skill's own part of `Skill::GetTotalSkillAttribute`: `k` over its record and modifiers (each gated by its
/// `{k}Chance`, a fresh roll per call), plus |that| × the same sum of `{k}Modifier` %.
pub fn own_skill_attribute<'a>(
    recs: impl Iterator<Item = (&'a Record, usize)> + Clone,
    k: &str,
) -> f32 {
    let rolled = |k: &str| {
        with_suffix(k, "Chance", |chance_key| {
            recs.clone()
                .map(|(r, l)| {
                    let c = level_f(r, chance_key, l);
                    if c > 0.0 && c < 100.0 && crate::rng::f32() * 100.0 > c {
                        0.0
                    } else {
                        level_f(r, k, l)
                    }
                })
                .sum::<f32>()
        })
    };
    let own = rolled(k);
    let own_pct = with_suffix(k, "Modifier", rolled);
    gd_sim::actor::skill_attribute_value(own, own_pct)
}

/// `Skill_AttackSpellBeam.beamNodes`: the held cast's last.
#[derive(Default)]
pub struct SpellBeams(pub Vec<BeamNode>);
anvil_ecs::components!(SpellBeams);

pub struct BeamNode {
    pub id: u64,
    pub skill: Sym,
    pub level_index: usize,
    pub beam: SpellBeam,
    pub angles: Vec<f32>,
    /// The heading with its slope (kept while retracting): the start effect sits at `emit + heading * retract`.
    pub heading: Vec3,
    pub emit: Vec3,
    pub dirs: Vec<Vec3>,
    pub surface: Vec<bool>,
    /// `beamName`, `startEffect`, `endEffect` as `ActivateNow` resolved them.
    pub effects: [Option<Sym>; 3],
    /// The skill's per-frame values at `level_index`, read at the cast: `maxRange` (16 when unset), the
    /// `emitPointName`, `travelSpeed`, `timeBetweenAttacks` (s), `beamThickness`, `passThrough` 0, `skillManaCost`.
    pub range: f32,
    pub emit_point: &'static str,
    pub speed: f32,
    pub period: f32,
    pub thick: f32,
    pub first_only: bool,
    pub cost: f32,
}

impl BeamNode {
    pub fn segment(&self, k: usize) -> (Vec3, Vec3) {
        let d = self.dirs[k];
        (
            self.emit + d * self.beam.retract,
            self.emit + d * self.beam.lens[k],
        )
    }
}

pub fn fan(data: &GameData, rec: &Record, li: usize, mods: &[(Sym, usize)]) -> (usize, f32) {
    let sum = |k: &str| {
        level_f(rec, k, li)
            + mods
                .iter()
                .filter_map(|(m, ml)| data.db.get_sym(*m).map(|r| level_f(r, k, *ml)))
                .sum::<f32>()
    };
    ((sum("beamNumber") as usize).max(1), sum("beamAngle"))
}

#[derive(Clone)]
pub struct ChaosBeam {
    pub caster: Entity,
    pub target: Entity,
    pub skill: Sym,
    pub level_index: usize,
    pub parent: Option<(Sym, usize)>,
    pub beam: &'static str,
    /// The skill's `headVelocity` / `tailVelocity` (m/s), read at the cast.
    pub head_v: f32,
    pub tail_v: f32,
    /// `Skill_AttackSpellChaosSpawnPet`: the hit summons.
    pub spawns_pets: bool,
    pub start: Option<Vec3>,
    pub end: Vec3,
    pub head: f32,
    pub tail: f32,
    /// `SetTopBottomPercent`: fractions of the way from `start`.
    pub top: f32,
    pub bottom: f32,
    pub tailing: bool,
}
anvil_ecs::components!(ChaosBeam);

impl ChaosBeam {
    pub fn new(
        caster: Entity,
        target: Entity,
        skill: Sym,
        level_index: usize,
        parent: Option<(Sym, usize)>,
        beam: &'static str,
        skill_rec: &Record,
    ) -> Self {
        Self {
            caster,
            target,
            skill,
            level_index,
            parent,
            beam,
            head_v: skill_rec.f32("headVelocity").unwrap_or(0.0),
            tail_v: skill_rec.f32("tailVelocity").unwrap_or(0.0),
            spawns_pets: skill_rec.class == "Skill_AttackSpellChaosSpawnPet",
            start: None,
            end: Vec3::ZERO,
            head: 0.0,
            tail: 0.0,
            top: 0.0,
            bottom: 0.0,
            tailing: false,
        }
    }

    /// One `Update` step (states 1 and 2); `target`: its `Target` point and whether it is alive, if it still
    /// resolves. Returns `(arrived, done)`: the head arrived this step (the hit), the beam is done (state 3).
    pub fn step(&mut self, dt: f32, target: Option<(Vec3, bool)>) -> (bool, bool) {
        let start = self.start.unwrap_or(self.end);
        if !self.tailing {
            let Some((end, _)) = target else {
                self.tailing = true;
                return (false, false);
            };
            self.end = end;
            let len = end.distance(start);
            self.head = (self.head + dt * self.head_v).max(0.0).min(len);
            self.top = if len > 0.0 {
                (self.head / len).clamp(0.0, 1.0)
            } else {
                1.0
            };
            self.tailing = self.top >= 1.0;
            return (self.tailing, false);
        }
        if let Some((end, true)) = target {
            self.end = end;
        }
        let len = self.end.distance(start);
        self.tail = (self.tail + dt * self.tail_v).max(0.0).min(len);
        self.bottom = if len > 0.0 {
            (self.tail / len).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if self.bottom >= self.top {
            self.bottom = self.top;
            return (false, true);
        }
        (false, false)
    }
}

/// `Skill_DispelMagic::TargetResult`: foes in the radius take the skill and lose their self buffs except
/// `notDispelable` ones; the caster's side in the radius loses its skill debuffs and, with `dots`, its damage
/// over time. `skillActiveDuration` is unused.
#[derive(Clone)]
pub struct Dispel {
    pub caster: Entity,
    pub at: Vec3,
    pub radius: f32,
    pub foes: Vec<Entity>,
    pub dots: bool,
}
anvil_ecs::messages!(Dispel);

/// `Skill_AttackPathCharge` in flight (Vire's Might): runs straight to the point (`waveDistance` at most) and hits
/// every foe within `skillTargetRadius` × `endRadiusMultiplier` there; on the way, every `timeBetweenAttacks` ms
/// (default 100) it hits each foe within `skillTargetRadius` once. The move follows a nav path and fails when
/// that path is longer than `maxMoveRatio` × the straight distance (`CharacterMovementManager::FindPath`). The
/// run is the controller's ChargeToUseSkill move: the Charge clip at speed factor 1 (a set without it does not
/// move), warmed-up with `skillAllowsWarmUp`. PORT: the run follows the cast.
pub struct PathCharge {
    pub to: Vec<Vec3>,
    pub speed: Option<f32>,
    /// `skillAllowsWarmUp`: the run is at the warmed-up run speed with `bonus` `characterRunSpeedModifier` %.
    pub warm: bool,
    pub bonus: f32,
    pub skill: Sym,
    pub level_index: usize,
    pub radius: f32,
    pub hostile: bool,
    pub left: f32,
    pub start: Vec3,
    /// `Skill_AttackPathCharge` only: radius (0 = none), seconds between, seconds to the next, foes already hit.
    pub path: (f32, f32, f32, Vec<Entity>),
    /// `Skill_AttackPathCharge` only: `secondarySkillDistance` and the spot the special secondaries last went off
    /// (`lastSecondarySpot`). Once the caster is that far (flat) from the spot, the spot moves to it and
    /// `SpecialActivateSecondarySkills` runs there (a distance of 0: every frame).
    pub secondaries: Option<(f32, Vec3)>,
    /// Resolved at the cast (`fxChanges` over the level's `radiusEffectName`).
    pub radius_fx: Option<Sym>,
}
anvil_ecs::components!(PathCharge);

pub fn is_leap(class: &str) -> bool {
    matches!(
        class,
        "Skill_AttackRadiusLeap" | "Skill_AttackRadiusDisengage"
    )
}

/// A leap in progress: `JumpAttackAction::Execute` → `Character::JumpToUseSkill` sets the movement modifier to
/// `d / |z|`: `d` the horizontal start→target distance, `z` the jump animation's total root-motion-bone forward
/// translation (`GraphicsAnim::GetBoneCoords`, through the bone's bind matrix). `StartJump` starts the move to the
/// target, `StopJump` stops it; while moving the speed is the frame's root-motion velocity times the modifier
/// (`Character::CrowdAgentUpdate`), so the jump covers `d` over the animation's curve. The hit is the
/// animation's hit callback.
pub struct Leap {
    pub to: Vec<Vec3>,
    pub dist: f32,
    pub scale: Option<f32>,
}
anvil_ecs::components!(Leap);

impl Leap {
    pub fn new(to: Vec<Vec3>, dist: f32) -> Self {
        Self {
            to,
            dist,
            scale: None,
        }
    }
}

/// One effect of a character pak: a particle effect record, or a mesh effect (`PFxManager::AddMeshEffect`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PakFx {
    Particle(Sym),
    Mesh(Sym),
}

impl PakFx {
    pub fn sym(self) -> Sym {
        match self {
            Self::Particle(n) | Self::Mesh(n) => n,
        }
    }
}

/// A character effect pak record, read once ([`CharPak::of`]): its effects with their attach points (the record
/// itself when it is an effect, not a pak) and its `startSound`, `activeSound`, `stopSound`.
pub struct CharPak {
    pub effects: Vec<(PakFx, Option<&'static str>)>,
    pub sounds: [Option<&'static str>; 3],
}

impl CharPak {
    /// `None` for a record without a database slot.
    pub fn of(data: &GameData, rec: &Record) -> Option<&'static CharPak> {
        static BAKED: gd_formats::arz::Side<CharPak> = gd_formats::arz::Side::new();
        BAKED.get(rec, || {
            let sounds = [
                rec.str("startSound"),
                rec.str("activeSound"),
                rec.str("stopSound"),
            ];
            if rec.get("particleEffectNames").is_none() {
                return CharPak {
                    effects: vec![(PakFx::Particle(Sym::new(rec.name)), None)],
                    sounds,
                };
            }
            let points = rec.strs("particleEffectAttachPoints");
            let mut effects: Vec<(PakFx, Option<&'static str>)> = rec
                .strs_iter("particleEffectNames")
                .enumerate()
                .map(|(i, n)| (PakFx::Particle(Sym::new(n)), points.get(i).copied()))
                .collect();
            // `CharFxPak::LoadMesh`: its `meshEffectNames` ride the character too, at the record's `attachPoint`, else its
            // origin (`PFxManager::AddMeshEffect`).
            effects.extend(rec.strs_iter("meshEffectNames").map(|m| {
                let point = data
                    .db
                    .get(m)
                    .and_then(|r| r.str("attachPoint"))
                    .unwrap_or_default();
                (PakFx::Mesh(Sym::new(m)), Some(point))
            }));
            CharPak { effects, sounds }
        })
    }
}

/// `CharFxPak::Start` / `Stop`: the pak's sounds for a character effect started on `owner`; the loop and the stop
/// sound hang from the pak's first effect entity.
pub fn start_char_pak_sounds(
    w: &mut World,
    sounds: &[[Option<&'static str>; 3]],
    owner: Entity,
    fx: &[Entity],
) {
    let at = w
        .get::<Transform>(owner)
        .map_or(Vec3::ZERO, |t| t.translation);
    for [start, active, stop] in sounds {
        if let Some(pak) = *start {
            w.write_message(crate::visuals::PlaySound { pak, at: Some(at) });
        }
        let Some(first) = fx.first().copied() else {
            continue;
        };
        if let Some(pak) = *active {
            w.spawn((
                crate::visuals::SoundLoop {
                    pak,
                    on: Some(owner),
                    at,
                    fade: 0.01,
                },
                ChildOf(first),
            ));
        }
        if let Some(pak) = *stop {
            w.entity_mut(first)
                .insert(crate::visuals::StopSound { pak, on: owner });
        }
    }
}

/// `Skill_BuffSelfImmobilize::Update` (Blade Barrier): while the skill is active the frame's ms come off
/// `holdTimer` (0 from the constructor, never reset by an activation); at ≤ 0 it re-arms with `holdPeriod` and the
/// holder gets `AddFixedDamage(immobilize, 1.0, min(holdCap, time left))`, so the hold ends within 0.25 s of the
/// buff's stop, whatever stops it. Inserted at the first cast.
pub struct ImmobilizeRefresh {
    pub skill: Sym,
    pub timer: f32,
}
anvil_ecs::components!(ImmobilizeRefresh);

/// `Skill_BuffSelfImmobilize.holdPeriod`.
pub const IMMOBILIZE_PERIOD_SECS: f32 = 0.1;

/// `Skill_BuffSelfImmobilize.holdCap`.
pub const IMMOBILIZE_HOLD_SECS: f32 = 0.25;

/// Damaging auras (`Skill_BuffAttackRadiusToggled`): every 1000 ms the skill hits every foe within
/// `skillTargetRadius` of its owner. Pets and monsters keep it on (their AI casts it as a buffSelf skill and a
/// toggle never runs out). The engine starts a monster's initial toggle with a real cast on itself
/// (`ControllerMonsterStateStartup::UseInitialSkillIfSet` queues a `UseSkillOnAlly` temporary state on the
/// monster); PORT: the port starts it on, without that cast (animation, cost, cooldown).
pub struct DamageAura {
    pub skill: Sym,
    pub level_index: usize,
    pub radius: f32,
    pub hostile: bool,
    pub timer: f32,
    pub left: Option<f32>,
    pub interval: f32,
    /// The storm hits `skillTargetNumber` random foes per tick (`Skill_BuffAttackRadiusLightning::Update`), each
    /// with a `lightningName` bolt from the owner.
    pub max_targets: Option<usize>,
    pub bolt: Option<Sym>,
    /// `cameraShakeDurationSecs` / `cameraShakeAmplitude`, sent per bolt.
    pub shake: Option<(f32, f32)>,
}

impl DamageAura {
    pub fn new(rec: &Record, skill: Sym, level_index: usize, hostile: bool) -> Self {
        let storm = rec.class == "Skill_BuffAttackRadiusLightning";
        let interval = if storm {
            level_f(rec, "skillTargetInterval", level_index)
        } else {
            1.0
        };
        Self {
            skill,
            level_index,
            radius: level_f(rec, "skillTargetRadius", level_index),
            hostile,
            timer: interval,
            left: None,
            interval,
            max_targets: storm
                .then(|| level_f(rec, "skillTargetNumber", level_index).max(1.0) as usize),
            shake: storm
                .then(|| {
                    (
                        level_f(rec, "cameraShakeDurationSecs", level_index),
                        level_f(rec, "cameraShakeAmplitude", level_index),
                    )
                })
                .filter(|s| s.0 > 0.0001),
            bolt: if storm {
                rec.str("lightningName").map(Sym::new)
            } else {
                None
            },
        }
    }
}

pub struct DamageAuras(pub Vec<DamageAura>);
anvil_ecs::components!(DamageAuras);

impl DamageAuras {
    /// `Skill_BuffAttackRadiusToggled::StopSkill`: all but those `keep` names (`notDispelable`) stop; returns
    /// the stopped ones.
    pub fn dispel(&mut self, keep: impl Fn(Sym) -> bool) -> Vec<Sym> {
        let gone: Vec<Sym> = self
            .0
            .iter()
            .filter(|a| !keep(a.skill))
            .map(|a| a.skill)
            .collect();
        self.0.retain(|a| keep(a.skill));
        gone
    }
}

/// `CharacterBio::GetBonusLifeAmount`: flat × (1 + `characterHealIncreasePercent` %) plus % of max life × (1 +
/// that + `characterPercentHealIncreaseModifier` %). The over-time % uses only the first.
pub fn bonus_life(sheet: &gd_sim::stats::CharacterSheet, flat: f32, pct: f32) -> f32 {
    let h = sheet.heal_increase * 0.01;
    flat * (1.0 + h)
        + (sheet.life * pct * 0.01 * (1.0 + h + sheet.percent_heal_increase * 0.01)).max(0.0)
}

pub fn is_self_buff_class(class: &str) -> bool {
    matches!(
        class,
        "Skill_BuffSelfToggled"
            | "Skill_BuffSelfColossus"
            | "Skill_BuffSelfDuration"
            | "Skill_BuffSelfImmobilize"
            | "Skill_BuffSelfInvulnerable"
            | "Skill_BuffSelfShield"
            | "Skill_BuffSelfSick"
            | "Skill_Shapeshift"
    )
}

#[derive(Default)]
pub struct SelfBuffHeals(pub Vec<(Sym, f32)>);
anvil_ecs::components!(SelfBuffHeals);

#[derive(Default)]
pub struct SelfBuffToggles(pub Vec<(Sym, usize)>);
anvil_ecs::components!(SelfBuffToggles);

/// `SkillProfile::LoadProfile`: elemental = fire, cold, lightning.
///
/// The types as bits `1 << CombatType` (the [`gd_sim::combat::HitResult::types`] idiom); 0 = none listed.
pub fn qualifying_types(rec: &Record) -> u64 {
    use gd_sim::attributes::CombatType as T;
    let mut v = 0u64;
    for (f, tys) in [
        ("physicalDamageQualifier", &[T::Physical][..]),
        ("pierceDamageQualifier", &[T::Pierce]),
        ("lightningDamageQualifier", &[T::Lightning]),
        ("fireDamageQualifier", &[T::Fire]),
        ("coldDamageQualifier", &[T::Cold]),
        ("poisonDamageQualifier", &[T::Acid]),
        ("lifeDamageQualifier", &[T::Vitality]),
        ("bleedingDamageQualifier", &[T::Bleeding]),
        (
            "elementalDamageQualifier",
            &[T::Fire, T::Cold, T::Lightning],
        ),
        ("aetherDamageQualifier", &[T::Aether]),
        ("chaosDamageQualifier", &[T::Chaos]),
    ] {
        if rec.bool(f) {
            for t in tys {
                v |= 1 << *t as u8;
            }
        }
    }
    v
}

/// The charge potions (`Skill_ChargePotion`), keys R (health) and E (energy).
///
/// `Skill_ChargePotion::TargetResult` → `CharacterBio::TakeBonus`: `skillLifePercent` % of max life (× the
/// healing bonuses) and `skillManaBonus` + `skillManaPercent` % of max energy land at once, while
/// `skillLifeBonus`, `skillLifePercentSlow` % and `skillManaPercentSlow` % fill a restore pool. Each learned
/// `Skill_PotionModifier` adds its own fields the same way, scaled by the potency 1 + (`modifierPotency` +
/// `potionTransfusion`) %. `potionInfusion` % moves the instant parts into the pool, raised by that %;
/// `potionTransfusion` drops the potion's own restore. `absorbShieldPercentHealth` % × potency of the user's
/// current life (before the restore lands) is an
/// absorb shield for the qualifying types until used up. The pools drain at max / `healthFeedRate` s and
/// (max − reserved) / `manaFeedRate` s, held to `…OverStorageLimit` × that max. `cooldownCharges` follow the
/// [`Cooldowns`] charge rule.
pub const HEALTH_POTION: &str = "records/skills/default/defaulthealthpotion.dbr";
pub const ENERGY_POTION: &str = "records/skills/default/defaultmanapotion.dbr";

#[derive(Default)]
pub struct PotionOverTime {
    pub life: f32,
    pub energy: f32,
}
anvil_ecs::components!(PotionOverTime);

/// `playerresourcebehavior.dbr`: (`healthFeedRate`, `healthOverStorageLimit`,
/// `manaFeedRate`, `manaOverStorageLimit`).
pub fn resource_behavior(data: &GameData) -> (f32, f32, f32, f32) {
    static BAKED: gd_formats::arz::Side<(f32, f32, f32, f32)> = gd_formats::arz::Side::new();
    let bake = |r: Option<&Record>| {
        let f = |k: &str, d: f32| r.and_then(|r| r.f32(k)).unwrap_or(d);
        (
            f("healthFeedRate", 10.0).max(0.01),
            f("healthOverStorageLimit", 1.0),
            f("manaFeedRate", 10.0).max(0.01),
            f("manaOverStorageLimit", 1.0),
        )
    };
    match data
        .db
        .get_sym(gd_sim::stat!("records/game/playerresourcebehavior.dbr"))
    {
        Some(r) => *BAKED.get_or_fresh(r, || bake(Some(r))),
        None => bake(None),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UsePotion {
    Health,
    Energy,
}
anvil_ecs::messages!(UsePotion);

/// `ControllerPlayerState::DefaultRequestSkillAction` ("MoveToUseSkill"): a skill walks within its usable
/// distance before casting when its range profile is Melee, it has `forceMovement`, or `classicCasting` is on;
/// any other ranged-profile skill casts at once and clamps in `try_cast`. With the [`Walk`] gate closed, only
/// weapon charges walk.
pub fn walks_into_range(rec: &Record, kind: Kind, walk: Walk) -> bool {
    if !walk.gate {
        return gd_sim::skills::is_weapon_charge(rec.class);
    }
    (matches!(
        kind,
        Kind::TargetRadius
            | Kind::Projectile
            | Kind::Drop
            | Kind::Wave
            | Kind::LineFan
            | Kind::Line
            | Kind::Storm
            | Kind::Area
            | Kind::Chain
            | Kind::Dispel
    ) || charges_to_range(rec))
        && (matches!(rec.str("distanceProfile").unwrap_or("Melee"), "Melee")
            || rec.bool("forceMovement")
            || walk.classic)
}

/// `gate`: `(InputMode != 0 || movementType != 1 || targetId != 0) && movementType != 2` (no gamepad input mode).
#[derive(Clone, Copy, PartialEq)]
pub struct Walk {
    pub classic: bool,
    pub gate: bool,
}

impl Walk {
    pub fn new(classic: bool, movement_type: i32, has_target: bool) -> Self {
        Walk {
            classic,
            gate: (movement_type != 1 || has_target) && movement_type != 2,
        }
    }
}

/// "ChargeToUseSkill": `Skill_AttackPathCharge` (move type 2) and the weapon charges (renamed by
/// `DefaultRequestSkillAction`; see [`warms_up`]).
pub fn charges_to_range(rec: &Record) -> bool {
    rec.class == "Skill_AttackPathCharge" || gd_sim::skills::is_weapon_charge(rec.class)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Use {
    Request,
    Arrived,
    ArrivedWarm,
}

/// The weapon skills' warm-up (`Skill_AttackWeapon::WarmUpStart` as a ChargeToUseSkill move starts): with
/// `skillAllowsWarmUp` it plays the warm-up FX, starts the cooldown, pays `GetManaCost` and flags the warm-up
/// active; the move runs at the warm-up run speed (`gd_sim::actor::warm_run_speed`). The move's end
/// (`WarmUpEnd`) stops the FX and cancels the skill unless the target is a living character (or a breakable).
/// The attack itself pays nothing more: `Skill_AttackWeaponCharge::ActivateNow` bumps the hit iteration and only
/// the first pays. A charge cut short keeps what it paid. PORT: the push-through is not done (the port's player
/// does not collide with characters).
pub fn warms_up(rec: &Record) -> bool {
    gd_sim::skills::is_weapon_charge(rec.class) && rec.bool("skillAllowsWarmUp")
}

/// A weapon skill's warm-up running on its caster, from `WarmUpStart` to `WarmUpEnd`:
/// - `Skill_AttackWeapon::WarmUpStart` plays `skillWarmUpSound`, starts the level's `warmupFxPakName` entry in
///   the world at the caster (`Skill::CreateWarmUpFx`), then `Skill::WarmUpEffect(caster, true)`: the
///   `warmUpEffectName` effect on the caster at `warmUpEffectAttachPoint`.
/// - `WarmUpEnd` (warm-up active only): `StopParticleEffect`: the effect's live particles finish; the world pak
///   plays on.
/// - `Skill_AttackWeaponBlink`: hides the caster while warm ([`crate::visuals::Hidden`]); its `WarmUpEnd` shows
///   it again, unconditionally.
/// - Modifiers: `CreateWarmUpFx` also starts each learned then gear `Skill_Modifier`'s own `warmupFxPakName`
///   (no enabled check: an off gear modifier's too). `WarmUpEffect` asks the gear list, then the learned one:
///   the first enabled modifier with a `warmUpEffectName` wears its effect instead of the skill's. The sound is
///   the skill's only.
/// - `Skill_AttackPathCharge::WarmUpStart` sets its run up and ends in `Skill_AttackWeapon::WarmUpStart`.
///
/// The move that carries it: the player's ChargeToUseSkill, a monster's or pet's Pursue to its chosen weapon
/// charge, or a [`Charge`] / [`PathCharge`] run after the cast. PORT: the run after the cast stands for the move
/// before it (a use within range out of weapon reach, an AI hit whose target stepped out of reach, every path
/// charge); a fresh effect entity per warm-up (the engine restarts the kept one).
pub struct WarmUp {
    pub skill: Sym,
    pub fx: Vec<Entity>,
}
anvil_ecs::components!(WarmUp);

/// `Skill_AttackWeaponCharge` / `Skill_AttackWeaponBlink` warmed up: the caster pushes through characters
/// (`Character::SetPathingPushThru`) and runs at its warmed-up run speed. Two forms:
/// - a monster's Pursue to the weapon charge it chose: its AI moves it on the Run clip and its Attack uses the
///   skill at the end of the path;
/// - a dash after the cast (PORT, see [`WarmUp`]): the caster paths to the target (the player on the Charge
///   clip, an AI on the Run clip), stops at reach and hits it on arrival.
///
/// The dash gives up once it has run farther from its start than the target is plus `maxDistanceBuffer`
/// (`Skill_AttackWeaponCharge::MaxSkillDistance`; no check when 0); no time limit. It ends without its hit when
/// the target dies (`WarmUpEnd` cancels, [`warms_up`]) or the caster dies or is stunned. The arrival hit takes
/// the same `skillTargetAngle` / `skillTargetNumber` cone as any weapon attack
/// (`SkillActivated::ExecuteMeleeAttack`); there is no sweep along the way.
pub struct Charge {
    pub target: Entity,
    pub bonus: f32,
    pub skill: Sym,
    pub level_index: usize,
    pub start: Vec3,
    pub buffer: f32,
    pub path: Vec<Vec3>,
    pub repath: f32,
    /// The arrival cone (`skillTargetAngle` full width, `skillTargetNumber` cap, 0 = no cap), with the
    /// skill's modifier records folded in at the cast.
    pub angle: f32,
    pub number: usize,
    pub hostile: bool,
}
anvil_ecs::components!(Charge);

impl Charge {
    /// `bonus`: its `characterRunSpeedModifier` %; `angle` / `number`: the arrival cone; `hostile`: the
    /// caster's side seeks foes.
    #[allow(
        clippy::too_many_arguments,
        reason = "flat scalar args beat a params struct on this path"
    )]
    pub fn new(
        rec: &Record,
        skill: Sym,
        li: usize,
        bonus: f32,
        at: Vec3,
        target: Entity,
        angle: f32,
        number: usize,
        hostile: bool,
    ) -> Self {
        Charge {
            target,
            bonus,
            skill,
            level_index: li,
            start: at,
            buffer: rec.f32("maxDistanceBuffer").unwrap_or(0.0),
            path: Vec::new(),
            repath: 0.0,
            angle,
            number,
            hostile,
        }
    }
}

/// Where each charge skill of a character last started (`Skill_AttackWeaponCharge.chargeStart`, set by
/// `WarmUpStart`), which `MaxSkillDistance` measures from. PORT: a dash's when it starts to move, not at the
/// warm-up start; a monster's Pursue warm-up's at its start.
#[derive(Default)]
pub struct ChargeStarts(pub SymMap<Vec3>);
anvil_ecs::components!(ChargeStarts);

/// A Devastation-like rain of drops (`Skill_BuffAttackRadiusDrop::Update`): every `skillTargetInterval` around
/// the cast point (`targetingMode` `Point`) or else around the caster where it stands then. Each tick drops
/// `projectileLaunchNumber` (0 → 1) projectiles at [`storm_landing`] spots, launched from `dropHeight ±
/// dropVariation` plus a `dropRadius` disc offset (`DropLaunchPoint`), each flying straight to its spot at its own
/// `projectileVelocity`.
pub struct Storm {
    pub cast: Casting,
    pub around_caster: bool,
    pub projectile: Sym,
    pub left: f32,
    pub interval: f32,
    pub timer: f32,
    pub per_tick: usize,
    pub radius: f32,
    pub height: f32,
    pub drop_variation: f32,
    pub drop_radius: f32,
    pub explosion: f32,
    pub attacker: Entity,
}
anvil_ecs::components!(Storm);

/// `Skill_BuffAttackRadiusDrop::Update`: the radius is `1 + u·(radius − 1)` (an annulus, no drop within 1 m) at
/// the angle `a` (radians).
pub fn storm_landing(radius: f32, u: f32, a: f32) -> Vec3 {
    let r = 1.0 + u * (radius - 1.0).max(0.0);
    Vec3::new(a.sin() * r, 0.0, a.cos() * r)
}

/// A radius whose `expansionTime` (s) is above 0 grows from its centre to its full size over that time, hitting
/// each foe as it reaches it:
/// - `Skill_AttackRadius`: the Primary secondaries run at once on the full radius; each attack runs the special
///   pair, so a radius that hits nothing runs no special pair.
/// - `SkillSecondary_AttackRadius`: at the activation point; its attacks run the ordinary pair only.
///
/// `Update`, per frame: an entry past its time goes; else the radius is `full × elapsed / time` and the foes in
/// it not hit yet form one attack. No other class grows its hits (the others pass `expansionTime` only to the
/// ring fx or pace a debug sphere).
pub struct ExpandingRadius {
    pub cast: Casting,
    pub caster: Entity,
    pub centre: Vec3,
    pub radius: f32,
    pub time: f32,
    pub elapsed: f32,
    pub hit: Vec<Entity>,
    pub special: bool,
}
anvil_ecs::components!(ExpandingRadius);

/// `Skill_AttackSpellCone.frustumHeight` (set by the constructor, never changed).
pub const CONE_HEIGHT: f32 = 5.0;

/// A `Skill_AttackSpellCone` cone list entry, its own entity: it starts its effect after the delay, grows, strikes
/// and retracts. The one source of the cone's length.
pub struct ConeFx {
    pub owner: Entity,
    pub skill: Sym,
    pub level_index: usize,
    /// `coneName` / `fxChanges`, resolved by the activation.
    pub record: Sym,
    pub effect: Option<Entity>,
    pub delay: f32,
    pub tick: f32,
    /// The grown length and the retract (m), `travelSpeed`.
    pub len: f32,
    pub retract: Option<f32>,
    pub speed: f32,
    /// `startWidth`, `endWidth` and `maxRange` at the level, read at the activation.
    pub start_width: f32,
    pub end_width: f32,
    pub range: f32,
    /// The last placement (frozen once retracting): the emit point, `aimPoint`, the effect's rotation, the caster's
    /// rotation and `GetMaxConeLength`.
    pub emit: Vec3,
    pub aim: Vec3,
    pub rotation: Quat,
    pub caster_rot: Quat,
    pub max: f32,
}
anvil_ecs::components!(ConeFx);

impl ConeFx {
    pub fn retract(&mut self, dt: f32) -> bool {
        let r = self.retract.get_or_insert(0.0);
        *r += dt * 2.0 * self.speed;
        if *r >= self.len {
            *r = self.len;
            return true;
        }
        false
    }

    /// `GetTargets`: from `emit + dir * retract` to `emit + dir * len`, `startWidth` wide at the near face and
    /// `startWidth + len / maxRange * (endWidth - startWidth)` at the far one, [`CONE_HEIGHT`] high, faced along
    /// the caster's axes.
    pub fn strikes(&self, foe_box: &gd_sim::bounds::Aabb) -> bool {
        let (w0, w1, range) = (self.start_width, self.end_width, self.range);
        let far_w = if range > 0.0 {
            w0 + self.len / range * (w1 - w0)
        } else {
            w0
        };
        let dir = (self.aim - self.emit).normalize_or_zero();
        cone_frustum_meets_box(
            self.emit + dir * self.retract.unwrap_or(0.0),
            self.emit + dir * self.len,
            self.caster_rot * Vec3::Z,
            self.caster_rot * Vec3::X,
            self.caster_rot * Vec3::Y,
            w0,
            far_w,
            CONE_HEIGHT,
            foe_box,
        )
    }

    pub fn grow(&mut self, dt: f32, max: f32) {
        if self.len < max {
            self.len += dt * self.speed;
        }
        if max <= self.len {
            self.len = max;
        }
    }
}

pub fn cone_slope(emit: Vec3, aim: Vec3) -> f32 {
    (aim - emit).normalize_or_zero().y
}

pub fn cone_rotation(caster: Quat, slope: f32) -> Quat {
    caster * Quat::from_rotation_x(-slope.atan())
}

pub struct ChannelFx {
    pub skill: Sym,
    pub fx: Option<Entity>,
    pub step: Option<usize>,
    pub point: &'static str,
}
anvil_ecs::components!(ChannelFx);

#[derive(Default)]
pub struct ChargeFx(pub Vec<(Sym, u32, Entity)>);
anvil_ecs::components!(ChargeFx);

pub fn spawn_on(
    commands: &mut Commands,
    owner: Entity,
    skill: Sym,
    record: Sym,
    at: Vec3,
) -> Entity {
    crate::visuals::notify(commands, record.as_str());
    let f = commands
        .spawn((
            EffectSpec {
                despawn_when_complete: true,
                ..EffectSpec::record(record)
            },
            Transform::from_translation(at),
            BuffFx {
                owner,
                skill,
                toggled: false,
                point: None,
            },
        ))
        .id();
    commands.entity(owner).add_child(f);
    f
}

pub fn ranged_weapon(data: &GameData, weapon: &str) -> Option<RangedWeapon> {
    let r = data.db.get(weapon).filter(|r| r.class.contains("Ranged"))?;
    let p = r.str("basicProjectileName")?;
    let long = data.engine().long_range();
    Some(RangedWeapon {
        projectile: Sym::new(p),
        off_projectile: None,
        reach: long + 0.5,
    })
}
