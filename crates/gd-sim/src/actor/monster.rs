//! Monster and pet profiles ([`monster_full`]).
//!
//! What a record and a level alone decide is baked once per (record, level) ([`MonsterBase`]: the bio, the
//! record's and its passive skills' summed fields, conversions and racial bonuses); a rebuild adds the active
//! buffs, the game-balance paks and the worn items on top of a copy, in the engine's summing order, so the floats
//! match an unbaked build.
use super::*;
use crate::paged::Paged;
use gd_formats::arz::Derived;

/// A creature record's skills (`skillName1..N`) with their levels
/// (`skillLevelN`, a number or an equation in `charLevel`), as
/// `SkillManager::LoadSkills` reads them for `Monster::Load`:
/// at most 34 slots, stopping at the first empty name; the
/// level truncated to an integer. A skill at level 0 is loaded but disabled
/// (`Skill::IsSkillEnabled` needs level > 0, checked by
/// `ControllerMonster::ChooseBestSkill` and the passive collectors), so it
/// is left out here: every entry has level ≥ 1.
pub fn monster_skill_levels(rec: &Record, level: i32) -> Vec<(Sym, u32)> {
    let lvl = level as f32;
    crate::skills::loaded_skills(rec)
        .filter_map(|(i, name)| {
            let sl = crate::skills::skill_level_eq(rec, i, lvl) as i32;
            (sl > 0).then(|| (Sym::new(name), sl as u32))
        })
        .collect()
}

/// A monster record at `level` (bio equations + passive skills).
pub fn monster(
    db: &Database,
    rules: &Rules,
    record: Sym,
    level: i32,
    side: Side,
) -> Option<Profile> {
    monster_with(db, rules, record, level, side, &[])
}

/// [`fn@monster`] plus active buff records (a cast buff, a toggled aura's
/// `buffSkillName`) at their level index, added like its passive skills.
pub fn monster_with(
    db: &Database,
    rules: &Rules,
    record: Sym,
    level: i32,
    side: Side,
    buffs: &[(&Record, usize)],
) -> Option<Profile> {
    monster_full(db, rules, record, level, side, false, buffs, &[])
}

/// What a monster record at a level adds before any buff, game-balance pak or worn item.
struct MonsterBase {
    /// The bio store with its equations at the level ([`BioStore::apply_equations`]).
    bio: BioStore,
    /// The bio equation record's parse, for the regen rates ([`crate::stats::BioBake::apply_regen`]).
    regen: Option<Derived<'static, crate::stats::BioBake>>,
    /// The record's own fields, then its enabled passive skills', summed in that order.
    totals: Totals,
    groups: Vec<GlobalGroup>,
    dots: Vec<DotSource>,
    /// The enabled passive skills (name, level index): the profile's skill sources.
    passives: Vec<(Sym, usize)>,
    /// The passives' conversions and racial bonuses.
    conversions: Vec<(CombatType, CombatType, f32)>,
    racial: Vec<crate::racial::RacialBonus>,
    /// `characterRacialProfile`.
    races: Vec<Sym>,
    attack_speed: f32,
    /// `monsterClassification` Boss, Quest or SuperBoss (the boss speed caps and Ascendant pak scope: an unknown
    /// string is Common, `GameEngine::ResolveMonsterClassificationEnum`).
    boss: bool,
}

/// Most mods one process keeps baked bases for (the install is index 0); past it the base is made per call.
const MOUNTS: usize = 16;

/// A record's bases: by mount ([`mount_index`]), by level. A base reads other records (skills, bio equations)
/// that a mod may replace, so each mount has its own write-once cells. `None`: the bio equations do not parse.
type Bases = Paged<Paged<Option<MonsterBase>, 16>, 1>;

/// Levels below 16 × 16 are baked; past them the base is made per call.
static BASES: gd_formats::arz::Side<Bases> = gd_formats::arz::Side::new();

/// The active mod's identity: its name's address (mods are kept once mounted), 0 for the install.
fn mod_id(db: &Database) -> usize {
    db.active_mod().map_or(0, |n| n.as_ptr() as usize)
}

/// The identities of the mods seen, by first use; slot 0 stays free for the install.
static MOUNTED: [anvil_platform::sync::atomic::AtomicUsize; MOUNTS] =
    [const { anvil_platform::sync::atomic::AtomicUsize::new(0) }; MOUNTS];

/// A small index for the active mod: 0 for the install, `MOUNTS` when the table is full.
fn mount_index(db: &Database) -> usize {
    use anvil_platform::sync::atomic::Ordering::Relaxed;
    let id = mod_id(db);
    if id == 0 {
        return 0;
    }
    for (i, slot) in MOUNTED.iter().enumerate().skip(1) {
        // A plain load first: the slot is usually already claimed, and a failed exchange still takes the
        // cache line exclusively, which the parallel rebuilds would bounce between cores.
        let seen = slot.load(Relaxed);
        if seen == id {
            return i;
        }
        if seen == 0 {
            match slot.compare_exchange(0, id, Relaxed, Relaxed) {
                Ok(_) => return i,
                Err(seen) if seen == id => return i,
                Err(_) => {}
            }
        }
    }
    MOUNTS
}

