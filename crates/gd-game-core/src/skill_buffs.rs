//! Buff data of a character: the buffs other characters keep on it
//! ([`ReceivedBuffs`]) and its own timed self buffs ([`TimedBuffs`]). Their stats
//! count in the holder's profile rebuild; the systems are `gd_game_actors::skill_buffs`.
//!
//! The landing rule ([`ReceivedBuffs::land`]; `CreateUpdateSkillBuff`,
//! a list of transfers per character searched by buff name):
//! - none of that name: appended, the buff created ([`Landed::New`]);
//! - one equal in every field (`SkillBuffTransfer::Equals`): `SkillBuff::SetTimeToLive`
//!   on the running buff ([`Landed::Refreshed`]);
//! - same caster, other values: the buff made anew (`SkillManager::CreateSkillBuff`
//!   destroys the old one first, [`Landed::Replaced`]);
//! - another caster, equal values but the caster
//!   (`SkillBuffTransfer::EqualsButCaster`): ignored
//!   while the first caster `IsAlive`, else replaced;
//! - another caster, other values: replaced when level + its modifiers'
//!   levels + its devotion level exceed the running one's, else ignored
//!   ([`Landed::Ignored`]).
//!
//! A contagious debuff (`SkillBuff_Contageous`) carries its spread state
//! ([`Contagion`]) and gives its holder a plague immunity to its own record
//! ([`plague_immunity_secs`]) so a spread never re-infects a recent holder.
use crate::prelude::*;
use anvil_platform::borrow::Cow;
use gd_formats::arz::{Record, Side};
use gd_formats::sym::Sym;
use gd_formats::sym::SymMap;
use gd_formats::vfs::Database;
use gd_sim::attributes::CombatType;

/// `SkillBuff_Debuf.attackTimer`.
pub const DEBUFF_TICK_SECS: f32 = 1.0;

#[derive(Clone, PartialEq)]
pub struct ReceivedBuff {
    /// `buffSkillName`: stats, icon, `hideFromUI`.
    pub buff: Sym,
    pub skill: Sym,
    pub level_index: usize,
    pub from: Entity,
    pub mods: Mods,
    /// The transfer's `devotionLevel` (0 but for a celestial power).
    pub devotion: u32,
    pub left: f32,
    pub total: f32,
    pub tick: Option<f32>,
    /// A trap / freeze debuff's hold: its type and next refresh (s).
    pub hold: Option<(CombatType, f32)>,
    pub contagion: Option<Contagion>,
    /// Seconds to the buff's next own bonus (`SkillBuff.bonusTimer`: 0 when created, then 1 s).
    pub heal: f32,
    /// The buff record's `autoCastSkill` and `autoCastController` (both set and the controller record present),
    /// resolved when the buff is made: the proc the holder gets while it runs (`gd_game_actors::autocast`).
    pub autocast: Option<(Sym, Sym)>,
}

/// `spreadTimer`, `spreadBudget`, `SkillBuff.spreading`.
#[derive(Clone, Copy, PartialEq)]
pub struct Contagion {
    pub next: f32,
    /// `contagionMaxSpread` at creation.
    pub left: i32,
    /// Cleared once `left` reaches 0 in a spread.
    pub spreading: bool,
}

impl Contagion {
    fn install(rec: &Record, level_index: usize) -> Self {
        let p = contagion_profile(rec, level_index);
        Self {
            next: p.interval,
            left: p.max_spread,
            spreading: true,
        }
    }
}

/// `SkillProfile::GetContagion*`: the level's entry, the last one past the end, defaults without values.
#[derive(Clone, Copy, PartialEq)]
pub struct ContagionProfile {
    /// `contagionInterval` (s, whole ms; default 1).
    pub interval: f32,
    /// `contagionRadius` (default 2).
    pub radius: f32,
    /// `contagionLimit`: infections per spread (default 1).
    pub limit: i32,
    /// `contagionMaxSpread`: infections in all (default 1).
    pub max_spread: i32,
}

pub fn contagion_profile(rec: &Record, level_index: usize) -> ContagionProfile {
    let v = |k: &str| gd_sim::stats::level_value(rec, k, level_index);
    ContagionProfile {
        interval: v("contagionInterval").map_or(1.0, |s| (s * 1000.0) as i32 as f32 / 1000.0),
        radius: v("contagionRadius").unwrap_or(2.0),
        limit: v("contagionLimit").map_or(1, |n| n as i32),
        max_spread: v("contagionMaxSpread").map_or(1, |n| n as i32),
    }
}

/// `SkillBuff_Contageous::Install`: (int)(total ms × 1.5 + 4000) ms.
pub fn plague_immunity_secs(total: f32) -> f32 {
    ((total * 1000.0).round() * 1.5 + 4000.0) as i32 as f32 / 1000.0
}

