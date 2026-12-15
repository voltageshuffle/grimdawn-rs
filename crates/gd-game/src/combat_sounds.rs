//! Combat sounds: weapon swipes, melee strikes, what the struck character hears, ranged shots,
//! skill activations and projectiles. Chosen here (pure functions over the records, the
//! character's sound tables and the worn items: [`Holdings`]) and sent as [`PlaySound`].
//! Every engine sound below is `SoundPak::Play3D(coords, 0, true)` at the coordinates named.
//!
//! Records: `Weapon` `hitSound` / `swipeSound`; shield and `Armor` `blockSound`, `Armor`
//! `armorImpactSound`; `Character` `impactSoundChance`; the `CharacterSounds` entries
//! `attackSound`, `swipeSound`, `criticalHitSound`, `impactSound`; the skill profile's
//! `skillWarmUpSound`, `skillSwipeSound`, `skillHitSound`, `skillActivatedSound`,
//! `skillDeactivatedSound`, `skillCastSound`, `skillUnCastSound`, `playSpecialAttackSound1..4`;
//! the projectile's `projectileHitSound`, `projectileExplodingHitSound`, `projectileSwipeSound`,
//! `projectileBounceSound`, `projectileDestructSound`. Every shield and off-hand is a `Weapon`,
//! so they swipe and hit with their own sounds.
//!
//! - Swipes ([`swipe`]; `SkillActivatedWeapon::SwipeAction`): `SwipeRight` / `SwipeLeft` play
//!   that hand's weapon's `swipeSound` (the illusion's when its transmute is a `Weapon`); with
//!   none, or while shifted, the arm's `swipeSound` entry. A shown weapon enchantment's per-kind
//!   swipe sound plays first, in addition ([`EnchSounds`], `Weapon::PlaySwipeSound`). Then
//!   `skillSwipeSound` on every swipe callback, `SwipeBoth` too.
//! - A melee strike ([`strike`]; `SkillActivated::ApplyMeleeDamage`): `skillHitSound` at the
//!   attacker; then, for the first target hit that is not evading (checked after the damage, so
//!   a killing blow plays too), the enchantment's hit sound once and both hands' weapon
//!   `hitSound` at the attacker (`Weapon::PlayHitSound`), or `attackSound`
//!   when it holds neither. Once per strike.
//! - The struck character ([`struck`]; `CombatManager::TakeAttack`, at the defender): a shield
//!   block plays the shield's `blockSound`; a melee attack on a character not evading plays
//!   `impactSound` (when `rand() × 0.0030519` < `impactSoundChance`) and the body armour's
//!   `armorImpactSound`; a critical (multiplier > 1) of at least 1 damage plays
//!   `criticalHitSound`. No miss or dodge sound.
//! - A ranged weapon shot ([`shot`]; `SkillActivated::CreateProjectile`): the right-hand weapon
//!   (else the left) plays its `hitSound` at the shooter, the shown enchantment's hit sound too
//!   (`Weapon::PlayHitSound`), and the new projectile its
//!   `projectileSwipeSound`, tracked.
//! - Projectile impacts (`ProjectileInfo::hit_sound`): each target hit plays `projectileExplodingHitSound`
//!   when the projectile explodes there, else `projectileHitSound`; an `explodeOnMiss` end the
//!   exploding sound; full distance without a hit `projectileDestructSound`.
//! - Activation ([`activate`]; `Skill::PlayActivateSound`): `skillActivatedSound` at the caster,
//!   then each `playSpecialAttackSoundN` set plays the caster's `specialAttackSoundN`.
//! - A spell's swipe ([`swipe_action`], [`spell_swipe`]): the spell / buff classes'
//!   `SwipeAction` (`Skill_Kick::SwipeAction` in IDA) plays only the profile's `skillSwipeSound`
//!   at the caster: the cast sound of most spells. Only `HandleSkillAnimationCallback` calls
//!   `SwipeAction`, so an action-less proc swipes nothing. No stock animation sends
//!   `SkillSound1` / `SkillSound2`, so `skillSound1` / `2` stay unread.
//! - FX paks ([`gd_game_core::combat_sounds::fx_pak_sound`]): `FxPak::OnAddToLevel` plays its
//!   `activateSound` at its coordinates. `CharFxPak::Start` plays `startSound` and loops the
//!   tracked `activeSound`; `Stop` fades that over 10 ms and plays `stopSound`.
//! - Spells' `skillHitSound` ([`spell_hit`]): at the launch point per projectile
//!   ([`HitAt::Launch`]), at each target of a per-target `TargetResult` ([`HitAt::Target`]), once
//!   at the caster for the radius / burst / summon / bonus classes ([`HitAt::Caster`]), at the
//!   skill's point for the targeted summons and buff wrappers ([`HitAt::Point`]). The class is
//!   the skill's own, the sound its profile's.
//! - Sounds that last while a skill does ([`SoundLoop`](gd_game_core::visuals::SoundLoop);
//!   [`held_loops`] for those without an entity): a wave's `waveLoopSound` (250 ms fade), a line
//!   fan's `loopSound` (250 ms from the first line's end); `startSound`, tracked `loopSound`
//!   (500 ms) and `endSound` of the cone, drain, beam (with `groundSound`), spin, grow, reflect
//!   link and tether classes.
//! - Lasting areas: `projectileSwipeSound` once, tracked, at the area (not looped);
//!   `projectileHitSound` where it ends.
//! - Switching off ([`deactivate`]): the buff / toggle classes play the activation sounds going
//!   active and `skillDeactivatedSound` going inactive, at the caster (not while loading).
//! - A buff on its recipient ([`buff_cast`]; `SkillBuff::ReceiveActiveUpdate`): `skillCastSound`
//!   going active, `skillUnCastSound` going inactive.
//! - Projectile flight: `projectileSwipeSound` tracked with the projectile; `PlayBounceSound`
//!   only from `ProjectileGrenade::CollisionCallback`'s first non-water contact.
//! - The stun sound ([`StunSound`]; `Character::PlayStunSound`): on entering the stun / sleep
//!   state, and each time a trap / freeze buff is created (`SkillBuff_DebufTrap::Install`), not
//!   on a refresh.
//!
//! PORT: a strike is the frame's attacks of one attacker; a strike that reaches no target plays
//! no `skillHitSound`; the not-evading gate is no miss; `ParametersCombat.critSoundGate` (not
//! identified) is taken as clear; a breakable's `impactSound` is not played; world contact plays
//! the destruct sound; every non-weapon cast plays the activation sounds when it fires; a path
//! charge's `skillHitSound` plays as it starts; tether and link loops play on their target, a
//! tether's end sound at the caster; a beam's `groundSound` is [`beam_ground_sounds`]'; a
//! monster's channels make no loop; `skillDeactivatedSound` plays for the player's toggles,
//! timed self buffs and forms, for monsters' and pets' timed buffs running out and for dispels;
//! `skillCastSound` / `skillUnCastSound` for every buff another character puts on one, when
//! created, not on a refresh; bounce sounds are not played.
use crate::char_sounds::sound;
use crate::combat::AttackMade;
use crate::prelude::*;
use anvil_ecs::system::SystemParam;
use gd_formats::anm::Callback;
use gd_formats::arz::Record;
use gd_game_core::character::{AnimCallback, Character};
use gd_game_core::combat::Combatant;
use gd_game_core::data::GameData;
use gd_game_core::options::GameOptions;
use gd_game_core::player::Player;
use gd_game_core::skill_fx::{WeaponEnchantments, enchantment_visible};
use gd_game_core::visuals::{PlaySound, SoundLoop};

