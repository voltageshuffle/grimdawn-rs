//! Save data shared with the world: the open map's layout ([`MapLayout`]).
use crate::prelude::*;

/// The open world map, owned here: readers borrow it, background jobs read what they need through
/// `gd_formats::map::read_level` / `read_minimap` on a reader of their own.
pub struct MapLayout(pub gd_formats::map::MapFile);
anvil_ecs::resources!(MapLayout);

impl MapLayout {
    /// The first spawn point's world position.
    pub fn spawn_point(&self) -> Option<Vec3> {
        let sp = self.0.spawn_points.first()?;
        let r = self.0.regions.get(sp.region as usize)?;
        Some(crate::levels::region_origin(r) + Vec3::from(sp.position))
    }
}

/// `(slot, type)` of a new character's hotbar 0: type 0 = default weapon attack, otherwise a `HotSlot::Plain`
/// type (2/3 health/mana potion, 5 evade).
const NEW_HOTBAR: [(usize, u32); 6] = [(10, 0), (11, 0), (24, 2), (25, 3), (26, 0), (46, 5)];

/// Hotbar 0 of a new character.
pub fn new_hotbar() -> Vec<gd_formats::save::gdc::HotSlot> {
    use gd_formats::save::gdc::HotSlot;
    let mut hotbar = vec![HotSlot::Empty; 47];
    for (i, ty) in NEW_HOTBAR {
        hotbar[i] = if ty == 0 {
            HotSlot::Skill {
                skill: "records/skills/default/defaultweaponattack.dbr".into(),
                is_item_skill: 0,
                item: String::new(),
                equip_location: 0,
            }
        } else {
            HotSlot::Plain(ty)
        };
    }
    hotbar
}

/// `GameEngine::GetGameDifficultyAsPath`.
pub const DIFFICULTY_DIRS: [&str; 3] = ["Normal", "Elite", "Ultimate"];
