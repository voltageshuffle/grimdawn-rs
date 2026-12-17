//! The player's orders ([`PlayerOrder`]), the interaction target and the primary attack use, and the fixed actors'
//! use ranges. gd-game's `player_orders` applies the orders.
use crate::prelude::*;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PlayerInputSet;
anvil_ecs::system_sets!(PlayerInputSet);

#[derive(Clone, Copy, PartialEq)]
pub enum PlayerOrder {
    /// The held button's repeat timer runs for this many seconds.
    Elapse(f32),
    Clear,
    /// Walks beside the object `0` and interacts with it once in reach, dropping the attack target and the
    /// pending interaction. A non-interactable object is only walked to.
    Interact(Entity),
    /// One use of the primary attack on `0` ([`PrimaryUse`]): walks into reach and swings / casts once. A new
    /// target stops the walk; the held button's repeat on the same one keeps it.
    Attack(Entity),
    /// A plain move to `to`, else to `ground`; `camera` is for the retry of a point above the player. Sets the
    /// repeat timer.
    Move {
        to: Option<Vec3>,
        ground: Option<Vec3>,
        camera: Vec3,
    },
    /// The keyboard's controller direction and length; `aim` in Keyboard Only.
    Controller {
        dir: Vec3,
        length: f32,
        aim: Option<Vec3>,
    },
    /// Turns toward a look-at point (`RequestRotateAction`).
    Turn(Vec3),
    /// The keyboard's hop to a point ahead (its height from the nav ground there).
    Hop(Vec3),
}
anvil_ecs::messages!(PlayerOrder);

/// The wait before a held button (or the held Move key) issues its next command, in seconds
/// (`InGameUI::HandleMouseEvent`): 10 ms when the command was taken or the player is moving, else 50 ms.
pub fn command_wait(taken: bool, moving: bool) -> f32 {
    if taken || moving { 0.010 } else { 0.050 }
}

/// The player controller's pending interaction; the use systems route by the entity's component and clear it
/// on use.
#[derive(Default)]
pub struct InteractTarget(pub Option<Entity>);
anvil_ecs::components!(InteractTarget);

/// One use of the primary attack: `SelectPrimaryAction`'s UseSkill controller state ends once its skill was
/// used, so a click attacks once and only the held button's repeat attacks again. [`PlayerOrder::Attack`] arms
/// it; the swing / cast that starts on [`Combatant::target`](crate::combat::Combatant::target) spends it, and so
/// does any skill request that runs, as a new controller state replaces the UseSkill one. A repeat while the same
/// skill's clip runs spends it too without starting another (`AttackAction::QueryActionPermission` drops the
/// running skill's own request); only a repeat past the clip's `AllowInterrupt` chains the next use. The target
/// stays the running swing's and is dropped when the action ends unarmed. A skill queued meanwhile goes before the
/// next primary use.
#[derive(Default)]
pub struct PrimaryUse(pub bool);
anvil_ecs::components!(PrimaryUse);

/// Use range of a fixed item (`ControllerPlayerState::DefaultRequestInteractableAction`): player radius + object
/// radius + `usableRange`, 1 m more once the walk has ended (`ControllerPlayerStateMoveToFixedItem::EndOfPathReached`).
pub fn usable_range(player_radius: f32, object_radius: f32, usable: f32, path_end: bool) -> f32 {
    player_radius + object_radius + usable + if path_end { 1.0 } else { 0.0 }
}
