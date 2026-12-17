//! The tether data of `SkillSecondary_Tether`: a caster's active beams.
use crate::prelude::*;
use gd_formats::sym::Sym;

#[derive(Clone)]
pub struct Tether {
    pub target: Entity,
    pub skill: Sym,
    pub level_index: usize,
    pub left: f32,
    pub tick: f32,
    /// `tetherDelay` left: the beam shows and the hits start after it.
    pub delay: f32,
    pub max_range: f32,
    /// Seconds between hits (`timeBetweenAttacks` / spell cast speed).
    pub every: f32,
    /// `tetherThickness`: how far from the beam a foe is hit.
    pub thickness: f32,
    pub hurts_target: bool,
}

#[derive(Default)]
pub struct Tethers(pub Vec<Tether>);
anvil_ecs::components!(Tethers);
