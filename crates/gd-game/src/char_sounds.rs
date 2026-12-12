//! Character sounds and footprints: which sound pak / footprint decal a character's animation
//! callbacks and swipes pick, with a shapeshift form's overrides (`Character::form_records`).
//!
//! A `Character` keeps two `CharacterSounds` tables: its own and an override one
//! (`SetOverrideSounds` loads `replacementSounds`). Every use takes the override entry when it has
//! one, else the own one, entry by entry ([`sound`]). The chances (`voxSoundChance`,
//! `specialAttackSound1..4Chance`) are the own record's. Footprints likewise
//! (`SetOverrideFootsteps`): `footPrint<Surface>`, falling back to `footPrint` of the same record,
//! the override set before the own one ([`footprint`]).
//!
//! `Character::AnimationCallback` ([`callback`]): `voxSound`, `deathSound1..3`,
//! `specialAttackSound1..4` play at the character (with a chance > 0 only when
//! `rand() × 0.0030488 + 0.1` ≤ it; death sounds always); the own record's `genericSound1..4`,
//! `bodyFallSound` and `voiceSound1..3` play when the same roll ≤ its `<name>Chance` (0 never; no
//! form override); `L Footstep` / `R Footstep` play the foot sound of the surface below (none or
//! no foot sounds: nothing), tracked on the character, and place that surface's footprint at the
//! actor's coords on the floor, 0.05 m up (the stock meshes lack `BN_LToe` / `BN_RToe`).
//!
//! Low-health warning ([`low_health_vox`], `Character::PlayLowHealthSoundIfNeeded`): a latch per
//! character — at life ≤ `lowHealthTriggerLevel`% of max it plays `lowHealthSound` once and
//! re-arms at life ≥ `lowHealthResetLevel`% (levels from the own record, sound from the override
//! table). Locked-object voices ([`locked_vox`], `Player::PlayLockedChestVox`) are picked here.
//!
//! PORT: the action's own callback handling is not consulted; the running sounds are not played.
use crate::prelude::*;
use gd_formats::anm::Callback;
use gd_formats::arz::{Record, Side};
use gd_game_core::character::Character;
use gd_game_core::combat::{Combatant, Dead};
use gd_game_core::data::GameData;
use gd_game_core::visuals::PlaySound;

pub use gd_sim::surface::Surface;

/// The form's `replacementSounds` entry when it has one, else the character record's.
pub fn sound(data: &GameData, c: &Character, slot: &str) -> Option<&'static str> {
    let entry = |r: &Record| r.str(slot).filter(|s| !s.is_empty());
    c.form_records()
        .and_then(|f| data.db.get_sym(f.sounds?))
        .and_then(entry)
        .or_else(|| data.db.get_sym(c.record).and_then(entry))
}

/// A character record's foot sounds and footprints per [`Surface`] (`foot<Surface>`; `footPrint<Surface>`
/// else `footPrint`), read once.
struct Feet {
    sound: [Option<&'static str>; 8],
    print: [Option<&'static str>; 8],
}

impl Feet {
    /// `None` for a record without a database slot.
    fn of(r: &Record) -> Option<&'static Feet> {
        static BAKED: Side<Feet> = Side::new();
        BAKED.get(r, || Self::bake(r))
    }

    fn bake(r: &Record) -> Feet {
        let field = |k: &str| r.str(k).filter(|s| !s.is_empty());
        let mut f = Feet {
            sound: [None; 8],
            print: [None; 8],
        };
        for s in SURFACES {
            let (foot, print) = foot_keys(s);
            f.sound[surface_ix(s)] = field(foot);
            f.print[surface_ix(s)] = field(print).or_else(|| field("footPrint"));
        }
        f
    }
}

/// The form's `replacementFootsteps` set's footprint when it has one, else the character record's.
fn footprint(data: &GameData, c: &Character, s: Surface) -> Option<&'static str> {
    let form = c
        .form_records()
        .and_then(|f| Feet::of(data.db.get_sym(f.footsteps?)?)?.print[surface_ix(s)]);
    form.or_else(|| Feet::of(data.db.get_sym(c.record)?)?.print[surface_ix(s)])
}

