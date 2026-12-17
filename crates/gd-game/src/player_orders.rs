//! Player orders: what the game's mouse and keyboard handlers decided, applied to the player.
//!
//! The input side ([`PlayerInputSet`]) writes [`PlayerOrder`]s; [`apply_orders`] applies them in order the same
//! frame, before the walk advances. An order is one of the engine's controller requests:
//! - the held button's repeat timer (`InGameUI.commandWait`, [`gd_game_core::player_orders::command_wait`]);
//! - a walk to an object the player interacts with (`MoveToNpc` / `MoveToFixedItem` / `MoveAndPickUpItem`), an
//!   attack on a foe (`SelectPrimaryAction`): one use of the primary attack ([`PrimaryUse`]);
//! - a plain move: to the object's coordinates when there is one, else the ground point under the cursor.
//!   PORT: the engine moves to the object's coordinates only; a request the rules drop falls back to the ground
//!   point;
//! - the keyboard movement (`InGameUI::Update`): the controller direction, a turn toward a look-at point
//!   (`RequestRotateAction`) and a hop 1.25 m ahead. PORT: the engine reaches the hop with a short plain move;
//!   here a strict nav path.
//!
//! One interaction target ([`InteractTarget`]) replaces the engine's controller state (`MoveToFixedItem` /
//! `MoveToNpc` / `MoveToItem`); the object's own use system takes it once in reach. Every new order drops it, as
//! a new primary action replaces the controller state; a started attack / cast / evade drops it too, and a
//! target that left the world expires.
//!
//! A move requested mid-swing / mid-cast / mid-evade waits in the character's pending-action slot
//! ([`gd_game_core::character::QueuedAction`], last wins) until the clip's `AllowInterrupt` point or its "End"
//! (the engine's one-slot action queue, `CharacterHandlerUpdate`).
use crate::prelude::*;
use anvil_ecs::entity::Entities;
use gd_game_actors::movement::{MovePath, MovementStage, apply_move_order};
use gd_game_actors::nav::Nav;
use gd_game_core::character::{CharCold, Character};
use gd_game_core::combat::{Combatant, Dead};
use gd_game_core::data::GameData;
use gd_game_core::player::{ControllerDirection, Player, PlayerSet};
use gd_game_core::player_orders::{InteractTarget, PlayerInputSet, PlayerOrder, PrimaryUse};

pub struct PlayerOrdersPlugin;

impl Plugin for PlayerOrdersPlugin {
    fn build(&self, app: &mut App) {
        app.register_required_components::<Player, InteractTarget>()
            .register_required_components::<Player, PrimaryUse>()
            .add_observer(ground_item_interactable)
            .add_observer(character_interactable)
            .add_message::<PlayerOrder>()
            .add_systems(
                Update,
                apply_orders
                    .in_set(PlayerSet)
                    .after(PlayerInputSet)
                    .before(MovementStage::Follow),
            );
    }
}

/// What an interact order walks to and uses: the walk goal's ring radius and its kind. Every interactable
/// object inserts it at spawn (ground items and characters by the observers below). An entity without it is
/// only walked to.
#[derive(Clone, Copy, PartialEq)]
pub struct Interactable {
    pub radius: f32,
    pub kind: InteractKind,
}
anvil_ecs::components!(Interactable);

impl Interactable {
    pub const fn fixed(radius: f32) -> Self {
        Self {
            radius,
            kind: InteractKind::Fixed,
        }
    }
}

/// How an interact walk is planned: an NPC's failed path falls back to a straight move to it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InteractKind {
    Fixed,
    Npc,
}

/// A ground item's [`Interactable`]: its record's item radius; a gold pile's is its
/// [`crate::loot::GOLD_RECORD`]'s.
fn ground_item_interactable(
    ev: On<Insert<crate::loot::GroundItem>>,
    items: Query<&crate::loot::GroundItem>,
    data: Res<GameData>,
    mut commands: Commands,
) {
    let Ok(gi) = items.get(ev.entity) else {
        return;
    };
    let r = data
        .db
        .get(
            gi.item
                .as_ref()
                .map_or(crate::loot::GOLD_RECORD, |i| i.base_name.as_str()),
        )
        .map_or(0.0, crate::loot_filter::item_radius);
    commands.entity(ev.entity).put(Interactable::fixed(r));
}

/// A non-player character's [`Interactable`] (only NPCs are interacted with): its record's radius.
fn character_interactable(
    ev: On<Insert<Character>>,
    chars: Query<&Character>,
    data: Res<GameData>,
    mut commands: Commands,
) {
    let Ok(ch) = chars.get(ev.entity) else {
        return;
    };
    if ch.is_player {
        return;
    }
    let radius = gd_game_core::combat::get_radius(
        data.db.get_sym(ch.record),
        gd_game_core::combat::ACTOR_RADIUS,
    );
    commands.entity(ev.entity).put(Interactable {
        radius,
        kind: InteractKind::Npc,
    });
}

