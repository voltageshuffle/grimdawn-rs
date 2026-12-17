//! The shape-change system set.

/// The body swap of a shape change; what draws the character orders after it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShapeshiftSet {
    Wear,
}
anvil_ecs::system_sets!(ShapeshiftSet { Wear });