/// The form's `replacementSounds` foot sound for `s`, else the character record's.
fn foot_sound(data: &GameData, c: &Character, s: Surface) -> Option<&'static str> {
    let form = c
        .form_records()
        .and_then(|f| Feet::of(data.db.get_sym(f.sounds?)?)?.sound[surface_ix(s)]);
    form.or_else(|| Feet::of(data.db.get_sym(c.record)?)?.sound[surface_ix(s)])
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Heard {
    pub sound: Option<&'static str>,
    /// `true`: the left foot.
    pub footprint: Option<(&'static str, bool)>,
    /// Moves with the character (footsteps).
    pub tracked: bool,
}

const SURFACES: [Surface; 8] = [
    Surface::Grass,
    Surface::Dirt,
    Surface::Sand,
    Surface::Snow,
    Surface::Stone,
    Surface::Wood,
    Surface::Water,
    Surface::Mud,
];

/// The surface's slot in [`SURFACES`].
fn surface_ix(s: Surface) -> usize {
    match s {
        Surface::Grass => 0,
        Surface::Dirt => 1,
        Surface::Sand => 2,
        Surface::Snow => 3,
        Surface::Stone => 4,
        Surface::Wood => 5,
        Surface::Water => 6,
        Surface::Mud => 7,
    }
}

/// The `foot<Surface>` and `footPrint<Surface>` fields.
fn foot_keys(s: Surface) -> (&'static str, &'static str) {
    match s {
        Surface::Grass => ("footGrass", "footPrintGrass"),
        Surface::Dirt => ("footDirt", "footPrintDirt"),
        Surface::Sand => ("footSand", "footPrintSand"),
        Surface::Snow => ("footSnow", "footPrintSnow"),
        Surface::Stone => ("footStone", "footPrintStone"),
        Surface::Wood => ("footWood", "footPrintWood"),
        Surface::Water => ("footWater", "footPrintWater"),
        Surface::Mud => ("footMud", "footPrintMud"),
    }
}

/// The `<slot>Chance` field of a chance-rolled callback.
fn chance_key(name: Callback) -> &'static str {
    match name {
        Callback::GenericSound1 => "genericSound1Chance",
        Callback::GenericSound2 => "genericSound2Chance",
        Callback::GenericSound3 => "genericSound3Chance",
        Callback::GenericSound4 => "genericSound4Chance",
        Callback::BodyFallSound => "bodyFallSoundChance",
        Callback::VoiceSound1 => "voiceSound1Chance",
        Callback::VoiceSound2 => "voiceSound2Chance",
        Callback::VoiceSound3 => "voiceSound3Chance",
        Callback::VoxSound => "voxSoundChance",
        Callback::SpecialAttackSound1 => "specialAttackSound1Chance",
        Callback::SpecialAttackSound2 => "specialAttackSound2Chance",
        Callback::SpecialAttackSound3 => "specialAttackSound3Chance",
        Callback::SpecialAttackSound4 => "specialAttackSound4Chance",
        _ => unreachable!(),
    }
}

pub fn is_footstep(name: Callback) -> bool {
    matches!(name, Callback::LeftFootstep | Callback::RightFootstep)
}

/// `rand() × 0.0030488 + 0.1`, 0.1 .. 100.
pub fn roll() -> f32 {
    gd_game_core::rng::f32() * 99.9 + 0.1
}