/// Routes an interact request (a click or the Interact key).
fn apply_interact(
    e: Entity,
    from: Vec3,
    path: &mut MovePath,
    cb: &mut Combatant,
    interact: &mut InteractTarget,
    cold: &mut CharCold,
    nav: &Nav,
    objects: &Query<(&GlobalTransform, Option<&Interactable>)>,
    scratch: &mut gd_sim::nav::PathScratch,
) {
    cb.target = None;
    interact.0 = None;
    cold.queued = None;
    let Ok((gt, it)) = objects.get(e) else {
        return;
    };
    let at = gt.translation();
    let r = it.map_or(0.6, |i| i.radius);
    if it.is_some() {
        interact.0 = Some(e);
    }
    if let Some(p) = crate::chests::path_near(&nav.0, scratch, from, at, r) {
        path.points = p;
    } else if it.is_some_and(|i| i.kind == InteractKind::Npc) {
        // No nav path: a straight move, not a talk from afar that `run_conversations` closes at once
        // (PORT, `DefaultRequestMoveAction`'s `FindPath` fallback).
        path.points = vec![at];
    }
}

pub fn apply_orders(
    mut orders: MessageReader<PlayerOrder>,
    mut used: MessageReader<gd_game_actors::controller_target::UseObject>,
    nav: Res<Nav>,
    mut scratch: Local<gd_sim::nav::PathScratch>,
    data: Res<GameData>,
    entities: &Entities,
    mut players: Query<
        (
            &Transform,
            &mut MovePath,
            &mut Combatant,
            &mut InteractTarget,
            &mut Character,
            &mut CharCold,
            &mut ControllerDirection,
            &mut PrimaryUse,
        ),
        (With<Player>, Without<Dead>),
    >,
    objects: Query<(&GlobalTransform, Option<&Interactable>)>,
) {
    let Some((tf, mut path, mut cb, mut interact, mut ch, mut cold, mut controller, mut primary)) =
        players.single_mut()
    else {
        orders.clear();
        used.clear();
        return;
    };
    let from = tf.translation;
    if interact.0.is_some_and(|e| !entities.contains(e)) {
        interact.0 = None;
    }
    let clear = |cb: &mut Combatant, interact: &mut InteractTarget, primary: &mut PrimaryUse| {
        cb.target = None;
        interact.0 = None;
        primary.0 = false;
    };
    for order in orders.read() {
        match *order {
            PlayerOrder::Elapse(dt) => path.repath -= dt,
            PlayerOrder::Clear => clear(&mut cb, &mut interact, &mut primary),
            PlayerOrder::Interact(e) => {
                primary.0 = false;
                apply_interact(
                    e,
                    from,
                    &mut path,
                    &mut cb,
                    &mut interact,
                    &mut cold,
                    &nav,
                    &objects,
                    &mut scratch,
                );
            }
            PlayerOrder::Attack(e) => {
                if cb.target != Some(e) {
                    path.points.clear();
                }
                cb.target = Some(e);
                primary.0 = true;
                interact.0 = None;
                // A queued skill stays and runs before the attack: the action queue drops a primary attack
                // request while a skill waits (`AttackAction::QueryActionPermission`).
                cold.queued
                    .take_if(|q| matches!(q, gd_game_core::character::QueuedAction::Move(_)));
            }
            PlayerOrder::Move { to, ground, camera } => {
                interact.0 = None;
                let order = gd_game_core::character::MoveOrder { to, ground, camera };
                let busy = matches!(
                    ch.state,
                    gd_game_core::character::CharState::Attack
                        | gd_game_core::character::CharState::Cast
                        | gd_game_core::character::CharState::Evade
                        | gd_game_core::character::CharState::Pickup
                );
                if busy && !ch.can_act() {
                    // Runs at the clip's `AllowInterrupt` point or its "End".
                    cold.queued = Some(gd_game_core::character::QueuedAction::Move(order));
                } else {
                    if busy {
                        // Recovery cancel: the cancelled remainder becomes the attack-delay
                        // (`AttackAction::QueryActionPermission`).
                        if matches!(
                            ch.state,
                            gd_game_core::character::CharState::Attack
                                | gd_game_core::character::CharState::Cast
                        ) {
                            ch.attack_delay = ch.attack_delay.max(ch.remaining_ms());
                        }
                        ch.state = gd_game_core::character::CharState::Run;
                    }
                    apply_move_order(
                        &mut path,
                        &nav.0,
                        &mut scratch,
                        &data,
                        ch.record,
                        from,
                        order,
                    );
                }
            }
            PlayerOrder::Controller { dir, length, aim } => {
                if length > 0.0 {
                    interact.0 = None;
                }
                let mut next = *controller;
                next.dir = dir;
                next.length = length;
                if let Some(aim) = aim {
                    next.aim = aim;
                }
                controller.set_if_neq(next);
            }
            PlayerOrder::Turn(point) => ch.turn.look_at(point),
            PlayerOrder::Hop(dest) => {
                interact.0 = None;
                let y = nav
                    .0
                    .ground([dest.x, dest.y + 0.5, dest.z])
                    .unwrap_or(dest.y);
                if let Some(p) = nav.0.find_path_strict(
                    &mut scratch,
                    from.to_array(),
                    [dest.x, y, dest.z],
                    gd_game_actors::nav::PATH_BUDGET_LONG,
                ) {
                    path.points = p.into_iter().skip(1).map(Vec3::from).collect();
                }
            }
        }
    }
    for u in used.read() {
        primary.0 = false;
        apply_interact(
            u.0,
            from,
            &mut path,
            &mut cb,
            &mut interact,
            &mut cold,
            &nav,
            &objects,
            &mut scratch,
        );
    }
}
