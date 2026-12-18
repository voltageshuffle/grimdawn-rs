//! A skill record's values at one level index, baked on first use so a hit reads arrays and scalars instead of
//! looking record fields up by name ([`SkillBake`], cached per record by [`bake_of`]), and the sums a [`SkillUse`]
//! makes of them ([`Local`]).
use super::*;
use anvil_platform::sync::atomic::{AtomicU32, Ordering::Relaxed};
use core::ops::Deref;

/// A skill's racial bonus: its races and `[percent, absolute]` damage.
pub type Racial = (Vec<Sym>, [f32; 2]);

/// Size of the per-type modifier tables, indexed by `CombatType as usize`.
pub(super) const MOD_TYPES: usize = CombatType::ALL.len() + 1;

/// One (record, level index)'s values for [`SkillUse`]. The sums over a use's records are linear, so each table
/// is the record's own, added up per hit.
pub(super) struct SkillBake {
    /// Every numeric field at the level, by lower-case name ([`SkillUse::f`]).
    fields: Stats,
    /// The offense slots' values ([`dense_from`]).
    pub dense: [SlotVals; OFFENSE_SLOTS],
    /// [`hit_mod`] and [`dot_mod`] of the record's own fields per damage type.
    pub hit: [f32; MOD_TYPES],
    pub dot: [(f32, f32); MOD_TYPES],
    pub mana_burn_ratio: f32,
    pub crit_damage_modifier: f32,
    /// `offensiveDamageMultModifier`, `weaponDamagePct` and `retaliationDamagePct`.
    pub damage_mult: f32,
    pub weapon_pct: f32,
    pub retaliation_pct: f32,
    /// `skillComboChargeLevel` (truncated) and `skillComboChargeDuration` in ms ([`crate::combo::skill_combo`]).
    pub combo_level: i32,
    pub combo_duration_ms: f32,
    /// `skillManaCost`, then `skillManaCostReduction`, its chance, `…Modifier` and its chance.
    pub mana: [f32; 5],
    pub conversions: Vec<combat::Conversion>,
    /// `racialBonusRace` and `racialBonusPercentDamage` / `racialBonusAbsoluteDamage`; `None` without races.
    pub racial: Option<Racial>,
    pub exclude_racial: bool,
    pub charge_potion: bool,
    pub weapon_pool: bool,
    /// [`DotSource`] owner key of the record (the hash of its name, as [`add_fields`]).
    pub owner: u64,
    /// The last [`SkillBake::qualifies`] answer: valid bit, result bit, right and left weapon types.
    qualified: AtomicU32,
}

impl SkillBake {
    fn new(rec: &Record, li: usize) -> Self {
        let mut fields = Stats::default();
        for (k, _) in rec.fields().iter() {
            if let Some(v) = level_value(rec, k, li) {
                fields.entry(Sym::new(k)).or_insert(v);
            }
        }
        let get = |k: Sym| fields.val(k);
        let mut hit = [0.0; MOD_TYPES];
        let mut dot = [(0.0, 0.0); MOD_TYPES];
        for id in 1..MOD_TYPES {
            if let Some(ty) = CombatType::from_id(id as u8) {
                hit[ty as usize] = hit_mod(get, ty);
                dot[ty as usize] = dot_mod(get, ty);
            }
        }
        let mut conversions = Vec::new();
        conversions_of_into(rec, li, &mut conversions);
        let races: Vec<Sym> = rec.strs_iter("racialBonusRace").map(Sym::new).collect();
        Self {
            dense: dense_from(get),
            hit,
            dot,
            mana_burn_ratio: get(stat!("offensiveManaBurnDamageRatio")),
            crit_damage_modifier: get(stat!("offensiveCritDamageModifier")),
            damage_mult: get(stat!("offensiveDamageMultModifier")),
            weapon_pct: get(stat!("weaponDamagePct")),
            retaliation_pct: get(stat!("retaliationDamagePct")),
            combo_level: get(stat!("skillComboChargeLevel")) as i32,
            combo_duration_ms: get(stat!("skillComboChargeDuration")) * 1000.0,
            mana: [
                get(stat!("skillManaCost")),
                get(stat!("skillManaCostReduction")),
                get(stat!("skillManaCostReductionChance")),
                get(stat!("skillManaCostReductionModifier")),
                get(stat!("skillManaCostReductionModifierChance")),
            ],
            conversions,
            racial: (!races.is_empty()).then(|| {
                (
                    races,
                    [
                        get(stat!("racialBonusPercentDamage")),
                        get(stat!("racialBonusAbsoluteDamage")),
                    ],
                )
            }),
            exclude_racial: rec.bool("excludeRacialDamage"),
            charge_potion: rec.class == "Skill_ChargePotion",
            weapon_pool: rec.class.starts_with("Skill_WeaponPool"),
            owner: anvil_platform::collections::hash_one(rec.name),
            fields,
            qualified: AtomicU32::new(0),
        }
    }

    #[inline]
    pub fn field(&self, k: Sym) -> f32 {
        self.fields.val(k)
    }

    /// [`crate::weapon_pool::qualifies`] of the record for the held weapons. The hands change rarely, so the last
    /// answer is kept.
    pub fn qualifies(
        &self,
        rec: &Record,
        right: Option<crate::equip::WeaponType>,
        left: Option<crate::equip::WeaponType>,
    ) -> bool {
        const VALID: u32 = 1 << 24;
        const RESULT: u32 = 1 << 25;
        let key = |w: Option<crate::equip::WeaponType>| w.map_or(0xFF, |w| w as u32);
        let hands = key(right) << 8 | key(left);
        let last = self.qualified.load(Relaxed);
        if last & VALID != 0 && last & 0xFFFF == hands {
            return last & RESULT != 0;
        }
        let ok = crate::weapon_pool::qualifies(rec, None, right, left);
        self.qualified
            .store(VALID | hands | if ok { RESULT } else { 0 }, Relaxed);
        ok
    }
}