/// `Character::AnimationCallback`; `surface` none: no foot sound; `roll` is drawn only for a sound
/// with a chance.
pub fn callback(
    data: &GameData,
    c: &Character,
    name: Callback,
    surface: impl Into<Option<Surface>>,
    roll: impl FnOnce() -> f32,
) -> Heard {
    let slot = name.name();
    let left = match name {
        Callback::LeftFootstep => true,
        Callback::RightFootstep => false,
        Callback::DeathSound1 | Callback::DeathSound2 | Callback::DeathSound3 => {
            return Heard {
                sound: sound(data, c, slot),
                ..default()
            };
        }
        Callback::GenericSound1
        | Callback::GenericSound2
        | Callback::GenericSound3
        | Callback::GenericSound4
        | Callback::BodyFallSound
        | Callback::VoiceSound1
        | Callback::VoiceSound2
        | Callback::VoiceSound3 => {
            let Some(r) = data.db.get_sym(c.record) else {
                return Heard::default();
            };
            let Some(pak) = r.str(slot).filter(|s| !s.is_empty()) else {
                return Heard::default();
            };
            let chance = r.f32(chance_key(name)).unwrap_or(0.0);
            return Heard {
                sound: (roll() <= chance).then_some(pak),
                ..default()
            };
        }
        Callback::VoxSound
        | Callback::SpecialAttackSound1
        | Callback::SpecialAttackSound2
        | Callback::SpecialAttackSound3
        | Callback::SpecialAttackSound4 => {
            let chance = data
                .db
                .get_sym(c.record)
                .and_then(|r| r.f32(chance_key(name)))
                .unwrap_or(0.0);
            let s = sound(data, c, slot).filter(|_| chance <= 0.0 || roll() <= chance);
            return Heard {
                sound: s,
                ..default()
            };
        }
        _ => return Heard::default(),
    };
    let Some(surface) = surface.into() else {
        return Heard::default();
    };
    Heard {
        sound: foot_sound(data, c, surface),
        footprint: footprint(data, c, surface).map(|d| (d, left)),
        tracked: true,
    }
}

/// `Player::PlayLocked*Vox`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockedKind {
    Chest,
    Door,
    Shrine,
}

impl LockedKind {
    pub fn slot(self) -> &'static str {
        match self {
            LockedKind::Chest => "lockedChestSound",
            LockedKind::Door => "lockedDoorSound",
            LockedKind::Shrine => "lockedShrineSound",
        }
    }
}

/// Override else own ([`sound`]).
pub fn locked_vox(data: &GameData, c: &Character, kind: LockedKind) -> Option<&'static str> {
    sound(data, c, kind.slot())
}

/// The record's levels as fractions of max life.
#[derive(Component)]
pub struct LowHealth {
    trigger: f32,
    reset: f32,
    latched: bool,
}

/// `Character::PlayLowHealthSoundIfNeeded` for living characters whose life changed (levels 0 when
/// unset: never triggers). [`LowHealth`] is added at the first wound.
#[allow(clippy::type_complexity)] // the engine system params
#[inline(never)]
pub fn low_health_vox(
    profiles: Res<Profiles>,
    mut commands: Commands,
    data: Res<GameData>,
    mut chars: Query<
        (
            Entity,
            &Character,
            &Combatant,
            &GlobalTransform,
            Option<&mut LowHealth>,
        ),
        (Without<Dead>, Changed<Combatant>),
    >,
    mut out: MessageWriter<PlaySound>,
) {
    for (e, c, cb, gt, state) in &mut chars {
        let max = profiles[cb.profile].sheet.life;
        if max <= 0.0 || cb.life <= 0.0 {
            continue;
        }
        let warn = match state {
            Some(mut s) => s.step(cb.life, max),
            None if cb.life >= max => continue,
            None => {
                let rec = data.db.get_sym(c.record);
                let level = |k: &str| rec.and_then(|r| r.f32(k)).unwrap_or(0.0) * 0.01;
                let mut s = LowHealth {
                    trigger: level("lowHealthTriggerLevel"),
                    reset: level("lowHealthResetLevel"),
                    latched: false,
                };
                let warn = s.step(cb.life, max);
                commands.entity(e).try_put(s);
                warn
            }
        };
        if warn && let Some(pak) = sound(&data, c, "lowHealthSound") {
            out.write(PlaySound {
                pak,
                at: Some(gt.translation()),
            });
        }
    }
}

impl LowHealth {
    fn step(&mut self, life: f32, max: f32) -> bool {
        if self.latched {
            if life >= self.reset * max {
                self.latched = false;
            }
            false
        } else if life <= self.trigger * max {
            self.latched = true;
            true
        } else {
            false
        }
    }
}