/// A buff's modifier list: interned for the process, so holders, ticks and emissions share it by copy.
pub type Mods = &'static [(Sym, usize)];

static MODS: anvil_platform::sync::Mutex<anvil_platform::collections::HashSet<Mods>> =
    anvil_platform::sync::Mutex::new(anvil_platform::collections::HashSet::with_hasher(
        anvil_platform::hash::FixedState,
    ));

/// The process-wide copy of `mods` (leaked once per distinct list).
pub fn intern_mods(mods: &[(Sym, usize)]) -> Mods {
    if mods.is_empty() {
        return &[];
    }
    let mut set = MODS.lock();
    if let Some(&m) = set.get(mods) {
        return m;
    }
    let m: Mods = mods.to_vec().leak();
    set.insert(m);
    m
}

impl ReceivedBuff {
    pub fn new(
        db: &Database,
        buff: Sym,
        skill: Sym,
        level_index: usize,
        from: Entity,
        mods: Mods,
        total: f32,
    ) -> Self {
        let rec = db.get_sym(buff);
        let tick = rec.is_some_and(attacks).then_some(0.0);
        let hold = rec.and_then(holds).map(|t| (t, 0.0));
        let contagion = rec
            .filter(|r| r.class == CONTAGEOUS)
            .map(|r| Contagion::install(r, level_index));
        let autocast = rec.and_then(|r| {
            let skill = r.str("autoCastSkill").filter(|s| !s.is_empty())?;
            let ctl = r.str("autoCastController").filter(|s| !s.is_empty())?;
            db.get(ctl)?;
            Some((Sym::new(skill), Sym::new(ctl)))
        });
        Self {
            buff,
            skill,
            level_index,
            from,
            mods,
            devotion: 0,
            left: total,
            total,
            tick,
            hold,
            contagion,
            heal: 0.0,
            autocast,
        }
    }

    pub fn strength(&self) -> usize {
        Self::strength_of(self.level_index, self.mods, self.devotion)
    }

    /// What `CreateUpdateSkillBuff` compares: level + its modifiers' levels + the devotion level.
    pub fn strength_of(level_index: usize, mods: &[(Sym, usize)], devotion: u32) -> usize {
        level_index + 1 + mods.iter().map(|m| m.1 + 1).sum::<usize>() + devotion as usize
    }

    /// Whether `self` would replace a running buff of the same name at `strength` (another caster's, other values).
    pub fn outranks(&self, strength: usize) -> bool {
        self.strength() > strength
    }

    fn same_values(&self, o: &ReceivedBuff) -> bool {
        self.level_index == o.level_index
            && self.devotion == o.devotion
            && self.mods == o.mods
            && self.total == o.total
            && self.skill == o.skill
    }
}

/// A debuff record whose `Update` attacks its holder (a `SkillBuff_DebufRadius`: the caster's foes around
/// it; a [`DEBUF_PROJECTILE`]: launches its projectile from the holder).
pub fn attacks(rec: &Record) -> bool {
    matches!(
        rec.class,
        "SkillBuff_Debuf"
            | "SkillBuff_DebufTrap"
            | "SkillBuff_DebufFreeze"
            | "SkillBuff_DebufRadius"
            | CONTAGEOUS
            | DEBUF_PROJECTILE
    )
}

pub const DEBUF_PROJECTILE: &str = "SkillBuff_DebufProjectile";

pub const DISPEL_MAGIC: &str = "SkillBuff_DispelMagic";

pub const CONTAGEOUS: &str = "SkillBuff_Contageous";

pub fn holds(rec: &Record) -> Option<CombatType> {
    match rec.class {
        "SkillBuff_DebufTrap" => Some(CombatType::Trap),
        "SkillBuff_DebufFreeze" => Some(CombatType::Freeze),
        _ => None,
    }
}

/// `SkillBuff_DebufTrap.holdTimer` / `.maxHold`.
pub const HOLD_EVERY_SECS: f32 = 0.1;
pub const HOLD_SECS: f32 = 0.25;

/// A `SkillBuff_Debuf*` record (`SkillBuff_Contageous` too: its constructor runs `SkillBuff_Debuf`'s).
pub fn is_debuff(rec: &Record) -> bool {
    is_debuff_class(rec.class)
}

