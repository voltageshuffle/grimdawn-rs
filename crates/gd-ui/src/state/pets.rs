//! The selected pets ([`PetSelection`], in selection order) and the pet-order input set: the binary's
//! `pets.rs` world input writes them, `gd_ui::pets` draws the portraits.
use crate::prelude::*;

#[derive(Default, Clone, PartialEq)]
pub struct PetSelection(pub Vec<Entity>);
anvil_ecs::resources!(PetSelection);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PetInputSet;
anvil_ecs::system_sets!(PetInputSet);

impl PetSelection {
    pub fn toggle(&mut self, pet: Entity) {
        match self.0.iter().position(|e| *e == pet) {
            Some(i) => {
                self.0.remove(i);
            }
            None => self.0.push(pet),
        }
    }
}
