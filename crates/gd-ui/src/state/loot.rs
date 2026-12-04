//! The ground-loot label / hide view state: the label the cursor is on ([`HoveredLabel`]), the
//! loot filter's hide-all flag ([`ItemsHidden`]) and the filtered-out marker ([`FilteredOut`]).
//! The binary's `loot.rs` writes them; `gd_ui`'s loot filter / tooltip / HUD read them.
use crate::prelude::*;

#[derive(Resource, Default)]
pub struct HoveredLabel(pub Option<Entity>);

#[derive(Component)]
pub struct FilteredOut;

/// "Toggle Hide All Items" is on (the engine's HUD flag `UIPlayerHud.itemsShown` is the opposite).
#[derive(Resource, Default)]
pub struct ItemsHidden(pub bool);