/// [`ReceivedBuffs::stat_records`]'s copy of `r`: without `characterManaLimitReserve…`, as a debuff (`debuff`) also
/// without `offensive*` and with [`gd_sim::stats::DEBUFF_MARK`]. Made on first use per (record, debuff) and slotted
/// ([`Record::derive`]); a record without a slot has its copy made for the call.
fn stripped(r: &Record, debuff: bool) -> Cow<'static, Record> {
    static BUFF: Side<Record> = Side::new();
    static DEBUFF: Side<Record> = Side::new();
    let make = || {
        let mut fields: Vec<_> = r
            .fields()
            .iter()
            .filter(|(k, _)| {
                !k.starts_with("characterManaLimitReserve")
                    && !(debuff && k.starts_with("offensive"))
            })
            .cloned()
            .collect();
        if debuff {
            fields.push((
                gd_sim::stats::DEBUFF_MARK,
                gd_formats::arz::RawValue::Bool(true).into(),
            ));
        }
        r.derive(fields)
    };
    let side = if debuff { &DEBUFF } else { &BUFF };
    match side.get(r, make) {
        Some(s) => Cow::Borrowed(s),
        None => Cow::Owned(make()),
    }
}

/// A buff record a curse wrapper lands through `Character::DebufTarget` rather than hitting: the debuffs and
/// `SkillBuff_DispelMagic`.
pub fn lands_as_debuff(rec: &Record) -> bool {
    is_debuff(rec) || rec.class == DISPEL_MAGIC
}

pub fn is_debuff_class(class: &str) -> bool {
    class.starts_with("SkillBuff_Debuf") || class == CONTAGEOUS
}

/// The timed self buffs of one character (player, monster or pet): (skill record, level index, seconds left),
/// with the learned modifiers applied with each buff and each running buff's full duration (a refresh never
/// takes the time left past it). A shapeshift form is an entry with no end (`f32::INFINITY`): it leaves with
/// the form, not by expiry, dispel or death.
#[derive(Clone, Default)]
pub struct TimedBuffs {
    pub list: Vec<(Sym, usize, f32)>,
    /// Buff → its learned modifiers (record, level index); empty for monsters and pets.
    pub mods: SymMap<Mods>,
    /// Shared buff record → secondary wrapper that applied this instance, when distinct.
    owners: SymMap<Sym>,
    /// Buff → its full duration (s).
    full: SymMap<f32>,
}
anvil_ecs::components!(TimedBuffs);

impl TimedBuffs {
    pub fn add(&mut self, skill: Sym, li: usize, secs: f32) {
        self.add_from(skill, li, secs, None);
    }

    /// Add or replace one buff instance, retaining the secondary that applied its shared record.
    pub fn add_from(&mut self, skill: Sym, li: usize, secs: f32, owner: Option<Sym>) {
        if let Some(i) = self.list.iter().position(|b| b.0 == skill) {
            let (old, ..) = self.list.remove(i);
            self.mods.remove(&old);
            self.full.remove(&old);
            self.owners.remove(&old);
        }
        self.list.push((skill, li, secs));
        self.full.insert(skill, secs);
        if let Some(owner) = owner {
            self.owners.insert(skill, owner);
        }
    }

    pub fn running(&self, skill: Sym) -> bool {
        self.list.iter().any(|b| b.0 == skill)
    }

    pub fn full(&self, skill: Sym) -> Option<f32> {
        self.full
            .get(&skill)
            .copied()
            .filter(|_| self.running(skill))
    }

    /// Runs the list down by `dt`, except the entries `held` names (a life monitor waiting for life); the
    /// expired names return. A form entry (`f32::INFINITY`) never expires.
    pub fn tick(&mut self, dt: f32, held: impl Fn(Sym) -> bool) -> Vec<Sym> {
        for b in self.list.iter_mut().filter(|b| !held(b.0)) {
            b.2 -= dt;
        }
        let gone: Vec<Sym> = self
            .list
            .iter()
            .filter(|b| b.2 <= 0.0)
            .map(|b| b.0)
            .collect();
        if !gone.is_empty() {
            self.list.retain(|b| b.2 > 0.0);
            for g in &gone {
                self.mods.remove(g);
                self.full.remove(g);
                self.owners.remove(g);
            }
        }
        gone
    }

    pub fn stop_timed(&mut self) -> Vec<Sym> {
        for b in self.list.iter_mut().filter(|b| b.2.is_finite()) {
            b.2 = 0.0;
        }
        self.tick(0.0, |_| false)
    }

    pub fn stop_where(&mut self, pick: impl Fn(Sym) -> bool) -> Vec<Sym> {
        let gone: Vec<Sym> = self
            .list
            .iter()
            .filter(|b| pick(b.0))
            .map(|b| b.0)
            .collect();
        self.list.retain(|b| !pick(b.0));
        for g in &gone {
            self.mods.remove(g);
            self.full.remove(g);
            self.owners.remove(g);
        }
        gone
    }

