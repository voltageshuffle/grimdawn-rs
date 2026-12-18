//! The hover target the world mouse handler picks (the binary's `hover` module) and the cursor mark it carries:
//! `gd_ui::cursor` reads them, the binary's hover system writes them.
use crate::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Object,
    Npc,
    Character,
    Breakable,
}

/// What the world mouse handler (`InGameUI::HandleMouseEvent`) marks for the cursor about the hover target:
/// - `Attack` when the object under the cursor has an id and the controller's combat enemy is set (an enemy, a
///   targetable breakable);
/// - for a visible `Npc` that `IsOfInterest` (true for every `Npc` subclass): `Merchant` when its class is
///   `NpcMerchant` (or derives from it: no stock class does), else `Dialog`; then the record's
///   `interactIconOverride`: "Dialog" clears the flags and sets `Dialog`, "Attack" sets `Attack`.
///
/// The combat enemy is not the hover target: the handler clears it each event, picks the object under the cursor from
/// the whole list (`PickObjectUnderCursor`) and, when there is one, sets the combat enemy from the enemy list's pick
/// (the touched enemy / targetable breakable nearest to the player). So a container, door or non-interest NPC that
/// wins the hover over an enemy still gets `Attack`, while an NPC's merchant / dialog marks outrank it in
/// `crate::cursor::select`. While an enemy-target skill runs (target type 2), an ally under the cursor drops the object:
/// no hover target, no mark. With `targetLock` the held button keeps the object.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Interact {
    #[default]
    None,
    Attack,
    Dialog,
    Merchant,
}

#[derive(Default, PartialEq, Clone, Copy)]
pub struct HoverPoint(pub Option<Vec2>);
anvil_ecs::resources!(HoverPoint);

/// The hover name's source, resolved where it is drawn: a text tag, or a character record whose cached hover name
/// and race text apply.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Name {
    #[default]
    None,
    Tag(&'static str),
    Record(&'static str),
}

#[derive(Default, PartialEq, Clone)]
pub struct Hovered {
    pub entity: Option<Entity>,
    pub name: Name,
    pub kind: Kind,
    pub interact: Interact,
    pub outline: Option<Vec3>,
    /// `monsterClassification` index (Common 0 … SuperBoss 5).
    pub classification: u8,
}
anvil_ecs::resources!(Hovered);