/// `FadeLastPlayedSound`'s time for most skill loops (s).
pub const LOOP_FADE: f32 = 0.5;
/// `FadeLastPlayedSound`'s time for a wave's and a line fan's loop (s).
pub const SHORT_LOOP_FADE: f32 = 0.25;

pub struct CombatSoundsPlugin;

/// The combat sound writers that run after the frame's combat and casting; `play_requests`
/// orders after it. `swipe_sounds` stays out: it must read the swipe callbacks before
/// `CastingSet` advances them.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CombatSoundsSet;

impl Plugin for CombatSoundsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<StunSound>()
            .configure_sets(
                Update,
                CombatSoundsSet
                    .after(gd_game_core::combat::CombatSet)
                    .after(crate::casting::CastingSet)
                    .after(gd_game_core::afflictions::AfflictionStage::Tick),
            )
            .add_systems(
                Update,
                (
                    swipe_sounds.before(crate::casting::CastingSet),
                    (impact_sounds, crate::char_sounds::low_health_vox).in_set(CombatSoundsSet),
                ),
            );
    }
}

/// The sound paks a shown weapon enchantment adds to the weapon's swipe / hit
/// (`WeaponEnchantmentPak::Load`: `meleeSwipeSound` / `meleeHitSound` for kind 1 melee,
/// `ranged1h…` for 2, `ranged2h…` for 3, `staff…` for 4; the weapon's `Weapon.kind`).
/// `Weapon::PlaySwipeSound` / `PlayHitSound` play the pak's sound in addition to the
/// weapon's own; an empty field adds nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnchSounds {
    pub swipe: Option<&'static str>,
    pub hit: Option<&'static str>,
}

/// The shown enchantment's swipe / hit sounds for the weapon `class`
/// ([`EnchSounds`]); none while hidden (`enchantment_visible`).
pub fn enchant_sounds(
    data: &GameData,
    ench: Option<&WeaponEnchantments>,
    player: bool,
    options: &GameOptions,
    class: &str,
) -> EnchSounds {
    use gd_game_core::skill_fx::{EnchKind as K, EnchPak};
    use gd_sim::equip::WeaponType as W;
    let Some(pak) = ench
        .filter(|_| enchantment_visible(options, player))
        .and_then(|w| w.shown())
        .and_then(|p| EnchPak::of(data.db, p))
    else {
        return EnchSounds::default();
    };
    let kind = match W::from_class(class) {
        Some(W::Ranged1h) => K::Ranged1h,
        Some(W::Ranged2h) => K::Ranged2h,
        Some(W::Staff) => K::Staff,
        Some(W::Shield | W::Offhand) | None => return EnchSounds::default(),
        _ => K::Melee,
    };
    let (swipe, hit) = pak.sounds(kind);
    EnchSounds { swipe, hit }
}

/// A worn item: its record, its illusion's (the transmute), if any, and the shown
/// enchantment's sounds ([`Holdings::of`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldItem {
    pub record: Sym,
    pub transmute: Option<Sym>,
    pub ench: EnchSounds,
}

impl HeldItem {
    pub fn new(record: Sym) -> Self {
        HeldItem {
            record,
            transmute: None,
            ench: EnchSounds::default(),
        }
    }

    /// The record whose swipe / hit sounds the weapon plays: the transmute's when it is a
    /// `Weapon`.
    fn weapon_record<'a>(&self, data: &'a GameData) -> Option<&'a Record> {
        self.transmute
            .and_then(|t| data.db.get_sym(t))
            .filter(|r| is_weapon(r.class))
            .or_else(|| data.db.get_sym(self.record))
    }
}