fn baked_of(db: &Database, rec: &Record, level: i32) -> Derived<'static, Option<MonsterBase>> {
    let make = || MonsterBase::new(db, rec, level);
    match BASES
        .get(rec, Bases::default)
        .and_then(|t| t.get(mount_index(db), Paged::default))
        .and_then(|t| t.get(level as usize, make))
    {
        Some(b) => Derived::Cached(b),
        None => Derived::Fresh(make()),
    }
}

impl MonsterBase {
    fn new(db: &Database, rec: &Record, level: i32) -> Option<Self> {
        let mut bio = BioStore::from_record(rec);
        let regen = rec
            .str("characterAttributeEquations")
            .and_then(|p| db.get(p))
            .map(crate::stats::bio_bake);
        if let Some(b) = &regen {
            bio.apply_equations(b, level).ok()?;
        }
        let mut totals = Totals::default();
        let (mut groups, mut dots) = (Vec::new(), Vec::new());
        add_fields(&mut totals, &mut groups, &mut dots, rec, 0);
        let (mut passives, mut conversions, mut racial) = (Vec::new(), Vec::new(), Vec::new());
        for (name, sl) in monster_skill_levels(rec, level) {
            let Some(sk) = db.get_sym(name) else {
                continue;
            };
            if sk.class != "Skill_Passive" {
                continue;
            }
            let li = sl as usize - 1;
            add_fields(&mut totals, &mut groups, &mut dots, sk, li);
            conversions_of_into(sk, li, &mut conversions);
            racial.extend(crate::racial::RacialBonus::from_record(sk, li));
            passives.push((name, li));
        }
        Some(Self {
            bio,
            regen,
            totals,
            groups,
            dots,
            passives,
            conversions,
            racial,
            races: crate::racial::races_of(rec),
            attack_speed: rec.f32("characterAttackSpeed").unwrap_or(1.0),
            boss: matches!(
                rec.str("monsterClassification"),
                Some("Boss" | "Quest" | "SuperBoss")
            ),
        })
    }
}