    /// Each entry's profile record (a wrapper's `buffSkillName`, else the entry itself) and its learned
    /// modifiers', at their levels. An entry whose buff name is in `replaced` (another caster's stronger buff of
    /// that name holds the player) gives nothing.
    pub fn stat_records<'a>(&self, db: &'a Database, replaced: &[Sym]) -> Vec<(&'a Record, usize)> {
        let mut out = Vec::new();
        self.each_stat_record(db, replaced, |r, li, _, _| out.push((r, li)));
        out
    }

    /// [`Self::stat_records`] one by one, with the applying secondary when recorded (otherwise the entry), and
    /// whether this is the entry's own profile record rather than a modifier.
    pub fn each_stat_record<'a>(
        &self,
        db: &'a Database,
        replaced: &[Sym],
        mut f: impl FnMut(&'a Record, usize, Sym, bool),
    ) {
        for &(s, li, _) in &self.list {
            let Some(r) = db.get_sym(s) else {
                continue;
            };
            let buff = gd_sim::skills::profile_name(r);
            if replaced
                .iter()
                .any(|x| *x == s || buff.is_some_and(|b| x.as_str() == b))
            {
                continue;
            }
            let owner = self.owners.get(&s).copied().unwrap_or(s);
            match buff.and_then(|b| db.get(b)) {
                Some(p) => f(p, li, owner, true),
                None => f(r, li, owner, true),
            }
            if let Some(mods) = self.mods.get(&s) {
                for (m, ml) in mods.iter() {
                    if let Some(r) = db.get_sym(*m) {
                        f(r, *ml, owner, false);
                    }
                }
            }
        }
    }
}

/// Newest first.
#[derive(Default, Clone)]
pub struct ReceivedBuffs {
    pub list: Vec<ReceivedBuff>,
    /// `Character::SetImmuneToPlagueTime`: contagious buff records not caught by spread for the seconds left.
    pub immune: Vec<(Sym, f32)>,
    /// Player self auras displaced by another caster, awaiting their next successful pulse.
    pub suppressed_self_auras: Vec<Sym>,
    pub changed: bool,
}
anvil_ecs::components!(ReceivedBuffs);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Landed {
    New,
    Replaced,
    Refreshed,
    Ignored,
}

impl Landed {
    pub fn created(self) -> bool {
        matches!(self, Landed::New | Landed::Replaced)
    }
}

impl ReceivedBuffs {
    /// Each buff at its level, then its modifiers, without their energy reserve (`characterManaLimitReserve…`:
    /// the reserve is the toggle's penalty on the caster), a debuff's also without its `offensive*` fields and
    /// marked [`gd_sim::stats::DEBUFF_MARK`] (`SkillBuff_Debuf::CollectPassiveCharAttributes` flags the accumulator
    /// for the record and its modifiers: the holder's slow resistance scales their negative speed modifiers).
    /// Each stripped copy is made once per (record, debuff) ([`stripped`]).
    pub fn stat_records(&self, db: &Database) -> Vec<(Cow<'static, Record>, usize)> {
        let mut out = Vec::new();
        for b in &self.list {
            let Some(r) = db.get_sym(b.buff) else {
                continue;
            };
            let debuff = is_debuff(r);
            out.push((stripped(r, debuff), b.level_index));
            out.extend(
                b.mods
                    .iter()
                    .filter_map(|(m, li)| db.get_sym(*m).map(|r| (stripped(r, debuff), *li))),
            );
        }
        out
    }

    pub fn has(&self, buff: Sym) -> bool {
        self.list.iter().any(|b| b.buff == buff)
    }

    pub fn is_immune(&self, buff: Sym) -> bool {
        self.immune.iter().any(|i| i.0 == buff && i.1 > 0.0)
    }

    pub fn set_immune(&mut self, buff: Sym, secs: f32) {
        match self.immune.iter_mut().find(|i| i.0 == buff) {
            Some(i) => i.1 = secs,
            None => self.immune.push((buff, secs)),
        }
    }

    /// `CreateUpdateSkillBuff`. `alive`: whether a caster is still alive.
    pub fn land(&mut self, b: ReceivedBuff, alive: impl Fn(Entity) -> bool) -> Landed {
        let Some(i) = self.list.iter().position(|x| x.buff == b.buff) else {
            self.list.insert(0, b);
            self.changed = true;
            return Landed::New;
        };
        let old = &mut self.list[i];
        let replace = if old.from == b.from {
            if old.same_values(&b) {
                old.left = b.total;
                return Landed::Refreshed;
            }
            true
        } else if old.same_values(&b) {
            !alive(old.from)
        } else {
            b.strength() > old.strength()
        };
        if !replace {
            return Landed::Ignored;
        }
        self.list.remove(i);
        self.list.insert(0, b);
        self.changed = true;
        Landed::Replaced
    }

    pub fn take_changed(&mut self) -> bool {
        core::mem::take(&mut self.changed)
    }
}
