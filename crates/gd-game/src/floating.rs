//! Floating world texts: game event 27 (`EventManager::Send(.., 0x1B)`), a rising text at a world position
//! (drawn by `grimdawn::ui::floating`).
//!
//! The event: object id, world position, font style record, text, flags, scale
//! (`FloatingTextEvent::FloatingTextEvent`: flags 6, scale 1). Senders (only for the main player or its pets):
//! - money (`Character::TakeBonus`): the amount (raised by the gold bonus %, attribute 56),
//!   `GiveMoneyFormat`, `moneyPickupStyle`, flags 28 ([`FloatingText::money`]);
//! - pickups (`OnPickup`, main player only; [`FloatingText::pickup`]): `ItemRelic` / `ItemCharm` /
//!   `QuestItem` the item's name in `relicPickupStyle`; `OneShot_Potion` / `OneShot_Scroll` the same in
//!   `healthPotionPickupStyle`; `OneShot_PotionHealth` / `_PotionMana` `tagHUD_PotionHealth` /
//!   `tagHUD_PotionEnergy` in `health…` / `manaPotionPickupStyle`; flags 28; other items say nothing;
//! - experience (`GameEngine::HandleExperienceNotification`): only for a Hero or Boss / Quest / SuperBoss
//!   kill with experience, `tagXPAwarded` in `style_experiencebarpopup.dbr`, flags 6
//!   ([`FloatingText::experience`]); the cinematic text goes out with it
//!   ([`crate::progress::kill_experience`]);
//! - combat numbers (`CombatManager::TakeAttack`, with the `displayDamage` option, for the main player or
//!   a monster whose `GetLeader` is the main player; the `pet…` styles for a pet; [`combat_text`]):
//!   - fumble `tagFumble` at the attacker's `HeadEffect` point; dodge `tagDodge`, deflect `tagDeflect`,
//!     miss `tagMiss` at the defender's; each in `fumble/dodge/deflect/missStyle`, flags 70, no object;
//!   - a shield block: no damage `tagBlock` (`blockStyle`), else `HitFormat` in `partialBlockStyle`;
//!     flags 70, scale 1;
//!   - damage < 1: nothing; a normal hit `HitFormat` in `hitStyle`, flags 70, scale
//!     `Player::RegisterCombatTextHit(damage)`;
//!   - a critical (multiplier > 1) `CriticalHitFormatMult` with the `critMultipliers` option, else
//!     `CriticalHitFormat`, with the defender's object id, flags 133, style `critStyle[tier − 1]`
//!     (`GameEngine::GetCritTextStyle`: past the list → the first), scale `RegisterCombatTextCrit(damage)`;
//!   - a pet's hit or critical takes `petHitStyle` / `petCritStyle` and the player's
//!     `RegisterCombatTextCrit(damage)` as scale.
//!
//!   `Player::RegisterCombatTextHit` / `…Crit` keep a running sum and count of the damage and return
//!   0.8 + 0.4 × (clamp(damage / mean, 0.5, 1.5) − 0.5) ([`CombatTextMeans`]). Retaliation and reflection
//!   hits show as plain hits on the struck foe ([`crate::combat::CounterHit`]).
//!
//!   Invulnerable (`TakeAttack`, `ProvidesInvulnerability`: only `Skill_BuffSelfInvulnerable`): the attack
//!   deals nothing and `tagInvulnerable` rises in `(pet)InvulnerableStyle`, flags 70. PORT: not sent; stock
//!   data has no `Skill_BuffSelfInvulnerable` record.
//! - DoT numbers (`DurationDamageManager::Update`, same option): once a second per character with ≥ 1
//!   damage of the main player's own DoTs ([`gd_game_core::afflictions::DotNumbers`]) at the victim's
//!   `HeadEffect`, no object, flags 6, scale `RegisterCombatTextHit(damage)`; the largest multiplier ≤ 1
//!   `HitFormat` in `hitStyle`, else `CriticalHitFormat(Mult)` in `critStyle[0]` ([`dot_text`]).
//!
//! - Projectile fumble (`ProjectileBase::ApplyFumbleDamage`, with the `displayDamage` option, only when the shooter is
//!   the main player itself, not a pet): `tagFumble` at the shooter's `HeadEffect`, no object, `fumbleStyle`,
//!   flags 6, scale 1 ([`FloatingText::projectile_fumble`]).
use crate::prelude::*;
use gd_formats::options::Opt;
use gd_formats::vfs::Database;
use gd_game_core::floating::{Args, TextArg};
use gd_sim::combat::MissReason;