/// A character's worn hand items and body armour: the player's come from the `Inventory` ([`player_held`]);
/// a creature carries them from its look, set at spawn.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub right: Option<HeldItem>,
    pub left: Option<HeldItem>,
    pub chest: Option<HeldItem>,
}

/// Weapon classes (`Weapon` and its RTTI children, shields and off-hands included).
fn is_weapon(class: &str) -> bool {
    class.starts_with("Weapon")
}

fn field(r: &Record, k: &str) -> Option<&'static str> {
    r.str(k).filter(|s| !s.is_empty())
}

/// The worn items of characters: the player's inventory, creatures' [`Held`]; [`Self::of`]
/// fills each weapon's shown enchantment sounds ([`EnchSounds`]).
#[derive(SystemParam)]
pub struct Holdings<'w, 's> {
    /// Option: the player's worn items are empty without it.
    inv: Option<Res<'w, gd_game_core::inventory::Inventory>>,
    players: Query<'w, 's, (), With<Player>>,
    gear: Query<'w, 's, &'static Held>,
    data: Res<'w, GameData>,
    options: Res<'w, GameOptions>,
    ench: Query<'w, 's, (Option<&'static WeaponEnchantments>, Has<Player>)>,
    /// The player's worn items at the [`Inventory::version`](gd_game_core::inventory::Inventory::version) they were read at.
    player: Local<'s, Option<(u64, Held)>>,
}

impl Holdings<'_, '_> {
    pub fn of(&mut self, e: Entity) -> Held {
        let mut held = self.of_worn(e);
        let Ok((ench, player)) = self.ench.get(e) else {
            return held;
        };
        for hand in [&mut held.right, &mut held.left] {
            let Some(h) = hand else {
                continue;
            };
            let Some(class) = self.data.db.get_sym(h.record).map(|r| r.class) else {
                continue;
            };
            h.ench = enchant_sounds(&self.data, ench, player, &self.options, class);
        }
        held
    }

    /// The worn items without the enchantment sounds.
    fn of_worn(&mut self, e: Entity) -> Held {
        if self.players.contains(e) {
            let Some(inv) = self.inv.as_deref() else {
                return Held::default();
            };
            return match *self.player {
                Some((version, held)) if version == inv.version => held,
                _ => {
                    let held = player_held(&self.data, inv);
                    *self.player = Some((inv.version, held));
                    held
                }
            };
        }
        self.gear.get(e).copied().unwrap_or_default()
    }
}

/// A record's interned name; `None` for an empty or unknown name.
fn intern(data: &GameData, name: gd_formats::name::Name) -> Option<Sym> {
    let sym = name.sym();
    data.db.get_sym(sym).map(|_| sym)
}

/// The player's attached main hand, off hand and chest items, with their illusions.
pub fn player_held(data: &GameData, inv: &gd_game_core::inventory::Inventory) -> Held {
    use gd_formats::inventory::EquipSlot as S;
    let slot = |s: S| {
        let i = gd_game_core::inventory::slot_index(s);
        inv.equipped[i]
            .as_ref()
            .filter(|_| inv.is_attached(i))
            .filter(|it| !it.base_name.is_empty())
            .and_then(|it| {
                Some(HeldItem {
                    record: intern(data, it.base_name)?,
                    transmute: intern(data, it.transmute_name),
                    ench: EnchSounds::default(),
                })
            })
    };
    Held {
        right: slot(S::MainHand),
        left: slot(S::OffHand),
        chest: slot(S::Chest),
    }
}

/// The sound paks a creature's weapons play, for the renderer's sound preload.
pub fn weapon_sound_paks(data: &GameData, held: &Held) -> Vec<&'static str> {
    let mut out = Vec::new();
    for h in [&held.right, &held.left] {
        let Some(w) = h
            .as_ref()
            .and_then(|h| h.weapon_record(data))
            .filter(|r| is_weapon(r.class))
        else {
            continue;
        };
        out.extend(h.as_ref().and_then(|h| h.ench.swipe));
        out.extend(h.as_ref().and_then(|h| h.ench.hit));
        out.extend(field(w, "swipeSound"));
        out.extend(field(w, "hitSound"));
    }
    out
}

/// What a skill record's sounds are, read once ([`SkillSounds::of`]): the class's `skillHitSound` rule and
/// the sounds of its profile record ([`gd_sim::skills::profile_record_ref`]).
pub struct SkillSounds {
    /// [`hit_at`] of the skill's own class.
    pub hit_at: Option<HitAt>,
    /// `Skill_WeaponPool_ChargedFinale`: as a weapon-pool parent it adds no sound ([`parent_sound`]).
    finale: bool,
    pub swipe: Option<&'static str>,
    pub hit: Option<&'static str>,
    pub activated: Option<&'static str>,
    pub cast: Option<&'static str>,
    pub uncast: Option<&'static str>,
    pub deactivated: Option<&'static str>,
    pub warm_up: Option<&'static str>,
    /// Bit n: `playSpecialAttackSound{n+1}`.
    special: u8,
}

