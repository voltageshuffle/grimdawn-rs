//! Damage sectors: the cells of the map's damage layer (sector layer 7, `DamageSectorData`) hurt a
//! player standing in them.
//!
//! Game.dll `TickManager` (1000 ms period, factor 1.0; not while paused): for each player, the layer-7
//! id of its cell in its own region's level; with an entry whose damage × factor is above 0, a player
//! not invincible and without an active purity skill (`SkillManager::IsPurityActive`; stock lists none):
//! - takes `CombatManager::ApplyDamage(max life × damage, type)`: absorbs but no `TakeAttack`, so no
//!   resistance, then `Player::CancelAcceleratedLifeRegen` puts the player in combat for 1 s ([`SECTOR_COMBAT`],
//!   [`Constitution::enter_combat`]: the timer is set, even when a longer one was running);
//! - the entry's effect record starts emitting at the player's centre of mass (placed, not attached).
//!   PORT: the `FxPak` branch of a record that is no `EffectEntity` is not ported (no stock use).
use crate::afflictions::Afflictions;
use crate::combat::Invincible;
use crate::constitution::Constitution;
use crate::prelude::*;
use gd_game_core::combat::{Combatant, Dead};
use gd_game_core::data::GameData;
use gd_game_core::levels::Levels;
use gd_game_core::player::Player;

const DAMAGE_LAYER: usize = 7;

/// `TickManager::Tick` passes `CancelAcceleratedLifeRegen` 1000 ms × its factor (1.0).
const SECTOR_COMBAT: f32 = 1.0;

/// `TickManager` +0: ms to the next tick.
#[derive(Resource)]
pub struct TickManager(pub i32);

impl Default for TickManager {
    fn default() -> Self {
        Self(1000)
    }
}

pub struct DamageSectorsPlugin;

impl Plugin for DamageSectorsPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<TickManager>().add_systems(
            Update,
            damage_tick
                .run_if(resource_exists::<Levels>)
                .run_if(resource_exists::<GameData>)
                .before(gd_game_core::afflictions::AfflictionStage::Tick),
        );
    }
}

#[allow(clippy::too_many_arguments)] // the engine system params
fn damage_tick(
    profiles: Res<Profiles>,
    mut commands: Commands,
    (time, mut carry): (Res<Time>, Local<f32>),
    levels: Res<Levels>,
    mut ticks: ResMut<TickManager>,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    mut players: Query<
        (
            &Transform,
            &Combatant,
            &gd_game_core::character::Character,
            &mut Afflictions,
            Has<Invincible>,
            Option<&mut Constitution>,
        ),
        (With<Player>, Without<Dead>),
    >,
) {
    ticks.0 -= gd_game_core::session::frame_ms(&mut carry, &time);
    if ticks.0 >= 0 {
        return;
    }
    let mut n = 0;
    while ticks.0 < 0 {
        ticks.0 += 1000;
        n += 1;
    }
    let region = gd_game_core::riftgates::player_region(rt.as_deref());
    for (tf, cb, ch, mut afflictions, invincible, mut constitution) in &mut players {
        let Some(sector) = sector_at(&levels, region, tf.translation) else {
            continue;
        };
        if sector.damage <= 0.0 || invincible {
            continue;
        }
        let Some(ty) = u8::try_from(sector.kind)
            .ok()
            .and_then(gd_sim::attributes::CombatType::from_id)
        else {
            warn!("damage sector: combat type {}", sector.kind);
            continue;
        };
        let at = tf.translation + tf.rotation * ch.center();
        for _ in 0..n {
            afflictions.apply_damage(ty, profiles[cb.profile].sheet.life * sector.damage);
            if let Some(c) = constitution.as_deref_mut() {
                c.enter_combat(SECTOR_COMBAT);
            }
            if !sector.record.is_empty() {
                // Once a second at most: the interned name outlives the effect.
                let record = Sym::new(&sector.record);
                gd_game_core::visuals::notify(&mut commands, record.as_str());
                commands.spawn((
                    gd_game_core::visuals::EffectSpec {
                        despawn_when_complete: true,
                        ..gd_game_core::visuals::EffectSpec::record(record)
                    },
                    Transform::from_translation(at),
                ));
            }
        }
    }
}

/// The layer-7 entry of the cell in `region`'s level (else whichever loaded level covers `pos`).
fn sector_at(
    levels: &Levels,
    region: Option<usize>,
    pos: Vec3,
) -> Option<&gd_formats::map::sector::DamageSector> {
    let guid = match region.filter(|r| *r != usize::MAX) {
        Some(r) => levels.sector_guid_in(r, pos, DAMAGE_LAYER)?,
        None => levels.sector_guid(pos, DAMAGE_LAYER)?,
    };
    levels.damages.iter().find(|d| d.base.ints == guid)
}