/// Event 27's flags for a money pickup: 0x04 fade out, 0x08 queue behind the object's pending texts,
/// 0x10 arc away sideways.
pub const MONEY_PICKUP_FLAGS: u32 = 28;
/// 0x40 random direction, 0x04 fade, 0x02 rise.
pub const COMBAT_FLAGS: u32 = 70;
/// 0x80 per-object offsets, 0x04 fade, 0x01 grow and shrink.
pub const CRIT_FLAGS: u32 = 133;
/// 0x04 fade, 0x02 rise.
pub const EXPERIENCE_FLAGS: u32 = 6;
const EXPERIENCE_STYLE: &str = "records/ui/styles/text/style_experiencebarpopup.dbr";

pub struct FloatingTextPlugin;

impl Plugin for FloatingTextPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<FloatingText>().add_systems(
            Update,
            combat_texts
                .after(gd_game_core::combat::CombatSet)
                .after(gd_game_core::afflictions::AfflictionStage::Tick),
        );
    }
}

/// A floating text request (event 27).
#[derive(Message, Clone, Debug, PartialEq)]
pub struct FloatingText {
    /// The object it rises from ("HeadEffect"), if any.
    pub entity: Option<Entity>,
    /// Where it starts; the object's point replaces it once shown.
    pub position: Vec3,
    /// Text tag and its `{%d0}`, `{%.0f1}`, `{%s2}`… arguments.
    pub tag: &'static str,
    pub args: gd_game_core::floating::Args,
    pub style: &'static str,
    pub flags: u32,
    pub scale: f32,
}

fn engine_str(db: &Database, field: &str) -> &'static str {
    db.get_sym(gd_sim::stat!("records/game/gameengine.dbr"))
        .and_then(|r| r.str(field))
        .unwrap_or_default()
}

impl FloatingText {
    /// `ProjectileBase::ApplyFumbleDamage`: the main player's projectile left its aim.
    pub fn projectile_fumble(db: &Database, position: Vec3) -> Self {
        Self {
            entity: None,
            position,
            tag: "tagFumble",
            args: Args::NONE,
            style: engine_str(db, "fumbleStyle"),
            flags: EXPERIENCE_FLAGS,
            scale: 1.0,
        }
    }
    /// `Character::TakeBonus`.
    pub fn money(db: &Database, entity: Entity, position: Vec3, amount: u64) -> Self {
        Self {
            entity: Some(entity),
            position,
            tag: "GiveMoneyFormat",
            args: Args::of([TextArg::Num(amount as f32)]),
            style: engine_str(db, "moneyPickupStyle"),
            flags: MONEY_PICKUP_FLAGS,
            scale: 1.0,
        }
    }

    /// The `OnPickup` text of an item of record `item`, if its class has one.
    pub fn pickup(db: &Database, entity: Entity, position: Vec3, item: &str) -> Option<Self> {
        let rec = db.get(item)?;
        let name = || {
            rec.str("description")
                .filter(|d| !d.is_empty())
                .map(|d| ("SimpleStringFormat", Args::of([TextArg::Tag(d.into())])))
        };
        let ((tag, args), style) = match rec.class {
            "ItemRelic" | "ItemCharm" | "QuestItem" => (name()?, "relicPickupStyle"),
            "OneShot_Potion" | "OneShot_Scroll" => (name()?, "healthPotionPickupStyle"),
            "OneShot_PotionHealth" => (
                ("tagHUD_PotionHealth", Args::NONE),
                "healthPotionPickupStyle",
            ),
            "OneShot_PotionMana" => (("tagHUD_PotionEnergy", Args::NONE), "manaPotionPickupStyle"),
            _ => return None,
        };
        Some(Self {
            entity: Some(entity),
            position,
            tag,
            args,
            style: engine_str(db, style),
            flags: MONEY_PICKUP_FLAGS,
            scale: 1.0,
        })
    }

    /// `HandleExperienceNotification`: None but for a hero or boss kill.
    pub fn experience(
        player: Entity,
        position: Vec3,
        class: gd_game_core::monsters::Class,
        xp: u64,
    ) -> Option<Self> {
        (xp > 0 && (class == gd_game_core::monsters::Class::Hero || class.is_boss())).then(|| {
            Self {
                entity: Some(player),
                position,
                tag: "tagXPAwarded",
                args: Args::of([TextArg::Num(xp as f32)]),
                style: EXPERIENCE_STYLE,
                flags: EXPERIENCE_FLAGS,
                scale: 1.0,
            }
        })
    }
}