impl SkillSounds {
    /// `None` for an unknown skill.
    pub fn of(data: &GameData, skill: Sym) -> Option<&'static SkillSounds> {
        static BAKED: gd_formats::arz::Side<SkillSounds> = gd_formats::arz::Side::new();
        let rec = data.db.get_sym(skill)?;
        BAKED.get(rec, || {
            let r = gd_sim::skills::profile_record_ref(data.db, rec.name).unwrap_or(rec);
            const PLAY: [&str; 4] = [
                "playSpecialAttackSound1",
                "playSpecialAttackSound2",
                "playSpecialAttackSound3",
                "playSpecialAttackSound4",
            ];
            SkillSounds {
                hit_at: hit_at(rec.class),
                finale: rec.class == "Skill_WeaponPool_ChargedFinale",
                swipe: field(r, "skillSwipeSound"),
                hit: field(r, "skillHitSound"),
                activated: field(r, "skillActivatedSound"),
                cast: field(r, "skillCastSound"),
                uncast: field(r, "skillUnCastSound"),
                deactivated: field(r, "skillDeactivatedSound"),
                warm_up: field(r, "skillWarmUpSound"),
                special: PLAY
                    .iter()
                    .enumerate()
                    .fold(0, |m, (i, k)| m | u8::from(r.bool(k)) << i),
            }
        })
    }
}

/// Adds the sound paks a skill's profile plays to `out`, for the renderer's sound preload.
pub fn skill_sound_paks(data: &GameData, skill: Sym, out: &mut Vec<&'static str>) {
    if let Some(s) = SkillSounds::of(data, skill) {
        out.extend(
            [
                s.swipe,
                s.hit,
                s.activated,
                s.cast,
                s.uncast,
                s.deactivated,
                s.warm_up,
            ]
            .into_iter()
            .flatten(),
        );
    }
}

/// The sounds of a weapon skill's swipe callback `name` (module doc).
pub fn swipe(
    data: &GameData,
    c: &Character,
    held: &Held,
    name: Callback,
    skill: Option<Sym>,
    out: &mut Vec<&'static str>,
) {
    let hand = match name {
        Callback::SwipeRight => Some(&held.right),
        Callback::SwipeLeft => Some(&held.left),
        Callback::SwipeBoth | Callback::Swipe => None,
        _ => return,
    };
    if let Some(hand) = hand {
        let weapon = hand
            .as_ref()
            .and_then(|h| h.weapon_record(data))
            .filter(|r| is_weapon(r.class));
        match weapon.filter(|_| c.form_mesh().is_none()) {
            Some(w) => {
                out.extend(hand.as_ref().and_then(|h| h.ench.swipe));
                out.extend(field(w, "swipeSound"));
            }
            None => out.extend(sound(data, c, "swipeSound")),
        }
    }
    out.extend(skill.and_then(|s| spell_swipe(data, s)));
}