/// [`monster_with`] plus the items the monster wears (`Character::LoadLoot`
/// equips them, so their attributes count like a player's gear; the main
/// weapon's base damage only). Armor protects its own body region, as for
/// players (set by the `ArmorProtective_*` constructors). A monster's game-balance pass is
/// `Monster::ContributeGameBalance*Attributes`: the monster pak at the balance column, the challenge pak
/// at its ramp column, the challenge area's pak, then the Ascendant paks, or for a monster flagged
/// `inEndlessDungeon` (`in_dungeon`) the dungeon's pak instead; the mutators follow in their own
/// pass (`Monster::ContributeMutator*Attributes`).
#[allow(
    clippy::too_many_arguments,
    reason = "flat spawn parameters, no per-call struct to build"
)]
pub fn monster_full(
    db: &Database,
    rules: &Rules,
    record: Sym,
    level: i32,
    side: Side,
    in_dungeon: bool,
    buffs: &[(&Record, usize)],
    items: &[crate::items::ResolvedItem],
) -> Option<Profile> {
    let rec = db.get_sym(record)?;
    let baked = baked_of(db, rec, level);
    let base = baked.as_ref()?;
    let mut totals = base.totals.clone();
    let mut groups = base.groups.clone();
    let mut dots = base.dots.clone();
    let mut conversions = base.conversions.clone();
    let mut racial = base.racial.clone();
    let mut skills: Vec<(&Record, usize)> = Vec::with_capacity(base.passives.len() + buffs.len());
    skills.extend(
        base.passives
            .iter()
            .filter_map(|&(n, li)| db.get_sym(n).map(|sk| (sk, li))),
    );
    for &(b, li) in buffs {
        add_fields(&mut totals, &mut groups, &mut dots, b, li);
        skills.push((b, li));
        conversions_of_into(b, li, &mut conversions);
        racial.extend(crate::racial::RacialBonus::from_record(b, li));
    }
    // The game-balance records in the engine's order: the pak, the challenge pak, the area's, the Ascendant
    // paks (their sums and the accumulator's pass read the same list).
    let monster = side == Side::Monster;
    let mut balance: Vec<(&Record, usize)> = Vec::with_capacity(8);
    let pak = if monster {
        rules.monster_pak
    } else {
        rules.pet_pak
    };
    balance.extend(pak.and_then(|p| db.get_sym(p)).map(|p| (p, rules.balance)));
    if monster {
        balance.extend(
            rules
                .challenge
                .and_then(|c| db.get_sym(c))
                .map(|c| (c, rules.challenge_index)),
        );
        balance.extend(
            rules
                .area_adjustment
                .and_then(|a| db.get_sym(a))
                .map(|a| (a, rules.balance)),
        );
        // The Ascendant altar monster bonuses (`GameEngine::GetAscendant*Attributes`) or, flagged
        // `inEndlessDungeon`, the dungeon's adjustment pak: the last part of
        // `Monster::ContributeGameBalance*Attributes`, so before the mutators' pass. A pet reads neither
        // (`Pet::ContributeGameBalance*` takes the pet pak alone).
        let paks = if in_dungeon {
            &rules.dungeon_paks
        } else {
            &rules.ascendant_paks
        };
        balance.extend(crate::ascendant::monster_paks(db, paks, base.boss));
    }
    // A pet takes the player mutators (the `Pet` vtable's `ContributeMutator*` are `Player::`'s,
    // folded with `Pet::GetPetMutators` = `Player::GetPlayerMutators`, the `affectsPlayers` ones).
    // `Monster::ContributeMutator*`: column = the monster's level (`list[level - 1]`); the player's and a
    // pet's (`Player::ContributeMutator*`) pass the constant level 1.
    let mutator_col = if monster {
        (level - 1).max(0) as usize
    } else {
        0
    };
    let mutators = if monster {
        &rules.mutators_monster
    } else {
        &rules.mutators_player
    };
    balance.extend(
        mutators
            .iter()
            .filter_map(|&m| db.get_sym(m))
            .map(|m| (m, mutator_col)),
    );
    for &(r, col) in &balance {
        add_fields(&mut totals, &mut groups, &mut dots, r, col);
    }
    let main = items.iter().position(|i| i.sums(db).main_hand);
    let mut regions: RegionArmor = [None; REGION_SLOTS];
    for (n, i) in items.iter().enumerate() {
        let sums = i.sums(db);
        totals
            .plain
            .add(stat!("defensiveProtection"), sums.extra_armor);
        let gated = i.is_weapon;
        for part in [&sums.rest, &sums.flat] {
            for (k, &v) in &part.plain {
                if Some(n) != main
                    && (k == stat!("offensivePierceRatioMin")
                        || (gated
                            && (k == stat!("offensivePhysicalMin")
                                || k == stat!("offensivePhysicalMax"))))
                {
                    continue;
                }
                if let Some(r) = sums.region
                    && k == stat!("defensiveProtection")
                {
                    *regions[r as usize].get_or_insert(0.0) += v;
                    continue;
                }
                totals.plain.add(k, v);
            }
            for &g in &part.gated {
                add_gated(&mut totals.gated, g);
            }
        }
        dots.extend(sums.dots.iter().cloned());
    }
    // The holder's slow resistance, read by its debuffs' negative speed modifiers (`stats` module doc).
    // `Pet::GetDefenseAttributeCap` serves the `Pet` and `PetPlayerScaling` classes alike (same vtable slot).
    let pet = side == Side::Pet && matches!(rec.class, "Pet" | "PetPlayerScaling");
    let slow_cap = if pet {
        rules.caps.player_pet_defense_cap
    } else {
        rules.caps.monster_defense_cap
    }[(rules.balance / 4).min(2)];
    let slow_resistance = crate::stats::slow_resistance(
        totals.plain.val(stat!("defensiveTotalSpeedResistance")),
        slow_cap,
    );
    groups.extend(items.iter().flat_map(|i| i.sums(db).groups.iter().cloned()));
    let acc = {
        let contributions = Contributions {
            skills: &skills,
            game_balance: balance,
            equipment: items.iter().map(|i| i.attrs.as_slice()).collect(),
            slow_resistance,
            ..Default::default()
        };
        accumulate(&base.bio, &rules.rates, &contributions)
    };
    let mut p = finish(
        rules,
        &acc,
        level,
        totals,
        base.attack_speed,
        false,
        main.is_some(),
    );
    p.global_groups = groups;
    p.dot_sources = dots;
    // `CharacterBio::Load` selects both equations from the same source; `CharacterBio::Update`
    // uses them for every character, not just the player.
    if let Some(b) = &base.regen {
        b.apply_regen(&mut p.sheet, &acc);
    } else {
        p.sheet.apply_player_regen(&rules.regen);
    }
    // `Monster::Load`: Boss, Quest and SuperBoss take the boss speed caps.
    let class = if base.boss {
        SpeedClass::Boss
    } else {
        SpeedClass::Monster
    };
    p.set_speeds(rules, &acc, &base.bio.base, class, false);
    p.armor_regions = region_list(&regions);
    // The character's conversion order (`Player::CalculateDamageValues`, `Skill::CollectCombatParameters`):
    // `SkillManager::GetConversionAttributes` (the passives and buffs, which include the pet bonus records),
    // `Character::GetEquipConversionAttributes`, then `ContributeMiscConversionAttributes`.
    p.conversions = conversions;
    for i in items {
        p.conversions.extend(i.sums(db).conversions.iter().copied());
    }
    p.shield = worn_shield(db, items.iter());
    p.race = base.races.clone();
    racial.extend(items.iter().flat_map(|i| i.sums(db).racial.iter().cloned()));
    p.racial = racial;
    p.pet = pet;
    Some(p)
}