/// `Player::RegisterCombatTextHit` / `…Crit`: running damage sums and counts.
#[derive(Component, Default, Clone, Debug)]
pub struct CombatTextMeans {
    hit: (f32, f32),
    crit: (f32, f32),
}

impl CombatTextMeans {
    fn register(m: &mut (f32, f32), damage: f32) -> f32 {
        m.0 += damage;
        m.1 += 1.0;
        (((damage / (m.0 / m.1)).clamp(0.5, 1.5) - 0.5) * 0.400_000_04) + 0.8
    }
    pub fn hit(&mut self, damage: f32) -> f32 {
        Self::register(&mut self.hit, damage)
    }
    pub fn crit(&mut self, damage: f32) -> f32 {
        Self::register(&mut self.crit, damage)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    Attacker,
    Defender,
}

/// The combat number of one attack outcome, without its position. `pet`: a pet of the player attacked;
/// `mult`: the `critMultipliers` option.
pub fn combat_text(
    db: &Database,
    made: &crate::combat::AttackMade,
    pet: bool,
    means: &mut CombatTextMeans,
    mult: bool,
) -> Option<(FloatingText, At)> {
    // The engine's style field: `<name>Style`, a pet's `pet<Name>Style`.
    let style = |name: &str, pet_name: &str| engine_str(db, if pet { pet_name } else { name });
    let plain = |tag: &'static str, style: &'static str| FloatingText {
        entity: None,
        position: Vec3::ZERO,
        tag,
        args: Args::NONE,
        style,
        flags: COMBAT_FLAGS,
        scale: 1.0,
    };
    let damage = made.total;
    if let Some(m) = made.miss {
        return Some(match m {
            MissReason::Fumble => (
                plain("tagFumble", style("fumbleStyle", "petFumbleStyle")),
                At::Attacker,
            ),
            MissReason::Dodge => (
                plain("tagDodge", style("dodgeStyle", "petDodgeStyle")),
                At::Defender,
            ),
            MissReason::Deflect => (
                plain("tagDeflect", style("deflectStyle", "petDeflectStyle")),
                At::Defender,
            ),
            MissReason::Missed => (
                plain("tagMiss", style("missStyle", "petMissStyle")),
                At::Defender,
            ),
        });
    }
    if made.blocked {
        if damage <= 0.0 {
            return Some((
                plain("tagBlock", style("blockStyle", "petBlockStyle")),
                At::Defender,
            ));
        }
        let mut t = plain(
            "HitFormat",
            style("partialBlockStyle", "petPartialBlockStyle"),
        );
        t.args = Args::of([TextArg::Num(damage), TextArg::Num(made.multiplier)]);
        return Some((t, At::Defender));
    }
    if damage < 1.0 {
        return None;
    }
    let args = Args::of([TextArg::Num(damage), TextArg::Num(made.multiplier)]);
    if made.multiplier <= 1.0 {
        let scale = if pet {
            means.crit(damage)
        } else {
            means.hit(damage)
        };
        return Some((
            FloatingText {
                args,
                scale,
                ..plain("HitFormat", style("hitStyle", "petHitStyle"))
            },
            At::Defender,
        ));
    }
    let style = if pet {
        style("critStyle", "petCritStyle")
    } else {
        let i = made.tier.wrapping_sub(1) as usize;
        db.get_sym(gd_sim::stat!("records/game/gameengine.dbr"))
            .and_then(|r| {
                r.strs_iter("critStyle")
                    .nth(i)
                    .or_else(|| r.strs_iter("critStyle").next())
            })
            .unwrap_or_default()
    };
    let scale = means.crit(damage);
    Some((
        FloatingText {
            entity: Some(made.target),
            args,
            scale,
            flags: CRIT_FLAGS,
            ..plain(
                if mult {
                    "CriticalHitFormatMult"
                } else {
                    "CriticalHitFormat"
                },
                style,
            )
        },
        At::Defender,
    ))
}

/// The once-a-second DoT number.
pub fn dot_text(
    db: &Database,
    damage: f32,
    multiplier: f32,
    means: &mut CombatTextMeans,
    mult: bool,
) -> FloatingText {
    let scale = means.hit(damage);
    let (tag, style) = if multiplier <= 1.0 {
        ("HitFormat", engine_str(db, "hitStyle"))
    } else {
        let first = db
            .get_sym(gd_sim::stat!("records/game/gameengine.dbr"))
            .and_then(|r| r.strs_iter("critStyle").next())
            .unwrap_or_default();
        (
            if mult {
                "CriticalHitFormatMult"
            } else {
                "CriticalHitFormat"
            },
            first,
        )
    };
    let args = Args::of([
        TextArg::Num(damage),
        TextArg::Num(if multiplier <= 1.0 { 1.0 } else { multiplier }),
    ]);
    FloatingText {
        entity: None,
        position: Vec3::ZERO,
        tag,
        args,
        style,
        flags: EXPERIENCE_FLAGS,
        scale,
    }
}

/// A character's `HeadEffect` attach point in the world, else 1.6 m up.
pub fn head_point(
    tf: &Transform,
    ch: Option<&gd_game_core::character::Character>,
    meshes: &anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
) -> Vec3 {
    ch.and_then(|c| gd_game_core::casting::attach_point_bind(c.mesh(meshes), "HeadEffect"))
        .map_or(tf.translation + Vec3::Y * 1.6, |l| tf.transform_point(l))
}

/// The combat numbers of the player's and its pets' attacks, counter hits and DoTs this frame.
#[allow(clippy::too_many_arguments)] // the engine system params
fn combat_texts(
    mut commands: Commands,
    (mut made, mut counters, mut dots): (
        MessageReader<crate::combat::AttackMade>,
        MessageReader<crate::combat::CounterHit>,
        MessageReader<gd_game_core::afflictions::DotNumbers>,
    ),
    data: Res<gd_game_core::data::GameData>,
    meshes: Res<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    players: Query<Entity, With<gd_game_core::player::Player>>,
    pets: Query<&crate::pets::Pet>,
    mut means: Query<&mut CombatTextMeans>,
    chars: Query<(&Transform, Option<&gd_game_core::character::Character>)>,
    mut texts: MessageWriter<FloatingText>,
    options: Res<gd_game_core::options::GameOptions>,
) {
    if made.is_empty() && counters.is_empty() && dots.is_empty() {
        return;
    }
    let player = players.single();
    let Some(player) = player.filter(|_| options.flag(Opt::DisplayDamage)) else {
        made.clear();
        counters.clear();
        dots.clear();
        return;
    };
    let mult = options.flag(Opt::CritMultipliers);
    let mut fresh = None;
    let mut show = |m: &crate::combat::AttackMade| {
        let pet = pets.get(m.attacker).is_ok_and(|p| p.owner == player);
        if m.attacker != player && !pet {
            return;
        }
        let mut own = means.get_mut(player).ok();
        let mine = match own.as_deref_mut() {
            Some(x) => x,
            None => fresh.get_or_insert_with(CombatTextMeans::default),
        };
        let Some((mut t, at)) = combat_text(data.db, m, pet, mine, mult) else {
            return;
        };
        let Ok((tf, ch)) = chars.get(if at == At::Attacker {
            m.attacker
        } else {
            m.target
        }) else {
            return;
        };
        t.position = head_point(tf, ch, &meshes);
        texts.write(t);
    };
    for m in made.read() {
        show(m);
    }
    for c in counters.read() {
        show(&crate::combat::AttackMade {
            attacker: c.attacker,
            target: c.target,
            skill: None,
            parent: None,
            critical: c.hit.critical,
            weapon: false,
            melee: false,
            miss: c.hit.miss,
            blocked: c.hit.blocked,
            multiplier: c.hit.multiplier,
            tier: c.hit.tier,
            total: c.hit.total,
            offensive_ability: 0.0,
            defensive_ability: 0.0,
            debuff: false,
        });
    }
    for d in dots.read() {
        let Ok((tf, ch)) = chars.get(d.target) else {
            continue;
        };
        let mut own = means.get_mut(player).ok();
        let mine = match own.as_deref_mut() {
            Some(x) => x,
            None => fresh.get_or_insert_with(CombatTextMeans::default),
        };
        let mut t = dot_text(data.db, d.damage, d.multiplier, mine, mult);
        t.position = head_point(tf, ch, &meshes);
        texts.write(t);
    }
    if let Some(f) = fresh {
        commands.entity(player).try_put(f);
    }
}