/// The attacker's sounds of a melee strike (module doc); `landed`: hit, the target not evading.
pub fn strike(
    data: &GameData,
    c: &Character,
    held: &Held,
    skill: Option<Sym>,
    landed: bool,
    out: &mut Vec<&'static str>,
) {
    out.extend(skill.and_then(|s| SkillSounds::of(data, s)?.hit));
    if !landed {
        return;
    }
    let mut armed = false;
    let mut weapon_hits = [None; 2];
    for (hand, hit) in [&held.right, &held.left].into_iter().zip(&mut weapon_hits) {
        if let Some(w) = hand
            .as_ref()
            .and_then(|h| h.weapon_record(data))
            .filter(|r| is_weapon(r.class))
        {
            armed = true;
            *hit = field(w, "hitSound");
        }
    }
    if armed {
        // The enchantment's hit sound plays once per strike, before the weapons'
        // (`SkillActivated::ApplyMeleeDamage` → `Weapon::PlayHitSound`).
        out.extend(
            [&held.right, &held.left]
                .into_iter()
                .flatten()
                .find_map(|h| h.ench.hit),
        );
        out.extend(weapon_hits.into_iter().flatten());
    } else {
        out.extend(sound(data, c, "attackSound"));
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Struck {
    /// Not missed.
    pub hit: bool,
    pub blocked: bool,
    /// Combat type 1 (melee).
    pub melee: bool,
    pub critical: bool,
    pub total: f32,
}

/// The struck character's sounds (module doc); `roll` is 0 .. 100 against `impactSoundChance`.
pub fn struck(
    data: &GameData,
    c: &Character,
    held: &Held,
    s: Struck,
    roll: impl FnOnce() -> f32,
    out: &mut Vec<&'static str>,
) {
    if !s.hit {
        return;
    }
    if s.blocked
        && let Some(r) = held
            .left
            .as_ref()
            .and_then(|h| data.db.get_sym(h.record))
            .filter(|r| r.class == "WeaponArmor_Shield")
    {
        out.extend(field(r, "blockSound"));
    }
    if s.melee {
        let chance = data
            .db
            .get_sym(c.record)
            .and_then(|r| r.f32("impactSoundChance"))
            .unwrap_or(0.0);
        if roll() < chance {
            out.extend(sound(data, c, "impactSound"));
        }
        out.extend(
            held.chest
                .as_ref()
                .and_then(|h| data.db.get_sym(h.record))
                .and_then(|r| field(r, "armorImpactSound")),
        );
    }
    if s.critical && s.total >= 1.0 {
        out.extend(sound(data, c, "criticalHitSound"));
    }
}

/// A ranged weapon shot's sounds at the shooter: the shown enchantment's hit sound, then the
/// right-hand weapon's (else the left's) `hitSound` (`Weapon::PlayHitSound`).
pub fn shot(data: &GameData, held: &Held) -> [Option<&'static str>; 2] {
    let Some((w, ench)) = [&held.right, &held.left]
        .into_iter()
        .flatten()
        .find_map(|h| h.weapon_record(data).map(|w| (w, &h.ench)))
    else {
        return [None; 2];
    };
    [ench.hit, field(w, "hitSound")]
}

/// A skill's activation sounds at the caster (module doc): `skillActivatedSound`, then the set
/// `playSpecialAttackSoundN`'s entries.
pub fn activate(data: &GameData, c: &Character, skill: Sym) -> [Option<&'static str>; 5] {
    let mut out = [None; 5];
    let Some(r) = SkillSounds::of(data, skill) else {
        return out;
    };
    out[0] = r.activated;
    const SLOT: [&str; 4] = [
        "specialAttackSound1",
        "specialAttackSound2",
        "specialAttackSound3",
        "specialAttackSound4",
    ];
    for (i, slot) in SLOT.into_iter().enumerate() {
        if r.special >> i & 1 != 0 {
            out[1 + i] = sound(data, c, slot);
        }
    }
    out
}

pub fn spell_swipe(data: &GameData, skill: Sym) -> Option<&'static str> {
    SkillSounds::of(data, skill)?.swipe
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwipeBy {
    /// `SkillActivatedWeapon::SwipeAction`, the default attack without a cast.
    Weapon(Sym),
    /// The spells' and buffs' `SwipeAction`: the skill's `skillSwipeSound` only.
    Spell(Sym),
}

/// The action a swipe callback of `anim` belongs to: the cast the character is doing (or an
/// ally cast), the default attack (the Attack slot), else the cast whose hit already fired in
/// this animation.
pub fn swipe_action(
    anim: gd_sim::anim::AnimType,
    cast: Option<&gd_game_core::casting::Casting>,
    ally: Option<Sym>,
    last: Option<&gd_game_core::casting::LastCast>,
) -> Option<SwipeBy> {
    use gd_game_core::casting::Kind;
    match (cast, ally) {
        (Some(c), _) if c.kind == Kind::Weapon => Some(SwipeBy::Weapon(c.skill)),
        (Some(c), _) => Some(SwipeBy::Spell(c.skill)),
        (None, Some(s)) => Some(SwipeBy::Spell(s)),
        (None, None) if gd_sim::anim::is_attack(anim) => {
            Some(SwipeBy::Weapon(gd_game_core::casting::default_attack()))
        }
        (None, None) => last.filter(|l| l.anim == anim).map(|l| {
            if l.weapon {
                SwipeBy::Weapon(l.skill)
            } else {
                SwipeBy::Spell(l.skill)
            }
        }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectileEvent {
    /// Hit a target (exploding there or not).
    Hit { exploding: bool },
    /// Ended without a hit and exploded (`explodeOnMiss`).
    MissExplode,
    /// Ended without a hit (full distance, world contact).
    Destruct,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitAt {
    /// Each projectile it creates, at the launch point.
    Launch,
    /// Each target of its `TargetResult`, at the target.
    Target,
    /// Once per activation, at the caster.
    Caster,
    /// Once per activation, at the skill's point.
    Point,
}

/// The `skillHitSound` rule of skill class `class` other than [`HitAt::Launch`], if any.
pub fn hit_at(class: &str) -> Option<HitAt> {
    match class {
        "Skill_AttackSpell"
        | "Skill_AttackWave"
        | "Skill_AttackSpellCone"
        | "Skill_AttackSpellBeam"
        | "Skill_AttackSpellDrain"
        | "Skill_AttackRadiusGrow"
        | "Skill_AttackRadiusSpin"
        | "Skill_AttackLineFan"
        | "SkillSecondary_AttackRadiusLightning"
        | "Skill_AttackSpellChaos"
        | "Skill_AttackSpellChaosSpawnPet"
        | "Skill_AttackChain"
        | "SkillSecondary_ChainLightning"
        | "SkillSecondary_ChainBonus" => Some(HitAt::Target),
        "Skill_AttackRadius"
        | "Skill_AttackRadiusLightning"
        | "Skill_BuffAttackRadiusLightning"
        | "Skill_AttackRadiusLeap"
        | "Skill_AttackRadiusDisengage"
        | "Skill_AttackPathCharge"
        | "Skill_AttackProjectileBurst"
        | "Skill_SpawnPet"
        | "Skill_RefreshCooldown"
        | "Skill_GiveBonus"
        | "Skill_ChargePotion"
        | "Skill_OnHitAttackRadius"
        | "Skill_OnHitBuffSelf"
        | "Skill_CharonGeysers" => Some(HitAt::Caster),
        "Skill_TargetedSpawnPet"
        | "SkillSecondary_TargetedSpawnPet"
        | "Skill_AttackRadiusLightningSpawnPet"
        | "Skill_AttackBuff"
        | "Skill_AttackBuffRadius"
        | "Skill_BuffRadius" => Some(HitAt::Point),
        _ => None,
    }
}

/// Skill `skill`'s `skillHitSound` for the event `at`, when its class plays it there.
pub fn spell_hit(data: &GameData, skill: Sym, at: HitAt) -> Option<&'static str> {
    let r = SkillSounds::of(data, skill)?;
    if at != HitAt::Launch && r.hit_at != Some(at) {
        return None;
    }
    r.hit
}

/// The weapon-pool parent's own sound after a pool attack's (`Skill_WPAttack::PlaySwipeSound` /
/// `PlayHitSound`), unless the parent lacks `Skill.isParent` (`Skill_WeaponPool_ChargedFinale`
/// clears it). `swipe`: `skillSwipeSound`, else `skillHitSound`.
pub fn parent_sound(data: &GameData, parent: Sym, swipe: bool) -> Option<&'static str> {
    let r = SkillSounds::of(data, parent)?;
    if r.finale {
        return None;
    }
    if swipe { r.swipe } else { r.hit }
}

pub fn deactivate(data: &GameData, skill: Sym) -> Option<&'static str> {
    SkillSounds::of(data, skill)?.deactivated
}

/// A `SkillBuff` record going active (`skillCastSound`) or inactive (`skillUnCastSound`).
pub fn buff_cast(data: &GameData, buff: Sym, active: bool) -> Option<&'static str> {
    data.db.get_sym(buff).and_then(|r| {
        field(
            r,
            if active {
                "skillCastSound"
            } else {
                "skillUnCastSound"
            },
        )
    })
}

/// `Character::PlayStunSound` on `holder` (module doc).
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct StunSound {
    pub holder: Entity,
}

/// A character's `stunSound` entry (a form's first).
pub fn stun(data: &GameData, c: &Character) -> Option<&'static str> {
    sound(data, c, "stunSound")
}

fn stun_sounds(
    data: Res<GameData>,
    mut stuns: MessageReader<StunSound>,
    chars: Query<(&Character, &Transform)>,
    mut out: MessageWriter<PlaySound>,
) {
    for s in stuns.read() {
        let Ok((c, tf)) = chars.get(s.holder) else {
            continue;
        };
        let Some(pak) = stun(&data, c) else { continue };
        debug!("{}: stun -> {pak}", s.holder);
        out.write(PlaySound {
            pak,
            at: Some(tf.translation),
        });
    }
}

/// The per-target `skillHitSound`s ([`HitAt::Target`]) of the frame's non-projectile skill hits.
fn spell_hit_sounds(
    data: Res<GameData>,
    mut hits: MessageReader<gd_game_core::casting::SkillHit>,
    at: Query<&Transform>,
    mut out: MessageWriter<PlaySound>,
) {
    for h in hits.read() {
        if h.projectile {
            continue;
        }
        let Some(pak) = spell_hit(&data, h.skill, HitAt::Target) else {
            continue;
        };
        let Ok(tf) = at.get(h.target) else { continue };
        debug!("{}: skill hit -> {pak}", h.target);
        out.write(PlaySound {
            pak,
            at: Some(tf.translation),
        });
    }
}

/// Swipe callbacks at the character ([`swipe_action`]). Characters without combat (the paper
/// doll) make none.
fn swipe_sounds(
    data: Res<GameData>,
    mut callbacks: MessageReader<AnimCallback>,
    chars: Query<
        (
            &Character,
            &Transform,
            Option<&gd_game_core::casting::Casting>,
            Option<&crate::monster_skills::AllyCast>,
            Option<&gd_game_core::casting::LastCast>,
        ),
        With<Combatant>,
    >,
    picks: Query<&crate::weapon_pool::PoolPick>,
    mut holdings: Holdings,
    mut out: MessageWriter<PlaySound>,
    mut paks: Local<Vec<&'static str>>,
) {
    for cb in callbacks.read() {
        if !matches!(
            cb.name,
            Callback::Swipe | Callback::SwipeRight | Callback::SwipeLeft | Callback::SwipeBoth
        ) {
            continue;
        }
        let Ok((c, tf, cast, ally, last)) = chars.get(cb.entity) else {
            continue;
        };
        paks.clear();
        match swipe_action(cb.anim, cast, ally.map(|a| a.skill), last) {
            Some(SwipeBy::Weapon(skill)) => {
                // `SkillActivatedWeaponPool::SwipeAction` forwards to the picked
                // `Skill_WPAttack`, which plays its own sound and then the parent's.
                let pick = picks
                    .get(cb.entity)
                    .ok()
                    .filter(|p| p.is_for(skill))
                    .and_then(|p| p.pick.as_ref());
                match pick {
                    Some((wp, _)) => {
                        swipe(
                            &data,
                            c,
                            &holdings.of(cb.entity),
                            cb.name,
                            Some(*wp),
                            &mut paks,
                        );
                        paks.extend(parent_sound(&data, skill, true));
                    }
                    None => swipe(
                        &data,
                        c,
                        &holdings.of(cb.entity),
                        cb.name,
                        Some(skill),
                        &mut paks,
                    ),
                }
            }
            Some(SwipeBy::Spell(skill)) => paks.extend(spell_swipe(&data, skill)),
            None => continue,
        }
        for &pak in paks.iter() {
            debug!("{}: {} -> {pak}", cb.entity, cb.name.name());
            out.write(PlaySound {
                pak,
                at: Some(tf.translation),
            });
        }
    }
}

struct HeldLoop {
    owner: Entity,
    skill: Sym,
    target: Option<Entity>,
    loops: Vec<Entity>,
}

/// The channels', tethers' and reflect links' sounds (module doc): `startSound` and the loops when
/// one begins, `endSound` and the loops' fade when it is gone. PORT: every class by the same
/// fields; class-specific `startSound` moments (a drain's first target) are its start here.
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // the engine system params
fn held_loops(
    mut commands: Commands,
    data: Res<GameData>,
    channels: Query<(Entity, &gd_game_core::casting::Channel)>,
    tethers: Query<(Entity, &gd_game_core::secondary::Tethers)>,
    links: Query<(Entity, &gd_game_core::reflect_link::ReflectLinks)>,
    changed: Query<
        (),
        Or<(
            Changed<gd_game_core::casting::Channel>,
            Changed<gd_game_core::secondary::Tethers>,
            Changed<gd_game_core::reflect_link::ReflectLinks>,
        )>,
    >,
    mut gone_channels: RemovedComponents<gd_game_core::casting::Channel>,
    mut gone_tethers: RemovedComponents<gd_game_core::secondary::Tethers>,
    mut gone_links: RemovedComponents<gd_game_core::reflect_link::ReflectLinks>,
    at: Query<&Transform>,
    mut lists: Local<(Vec<HeldLoop>, Vec<(Entity, Sym, Option<Entity>)>)>,
    mut out: MessageWriter<PlaySound>,
) {
    let gone =
        gone_channels.read().count() + gone_tethers.read().count() + gone_links.read().count();
    if gone == 0 && changed.is_empty() {
        return;
    }
    let (held, now) = &mut *lists;
    now.clear();
    now.extend(channels.iter().map(|(e, c)| (e, c.skill, None)));
    now.extend(
        tethers
            .iter()
            .flat_map(|(e, t)| t.0.iter().map(move |t| (e, t.skill, Some(t.target)))),
    );
    now.extend(
        links
            .iter()
            .flat_map(|(e, l)| l.0.iter().map(move |l| (e, l.skill, Some(l.target)))),
    );
    held.retain(|h| {
        if now
            .iter()
            .any(|n| (n.0, n.1, n.2) == (h.owner, h.skill, h.target))
        {
            return true;
        }
        for e in &h.loops {
            commands.entity(*e).try_despawn();
        }
        if let (Some(pak), Ok(tf)) = (
            data.db.get_sym(h.skill).and_then(|r| field(r, "endSound")),
            at.get(h.owner),
        ) {
            out.write(PlaySound {
                pak,
                at: Some(tf.translation),
            });
        }
        false
    });
    for &(owner, skill, target) in now.iter() {
        if held
            .iter()
            .any(|h| (h.owner, h.skill, h.target) == (owner, skill, target))
        {
            continue;
        }
        let (Some(r), Ok(tf)) = (data.db.get_sym(skill), at.get(owner)) else {
            continue;
        };
        let spot = tf.translation;
        out.write_batch(field(r, "startSound").map(|pak| PlaySound {
            pak,
            at: Some(spot),
        }));
        let mut loops = Vec::new();
        if let Some(pak) = field(r, "loopSound") {
            loops.push(
                commands
                    .spawn(SoundLoop {
                        pak,
                        on: Some(target.unwrap_or(owner)),
                        at: spot,
                        fade: LOOP_FADE,
                    })
                    .id(),
            );
        }
        held.push(HeldLoop {
            owner,
            skill,
            target,
            loops,
        });
    }
}

/// A beam's `groundSound` (`Skill_AttackSpellBeam::StartEndEffects` / `DestroyBeams`): a ray that
/// meets a surface starts it at the emit point (looping, not tracked) when it is not playing, a
/// ray that meets none stops it, and the node going fades it over 500 ms.
/// PORT: the node's rays share one pak, so the last ray decides; a stop fades over 500 ms too.
fn beam_ground_sounds(
    mut commands: Commands,
    data: Res<GameData>,
    casters: Query<(Entity, &gd_game_core::casting::SpellBeams)>,
    mut playing: Local<Vec<(Entity, u64, Entity)>>,
) {
    if playing.is_empty() && casters.is_empty() {
        return;
    }
    playing.retain(|(owner, id, e)| {
        let live = casters.get(*owner).is_ok_and(|(_, b)| {
            b.0.iter()
                .any(|n| n.id == *id && n.surface.last() == Some(&true))
        });
        if !live {
            commands.entity(*e).try_despawn();
        }
        live
    });
    for (owner, beams) in &casters {
        for n in beams.0.iter().filter(|n| n.surface.last() == Some(&true)) {
            if playing.iter().any(|p| (p.0, p.1) == (owner, n.id)) {
                continue;
            }
            let Some(pak) = data
                .db
                .get_sym(n.skill)
                .and_then(|r| field(r, "groundSound"))
            else {
                continue;
            };
            let e = commands
                .spawn(SoundLoop {
                    pak,
                    on: None,
                    at: n.emit,
                    fade: LOOP_FADE,
                })
                .id();
            playing.push((owner, n.id, e));
        }
    }
}

/// The critical hit effect (`CombatManager::TakeAttack`): a crit (multiplier > 1) of the local
/// player of at least 1 damage spawns at the defender `combatformulas.dbr`'s `criticalhitFxPak`
/// (melee, style 1) or `projectileCritFxPak` (ranged weapon, style 2); other styles and
/// non-players spawn nothing.
/// PORT: `weapon && !melee` stands for style 2 (which projectile paths use it is not traced).
fn critical_fx(
    mut commands: Commands,
    data: Res<GameData>,
    mut made: MessageReader<AttackMade>,
    players: Query<(), With<gd_game_core::player::Player>>,
    chars: Query<&Transform>,
    mut paks: Local<Option<[Option<Sym>; 2]>>,
    mut fresh: gd_game_core::session::NewSession,
) {
    // A new session may run another mod's records.
    if fresh.begun() {
        *paks = None;
    }
    for m in made.read() {
        if m.miss.is_some() || m.multiplier <= 1.0 || m.total < 1.0 || !players.contains(m.attacker)
        {
            continue;
        }
        let paks = paks.get_or_insert_with(|| {
            let formulas = data
                .db
                .get_sym(gd_sim::stat!("records/game/combatformulas.dbr"));
            ["criticalhitFxPak", "projectileCritFxPak"].map(|key| {
                let pak = formulas.and_then(|r| r.str(key)).filter(|p| !p.is_empty());
                pak.map(Sym::new)
            })
        });
        let pak = if m.melee {
            paks[0]
        } else if m.weapon {
            paks[1]
        } else {
            continue;
        };
        let (Some(pak), Ok(tf)) = (pak, chars.get(m.target)) else {
            continue;
        };
        gd_game_core::visuals::spawn_fx(
            &mut commands,
            &data,
            pak,
            Transform::from_translation(tf.translation),
        );
    }
}

/// The hit, spell hit, held loop, beam ground, stun and critical sounds.
fn impact_sounds(
    mut s: ParamSet<(
        (
            Res<GameData>,
            MessageReader<AttackMade>,
            MessageReader<gd_game_core::casting::SkillHit>,
            Query<(&Character, &Transform)>,
            Holdings,
            MessageWriter<PlaySound>,
            (
                Local<Vec<(Entity, Sym, Sym)>>,
                Local<Vec<(Entity, Option<Sym>, bool)>>,
                Local<Vec<&'static str>>,
            ),
        ),
        (
            Res<GameData>,
            MessageReader<gd_game_core::casting::SkillHit>,
            Query<&Transform>,
            MessageWriter<PlaySound>,
        ),
        (
            Commands,
            Res<GameData>,
            Query<(Entity, &gd_game_core::casting::Channel)>,
            Query<(Entity, &gd_game_core::secondary::Tethers)>,
            Query<(Entity, &gd_game_core::reflect_link::ReflectLinks)>,
            Query<
                (),
                Or<(
                    Changed<gd_game_core::casting::Channel>,
                    Changed<gd_game_core::secondary::Tethers>,
                    Changed<gd_game_core::reflect_link::ReflectLinks>,
                )>,
            >,
            RemovedComponents<gd_game_core::casting::Channel>,
            RemovedComponents<gd_game_core::secondary::Tethers>,
            RemovedComponents<gd_game_core::reflect_link::ReflectLinks>,
            Query<&Transform>,
            Local<(Vec<HeldLoop>, Vec<(Entity, Sym, Option<Entity>)>)>,
            MessageWriter<PlaySound>,
        ),
        (
            Commands,
            Res<GameData>,
            Query<(Entity, &gd_game_core::casting::SpellBeams)>,
            Local<Vec<(Entity, u64, Entity)>>,
        ),
        (
            Res<GameData>,
            MessageReader<StunSound>,
            Query<(&Character, &Transform)>,
            MessageWriter<PlaySound>,
        ),
        (
            Commands,
            Res<GameData>,
            MessageReader<AttackMade>,
            Query<(), With<gd_game_core::player::Player>>,
            Query<&Transform>,
            Local<Option<[Option<Sym>; 2]>>,
            gd_game_core::session::NewSession,
        ),
    )>,
) {
    let (a0, a1, a2, a3, a4, a5, a6) = s.p0();
    hit_sounds(a0, a1, a2, a3, a4, a5, a6);
    let (a0, a1, a2, a3) = s.p1();
    spell_hit_sounds(a0, a1, a2, a3);
    let (a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11) = s.p2();
    held_loops(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11);
    let (a0, a1, a2, a3) = s.p3();
    beam_ground_sounds(a0, a1, a2, a3);
    let (a0, a1, a2, a3) = s.p4();
    stun_sounds(a0, a1, a2, a3);
    let (a0, a1, a2, a3, a4, a5, a6) = s.p5();
    critical_fx(a0, a1, a2, a3, a4, a5, a6);
}

/// The attacker's [`strike`] and the defender's [`struck`] sounds of the frame's attacks.
fn hit_sounds(
    data: Res<GameData>,
    mut made: MessageReader<AttackMade>,
    mut skill_hits: MessageReader<gd_game_core::casting::SkillHit>,
    chars: Query<(&Character, &Transform)>,
    mut holdings: Holdings,
    mut out: MessageWriter<PlaySound>,
    (mut parents, mut strikes, mut paks): (
        Local<Vec<(Entity, Sym, Sym)>>,
        Local<Vec<(Entity, Option<Sym>, bool)>>,
        Local<Vec<&'static str>>,
    ),
) {
    parents.clear();
    strikes.clear();
    parents.extend(skill_hits.read().filter_map(|h| {
        let p = h.parent.as_ref().filter(|p| !p.0.as_str().is_empty())?;
        Some((h.attacker, h.skill, p.0))
    }));
    for m in made.read() {
        if m.melee {
            let landed = m.miss.is_none();
            match strikes.iter_mut().find(|s| s.0 == m.attacker) {
                Some(s) => s.2 |= landed,
                None => strikes.push((m.attacker, m.skill, landed)),
            }
        }
        let Ok((c, tf)) = chars.get(m.target) else {
            continue;
        };
        let s = Struck {
            hit: m.miss.is_none(),
            blocked: m.blocked,
            melee: m.melee,
            critical: m.multiplier > 1.0,
            total: m.total,
        };
        paks.clear();
        struck(
            &data,
            c,
            &holdings.of(m.target),
            s,
            || gd_game_core::rng::f32() * 100.0,
            &mut paks,
        );
        for &pak in paks.iter() {
            debug!("{}: struck -> {pak}", m.target);
            out.write(PlaySound {
                pak,
                at: Some(tf.translation),
            });
        }
    }
    for &(attacker, skill, landed) in strikes.iter() {
        let Ok((c, tf)) = chars.get(attacker) else {
            continue;
        };
        let skill = skill.unwrap_or_else(gd_game_core::casting::default_attack);
        paks.clear();
        strike(
            &data,
            c,
            &holdings.of(attacker),
            Some(skill),
            landed,
            &mut paks,
        );
        // The pool attack's parent's `skillHitSound` follows its own.
        if let Some(p) = parents.iter().find(|p| p.0 == attacker && p.1 == skill)
            && let Some(pak) = parent_sound(&data, p.2, false)
        {
            let own = SkillSounds::of(&data, skill).is_some_and(|r| r.hit.is_some());
            paks.insert(usize::from(own), pak);
        }
        for &pak in paks.iter() {
            debug!("{attacker}: strike -> {pak}");
            out.write(PlaySound {
                pak,
                at: Some(tf.translation),
            });
        }
    }
}
