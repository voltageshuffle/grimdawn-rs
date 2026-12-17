//! Ascendant altar data: offering boxes, session altar state, formula / reagent reads.
use crate::prelude::*;

/// Reagent → (formula record, exclusive).
pub fn formula_of(db: &gd_formats::vfs::Database, reagent: &str) -> Option<(String, bool)> {
    formula_name(db, reagent).map(|(f, excl)| (f.to_owned(), excl))
}

/// [`formula_of`] borrowing the record name.
fn formula_name(db: &gd_formats::vfs::Database, reagent: &str) -> Option<(&'static str, bool)> {
    let g = db.get(gd_sim::ascendant::GAME_ASCENDANT)?;
    for (field, excl) in [
        ("altarExclusiveRecipes", true),
        ("altarInclusiveRecipes", false),
    ] {
        for f in g.strs_iter(field) {
            if db.get(f).is_some_and(|r| {
                r.str("reagentBaseBaseName")
                    .is_some_and(|n| n.eq_ignore_ascii_case(reagent))
            }) {
                return Some((f, excl));
            }
        }
    }
    None
}

pub fn formula_reagents(db: &gd_formats::vfs::Database) -> Vec<String> {
    let Some(g) = db.get(gd_sim::ascendant::GAME_ASCENDANT) else {
        return Vec::new();
    };
    g.strs("altarExclusiveRecipes")
        .into_iter()
        .chain(g.strs("altarInclusiveRecipes"))
        .filter_map(|f| {
            db.get(f)
                .and_then(|r| r.str("reagentBaseBaseName").map(str::to_owned))
        })
        .collect()
}

/// The centre takes an exclusive formula's reagent, the five boxes inclusive ones.
#[derive(Clone, Default, PartialEq)]
pub struct Offering {
    pub center: Option<String>,
    pub boxes: [Option<String>; 5],
}

impl Offering {
    /// Exclusive reagents go in the free centre, inclusive in the first free box.
    /// False when not a formula reagent or its box is taken.
    pub fn place(&mut self, db: &gd_formats::vfs::Database, reagent: &str) -> bool {
        let Some((_, excl)) = formula_name(db, reagent) else {
            return false;
        };
        if excl {
            if self.center.is_none() {
                self.center = Some(reagent.to_owned());
                return true;
            }
        } else if let Some(b) = self.boxes.iter_mut().find(|b| b.is_none()) {
            *b = Some(reagent.to_owned());
            return true;
        }
        info!("ascendant: no free box for ", reagent);
        false
    }

    pub fn placed(&self) -> Vec<String> {
        self.center
            .iter()
            .chain(self.boxes.iter().flatten())
            .cloned()
            .collect()
    }
}

/// Each formula with its level (boxes holding its reagent), in first-placed order.
pub fn formula_levels(db: &gd_formats::vfs::Database, placed: &[String]) -> Vec<(String, u32)> {
    let mut levels: Vec<(String, u32)> = Vec::new();
    for r in placed {
        let Some((f, _)) = formula_name(db, r) else {
            continue;
        };
        match levels.iter_mut().find(|l| l.0 == f) {
            Some(l) => l.1 += 1,
            None => levels.push((f.to_owned(), 1)),
        }
    }
    levels
}

/// Reagents per box (`reagentBaseQuantity`, min 1; `ItemArtifactFormula::GetReagentBaseQuantityForFormula`).
pub fn reagent_quantity(db: &gd_formats::vfs::Database, reagent: &str) -> u32 {
    formula_name(db, reagent)
        .and_then(|(f, _)| db.get(f))
        .and_then(|f| f.i32("reagentBaseQuantity"))
        .unwrap_or(1)
        .max(1) as u32
}

#[derive(Default)]
pub struct AltarState {
    pub activated: bool,
    pub reagents: Offering,
    pub formulas: gd_sim::ascendant::Ascendant,
}
anvil_ecs::resources!(AltarState);