/// A record's baked levels ([`BAKES`]), clamped to its longest per-level array like
/// [`level_value`], and its level-free values.
pub(super) struct RecordBakes {
    levels: Vec<Once<Box<SkillBake>>>,
    /// [`range_scale`]'s bands: min, max, scale % of `projectileDamageRange<n>`.
    pub bands: Option<[[f32; 3]; 3]>,
}

impl RecordBakes {
    fn new(rec: &Record) -> Self {
        let n = rec
            .fields()
            .iter()
            .map(|(_, v)| v.len())
            .max()
            .unwrap_or(1)
            .max(1);
        Self {
            levels: (0..n).map(|_| Once::new()).collect(),
            bands: range_bands(rec),
        }
    }
}

/// `projectileDamageRange<n>Min/Max/Scale` (n = 1..3) of the burst / ring classes.
pub(super) fn range_bands(rec: &Record) -> Option<[[f32; 3]; 3]> {
    const KEYS: [[&str; 3]; 3] = [
        [
            "projectileDamageRange1Min",
            "projectileDamageRange1Max",
            "projectileDamageRange1Scale",
        ],
        [
            "projectileDamageRange2Min",
            "projectileDamageRange2Max",
            "projectileDamageRange2Scale",
        ],
        [
            "projectileDamageRange3Min",
            "projectileDamageRange3Max",
            "projectileDamageRange3Scale",
        ],
    ];
    matches!(
        rec.class,
        "Skill_AttackProjectileBurst"
            | "Skill_AttackProjectileRing"
            | "SkillSecondary_AttackProjectileRing"
    )
    .then(|| {
        KEYS.map(|[lo, hi, scale]| {
            [
                rec.f32(lo).unwrap_or(0.0),
                rec.f32(hi).unwrap_or(0.0),
                rec.i32(scale).unwrap_or(0) as f32,
            ]
        })
    })
}

static BAKES: gd_formats::arz::Side<RecordBakes> = gd_formats::arz::Side::new();

pub(super) fn record_bakes(rec: &Record) -> Option<&RecordBakes> {
    BAKES.get(rec, || RecordBakes::new(rec))
}

/// A cached bake, or a fresh one for a record whose fields were replaced after indexing.
pub(super) enum BakeRef<'a> {
    Cached(&'a SkillBake),
    Fresh(Box<SkillBake>),
}

impl Deref for BakeRef<'_> {
    type Target = SkillBake;
    #[inline]
    fn deref(&self) -> &SkillBake {
        match self {
            Self::Cached(b) => b,
            Self::Fresh(b) => b,
        }
    }
}

pub(super) fn bake_of(rec: &Record, li: usize) -> BakeRef<'_> {
    match record_bakes(rec) {
        Some(b) => {
            let i = li.min(b.levels.len() - 1);
            BakeRef::Cached(b.levels[i].call_once(|| Box::new(SkillBake::new(rec, i))))
        }
        None => BakeRef::Fresh(Box::new(SkillBake::new(rec, li))),
    }
}

/// A [`SkillUse`]'s own record (× its `scale`), learned modifiers and parent, summed: what one attack reads.
pub(super) struct Local {
    pub dense: [SlotVals; OFFENSE_SLOTS],
    pub hit: [f32; MOD_TYPES],
    pub dot: [(f32, f32); MOD_TYPES],
    pub mana_burn_ratio: f32,
    pub crit_damage_modifier: f32,
    /// [`SkillBake::owner`] of the use's record.
    pub owner: u64,
}

impl Local {
    fn add(&mut self, b: &SkillBake, k: f32, dense: bool) {
        for (o, v) in self.hit.iter_mut().zip(&b.hit) {
            *o += v * k;
        }
        for (o, v) in self.dot.iter_mut().zip(&b.dot) {
            o.0 += v.0 * k;
            o.1 += v.1 * k;
        }
        self.mana_burn_ratio += b.mana_burn_ratio * k;
        self.crit_damage_modifier += b.crit_damage_modifier * k;
        if dense {
            for (o, v) in self.dense.iter_mut().zip(&b.dense) {
                for (o, v) in o.0.iter_mut().zip(v.0) {
                    *o += v * k;
                }
            }
        }
    }
}

impl SkillUse<'_> {
    /// The use's [`Local`]. `tooltip`: the learned modifiers' offense slots are left out of the top record
    /// (`DamageAttributeStore::ProcessText`); their modifiers still count.
    pub(super) fn local(&self, tooltip: bool) -> Local {
        let mut out = Local {
            dense: [SlotVals::default(); OFFENSE_SLOTS],
            hit: [0.0; MOD_TYPES],
            dot: [(0.0, 0.0); MOD_TYPES],
            mana_burn_ratio: 0.0,
            crit_damage_modifier: 0.0,
            owner: 0,
        };
        let (mut cur, mut top) = (Some(self), true);
        while let Some(u) = cur {
            let b = bake_of(u.record, u.level_index);
            if top {
                out.owner = b.owner;
            }
            out.add(&b, u.scale, true);
            for (r, li) in u.mods {
                out.add(&bake_of(r, *li), 1.0, !(top && tooltip));
            }
            (cur, top) = (u.parent, false);
        }
        out
    }
}
