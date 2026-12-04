//! Attribute sums keyed by interned field name: [`Stats`], the [`stat!`](crate::stat) constants, and the catalog's
//! field names as [`Sym`]s ([`syms`], [`def_of`]).
//!
//! A [`Stats`] read is one `u32` hash probe (about 2.4 ns at 30 to 600 keys; a sorted `Vec` binary search is
//! 4 to 10 ns and builds slower above ~100 keys, a `BTreeMap<String, _>` 45 to 80 ns). Iteration order follows
//! the interning order, which is process-local: anything order-sensitive (RNG rolls) sorts by [`Sym::as_str`].
//! Keys are lower-case ([`Sym`]); chance-gated instances are `<field>@<chance>` ([`chance_key`](crate::actor)).

use crate::attributes::FieldDef;
use crate::prelude::*;
use gd_formats::collections::SymMap;
pub use gd_formats::sym::Sym;
use spin::LazyLock;

#[doc(hidden)]
pub use spin::Once as __Once;

/// Summed attribute values by field name; a missing field is 0.
pub type Stats = SymMap<f32>;

pub trait StatsExt {
    /// The value of `k`, 0 when absent.
    fn val(&self, k: Sym) -> f32;
    /// Adds `v` to `k`.
    fn add(&mut self, k: Sym, v: f32);
}

impl StatsExt for Stats {
    #[inline]
    fn val(&self, k: Sym) -> f32 {
        self.get(&k).copied().unwrap_or(0.0)
    }

    #[inline]
    fn add(&mut self, k: Sym, v: f32) {
        *self.entry(k).or_insert(0.0) += v;
    }
}

/// A fixed field name as a [`Sym`], interned once per call site (one atomic load per use).
#[macro_export]
macro_rules! stat {
    ($name:expr) => {{
        static S: $crate::stat_map::__Once<$crate::stat_map::Sym> = $crate::stat_map::__Once::new();
        *S.call_once(|| $crate::stat_map::Sym::new($name))
    }};
}

/// A [`FieldDef`]'s field names, interned, in [`FieldDef::fields`] order.
#[derive(Clone, Copy, Debug)]
pub struct DefSyms {
    pub value: Option<Sym>,
    pub min: Option<Sym>,
    pub max: Option<Sym>,
    pub chance: Option<Sym>,
    pub modifier: Option<Sym>,
    pub duration_min: Option<Sym>,
    pub duration_max: Option<Sym>,
    pub duration_modifier: Option<Sym>,
    pub ratio: Option<Sym>,
}

impl DefSyms {
    pub fn fields(&self) -> impl Iterator<Item = Sym> {
        [
            self.value,
            self.min,
            self.max,
            self.chance,
            self.modifier,
            self.duration_min,
            self.duration_max,
            self.duration_modifier,
            self.ratio,
        ]
        .into_iter()
        .flatten()
    }
}

static DEFS: LazyLock<Vec<DefSyms>> = LazyLock::new(|| {
    let s = |f: Option<&'static str>| f.map(Sym::new);
    crate::catalog::FIELDS
        .iter()
        .map(|d| DefSyms {
            value: s(d.value),
            min: s(d.min),
            max: s(d.max),
            chance: s(d.chance),
            modifier: s(d.modifier),
            duration_min: s(d.duration_min),
            duration_max: s(d.duration_max),
            duration_modifier: s(d.duration_modifier),
            ratio: s(d.ratio),
        })
        .collect()
});

/// The first catalog entry, in table order, that loads each field ([`crate::attributes::lookup`] by id).
static BY_FIELD: LazyLock<SymMap<&'static FieldDef>> = LazyLock::new(|| {
    let mut m = SymMap::default();
    for (d, syms) in crate::catalog::FIELDS.iter().zip(DEFS.iter()) {
        for k in syms.fields() {
            m.entry(k).or_insert(d);
        }
    }
    m
});

/// The interned field names of `d`, which must be an entry of [`crate::catalog::FIELDS`].
#[inline]
pub fn syms(d: &FieldDef) -> &'static DefSyms {
    let at = d as *const FieldDef as usize - crate::catalog::FIELDS.as_ptr() as usize;
    let i = at / size_of::<FieldDef>();
    debug_assert!(i < crate::catalog::FIELDS.len());
    &DEFS[i]
}

/// The catalog entry that loads the field `k` ([`crate::attributes::lookup`] without the string hash).
#[inline]
pub fn def_of(k: Sym) -> Option<&'static FieldDef> {
    BY_FIELD.get(&k).copied()
}
