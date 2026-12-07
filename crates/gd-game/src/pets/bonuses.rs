//! The owner's pet bonuses (`GameEngine::SetPetBonus`) and what reaches a pet's profile from them.
//!
//! Where an item's `petBonusName` is read ([`pet_bonus_sources`]): `ItemEquipment::InitializeItem` reads the base, prefix
//! and suffix records (`ItemEquipment::CreateItemPetBonus`), `ItemArtifact::Load` the relic slot item's own record,
//! `ItemRelic::Load` a component's (installed by `ItemRelic::InstallOnCharacter`), `ItemEnchantment::Load` the
//! augment's, `ItemEquipment::AddAscendantBonus` the ascendant affix's. Nothing reads a modifier's. A completion bonus
//! is read only by `ItemArtifact::InitializeItem`, for the relic slot item's own bonus (the stock `completionrelics`
//! records set none); the one a component completes on worn gear (`relic_bonus`) `ItemEquipment::AddRelic` only stores,
//! so the three stock `lootaffixes/completion/b3{7,8,9}_*` records' `petBonusName` never installs. `ItemArtifact::
//! InitializeItem` reads no prefix or suffix. The bonuses read by `ItemEquipment::InitializeItem` and `ItemArtifact::
//! InitializeItem` are loaded with the item's seed and a jitter ([`gd_sim::items::pet_bonus`]: 20 % for the base record,
//! the affix's or completion bonus's `lootRandomizerJitter` for those); the others (`PetBonus::Load` with seed 0, jitter
//! 0) are not jittered.
//!
//! Damage over time of several bonuses ([`split_dot_slots`]): every bonus contributes its attributes with the same
//! owner id, the main player's (`GameEngine::ContributePetBonusOffensiveDamageAttributes`), and the defender keeps a
//! damage over time under (owner, the attribute's id in its store) (`DamageAttributeDur::AddDamageToAccumulator`,
//! `DurationDamageManager::AddDamage`), so bonuses with their poison or bleeding as the store's first attribute
//! share one slot: the larger wins, they do not add. Flat damage, modifiers and the other attributes of the bonuses
//! simply add: each bonus contributes its own entries to the pet's accumulator.

use super::*;

pub fn pet_bonuses(
    data: &gd_game_core::data::GameData,
    loadout: &Loadout,
) -> Vec<(gd_formats::arz::Record, usize)> {
    pet_bonuses_with(data, loadout, None)
}

/// `owner_buffs`: buffs other sources keep on the owner (a Crucible power-up's).
pub fn pet_bonuses_with(
    data: &gd_game_core::data::GameData,
    loadout: &Loadout,
    owner_buffs: Option<&gd_game_core::skill_buffs::ReceivedBuffs>,
) -> Vec<(gd_formats::arz::Record, usize)> {
    pet_bonus_sources(data, loadout, owner_buffs)
        .into_iter()
        .map(|(_, b, li)| (b, li))
        .collect()
}
/// Pet bonuses shown for one pet, filtered by its class and pet types.
pub fn pet_sheet_bonuses(
    data: &gd_game_core::data::GameData,
    loadout: &Loadout,
    owner_buffs: Option<&gd_game_core::skill_buffs::ReceivedBuffs>,
    pet: &gd_formats::arz::Record,
) -> Vec<(gd_formats::arz::Record, usize)> {
    if pet.class != "Pet" {
        return Vec::new();
    }
    let types: Vec<String> = pet.strs_iter("petTypeNames").map(str::to_string).collect();
    pet_bonus_sources(data, loadout, owner_buffs)
        .into_iter()
        .filter(|(_, b, _)| bonus_applies(b, &types))
        .map(|(_, b, li)| (b, li))
        .collect()
}

/// With each bonus's skill or buff record (`None`: an item's, installed with skill id 0).
pub(super) fn pet_bonus_sources(
    data: &gd_game_core::data::GameData,
    loadout: &Loadout,
    owner_buffs: Option<&gd_game_core::skill_buffs::ReceivedBuffs>,
) -> Vec<(Option<Sym>, gd_formats::arz::Record, usize)> {
    let db = &data.db;
    let mut out = Vec::new();
    // Learned skills with their bonus installed (`Skill::InstallPetBonus`): a `Skill_Passive` always, a
    // toggle while on (`Skill.active`), modifiers with their skill; at `GetCurrentLevel`. Duration buffs:
    // from the running buffs below.
    let trees = data.skill_trees();
    let eff = loadout.effective_skills(db, &trees);
    let base_of = |name: Sym| trees.parent(name, false);
    let installs = |name: Sym| -> bool {
        let Some(r) = db.get(name.as_str()) else {
            return false;
        };
        match r.class.as_str() {
            "Skill_BuffSelfToggled" => loadout.skill_active(db, name),
            "Skill_BuffSelfDuration" => false,
            _ => true,
        }
    };
    for &(name, _) in &loadout.skills.skills {
        let level = eff.effective_level(db, name);
        if level == 0 {
            continue;
        }
        let on = match base_of(name) {
            Some(base) => installs(base) && eff.effective_level(db, base) > 0,
            None => installs(name),
        };
        if !on {
            continue;
        }
        if let Some(b) = db.get_owned(name.as_str()).and_then(|r| {
            r.str("petBonusName")
                .filter(|s| !s.is_empty())
                .and_then(|p| db.get_owned(p))
        }) {
            out.push((Some(name), b, level as usize - 1));
        }
    }
    // The worn items' granted skills the book has not learned (item toggles and passives: the engine's item skills
    // sit in the same skill manager) install theirs the same way, at the granted level.
    let mut granted: Vec<Sym> = Vec::new();
    for g in &eff.item_grants {
        let name = g.skill;
        if loadout.skills.level(name) > 0 || granted.contains(&name) {
            continue;
        }
        granted.push(name);
        let level = loadout.skill_level(db, &eff, name);
        if level == 0 || !installs(name) {
            continue;
        }
        if let Some(b) = db.get(name.as_str()).and_then(|r| {
            r.str("petBonusName")
                .filter(|s| !s.is_empty())
                .and_then(|p| db.get_owned(p))
        }) {
            out.push((Some(name), b, level as usize - 1));
        }
    }
    // Running buffs: a `Skill_BuffSelfDuration` (`InitializeBuff`) or a buff record on a character
    // (`SkillBuff::Install` / `UnInstall`) installs its `petBonusName` while it runs, into the owner's
    // list (`GameEngine::SetPetBonus`) which every pet reads live; a pet's death removes nothing. Switched-on
    // radius toggles put their buff on the caster too (PORT: kept off the player's buff list).
    let buff_class = |r: &gd_formats::arz::Record| {
        r.class.ends_with("BuffSelfDuration") || r.class.starts_with("SkillBuff")
    };
    let mut running: Vec<(Sym, usize)> = loadout
        .buffs
        .stat_records(db, &[])
        .into_iter()
        .filter(|(r, _)| {
            buff_class(r)
                || (r.class == "Skill_Modifier"
                    && base_of(Sym::new(&r.name))
                        .and_then(|b| db.get(b.as_str()))
                        .is_some_and(buff_class))
        })
        .map(|(r, li)| (Sym::new(&r.name), li))
        .collect();
    // A buff another character keeps on the owner installs its `petBonusName` for the owner too.
    running.extend(
        owner_buffs
            .into_iter()
            .flat_map(|a| &a.list)
            .map(|b| (b.buff, b.level_index)),
    );
    for &(name, l) in &loadout.skills.skills {
        if l == 0
            || !db
                .get(name.as_str())
                .is_some_and(|r| r.class == "Skill_BuffRadiusToggled")
            || !loadout.skill_active(db, name)
        {
            continue;
        }
        let li = loadout.skill_level(db, &eff, name).max(1) as usize - 1;
        if let Some(e) = crate::auras::emission(db, name, li, Vec::new(), true).filter(|e| !e.debuf)
        {
            running.push((e.buff, li));
        }
    }
    for (name, li) in running {
        if let Some(b) = db.get_owned(name.as_str()).and_then(|r| {
            r.str("petBonusName")
                .filter(|s| !s.is_empty())
                .and_then(|p| db.get_owned(p))
        }) {
            out.push((Some(name), b, li));
        }
    }
    // The records an item's `petBonusName` is read from: `ItemEquipment::InitializeItem` (base, prefix, suffix:
    // `CreateItemPetBonus`), `ItemArtifact::Load` (its own record, the relic slot item), `ItemRelic::Load`
    // (a component, installed by `ItemRelic::InstallOnCharacter`), `ItemEnchantment::Load` (the augment) and
    // `ItemEquipment::AddAscendantBonus` (the ascendant affix). A completion bonus is read only by
    // `ItemArtifact::InitializeItem`; the one a component completes on worn gear (`relic_bonus`, the stock
    // `lootaffixes/completion` records) is only stored by `ItemEquipment::AddRelic`. Nothing reads a modifier's.
    for it in &loadout.items {
        let class = db.get(&it.base_name).map(|r| r.class.as_str());
        let artifact = class == Some("ItemArtifact");
        let equipment = class.is_some_and(gd_sim::items::resolve::is_equipment_class);
        let affix_jitter = |name: &str| {
            db.get(name)
                .and_then(|r| r.f32("lootRandomizerJitter"))
                .unwrap_or(0.0)
        };
        for (rec, read, jitter) in [
            (
                &it.base_name,
                true,
                if equipment || artifact {
                    gd_sim::items::resolve::STORE_JITTER
                } else {
                    0.0
                },
            ),
            (&it.prefix_name, !artifact, affix_jitter(&it.prefix_name)),
            (&it.suffix_name, !artifact, affix_jitter(&it.suffix_name)),
            (&it.relic_name, true, 0.0),
            (&it.relic_bonus, artifact, affix_jitter(&it.relic_bonus)),
            (&it.augment_name, true, 0.0),
            (&it.ascendant_name, true, 0.0),
        ] {
            if !read {
                continue;
            }
            if let Some(b) = db.get_owned(rec).and_then(|r| {
                r.str("petBonusName")
                    .filter(|s| !s.is_empty())
                    .and_then(|p| db.get_owned(p))
            }) {
                out.push((
                    None,
                    gd_sim::items::pet_bonus::jittered(b, it.seed, jitter),
                    0,
                ));
            }
        }
    }
    // `ItemSet::PetBonusInstall`: the set's `petBonusName` (level 0) with n pieces worn when
    // `petBonusLevel[n - 1]` (clamped to the last) is non-zero, or always when that list is empty.
    let mut worn: anvil_platform::collections::HashMap<String, usize> =
        anvil_platform::collections::HashMap::default();
    for it in &loadout.items {
        if let Some(set) = db.get(&it.base_name).and_then(|r| {
            r.str("itemSetName")
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase)
        }) {
            *worn.entry(set).or_default() += 1;
        }
    }
    for (set, n) in worn {
        let Some(sr) = db.get(&set) else { continue };
        let Some(b) = sr
            .str("petBonusName")
            .filter(|s| !s.is_empty())
            .and_then(|p| db.get_owned(p))
        else {
            continue;
        };
        let level = sr
            .f32s_iter("petBonusLevel")
            .nth(n - 1)
            .or_else(|| sr.f32s_iter("petBonusLevel").last());
        if level.is_none_or(|v| v != 0.0) {
            out.push((None, b, 0));
        }
    }
    out
}

pub(super) fn bonus_applies(bonus: &gd_formats::arz::Record, pet_types: &[String]) -> bool {
    gd_sim::skills::pet_bonus_applies(bonus, pet_types)
}

/// The owner's pet bonuses that reach `pet`'s own profile (`Pet::ContributeMisc*` →
/// `GameEngine::ContributePetBonus*`): those sharing a `petTypeNames` name with it. A `PetPlayerScaling` pet gets
/// none: its `ContributeMisc*` overrides go straight to `Character`'s, skipping the pet layer (it attacks with the
/// player's own stats, [`Pet::player_scaling`]).
///
/// Each bonus's damage over time is keyed apart from the rest ([`split_dot_slots`]).
pub(super) fn bonuses_for(
    all: &[(gd_formats::arz::Record, usize)],
    pet: &gd_formats::arz::Record,
) -> Vec<(gd_formats::arz::Record, usize)> {
    if pet.class == "PetPlayerScaling" {
        return Vec::new();
    }
    let types: Vec<String> = pet
        .strs_iter("petTypeNames")
        .map(|s| s.to_string())
        .collect();
    let mut out = Vec::with_capacity(all.len());
    for (b, li) in all.iter().filter(|(b, _)| bonus_applies(b, &types)) {
        split_dot_slots(b, *li, &mut out);
    }
    out
}

/// Whether the field's list makes an attribute: `DamageAttributeAbs::LoadFromTable` / `DamageAttributeDur::
/// LoadFromTable` drop a list that is one 0 and build nothing from an empty one.
fn field_loads(rec: &gd_formats::arz::Record, field: Option<&str>) -> bool {
    let Some(field) = field else { return false };
    let mut it = rec.f32s_iter(field);
    it.next().is_some_and(|v| v != 0.0 || it.next().is_some())
}

/// Whether `DamageAttributeStore_Skill::Load` builds the attribute of `d` from `rec`: its (minimum) value list,
/// and for a damage over time its duration list too.
fn attribute_loads(rec: &gd_formats::arz::Record, d: &gd_sim::attributes::FieldDef) -> bool {
    use gd_sim::attributes::AttrFamily;
    match d.family {
        AttrFamily::OffenseModifier => field_loads(rec, d.modifier),
        AttrFamily::OffenseDuration => field_loads(rec, d.min) && field_loads(rec, d.duration_min),
        _ => field_loads(rec, d.min),
    }
}

/// Pushes `bonus` for a pet's profile with its damage over time keyed as the engine does. A bonus's attributes
/// contribute with the same owner id, the main player's (`GameEngine::ContributePetBonusOffensiveDamageAttributes`
/// passes `GameEngine::GetPlayerId`, whoever the pet or the bonus is), and the attribute's id in its own store
/// (`DamageAttributeStore::GetAttributeId`: the store's counter, one more for each attribute built, in
/// [`gd_sim::attributes::DAMAGE_LOAD_ORDER`] without its item-only `…Base` classes). `DurationDamageManager::AddDamage`
/// keeps a defender's damage over time by type under that (owner, id) pair, the larger of two entries of one pair and
/// the sum of different pairs. So two bonuses' damage over time of one type stack only when their attributes got
/// different ids: with one attribute each, as the stock bleeding and poison bonuses have, they never do.
///
/// Each damage over time of the bonus becomes a record of its own carrying its id
/// ([`gd_sim::actor::DOT_SLOT_FIELD`]); the rest stays in the bonus's record.
fn split_dot_slots(
    bonus: &gd_formats::arz::Record,
    level_index: usize,
    out: &mut Vec<(gd_formats::arz::Record, usize)>,
) {
    use gd_sim::attributes::{AttrFamily, DAMAGE_LOAD_ORDER, class_def};
    let mut slots: Vec<(usize, &gd_sim::attributes::FieldDef)> = Vec::new();
    let mut id = 0;
    for class in DAMAGE_LOAD_ORDER {
        // The skill store's first attribute is the skill's physical damage, not an item's base physical damage.
        let class = match class {
            "DamageAttribute_BasePhysical" => "DamageAttribute_Physical",
            c if c.starts_with("DamageAttributeAbsBase_") => continue,
            c => c,
        };
        let Some(d) = class_def(class) else { continue };
        if attribute_loads(bonus, d) {
            id += 1;
            if d.family == AttrFamily::OffenseDuration
                && d.combat_type().is_some_and(gd_sim::actor::is_dot_damage)
            {
                slots.push((id, d));
            }
        }
    }
    if slots.is_empty() {
        out.push((bonus.clone(), level_index));
        return;
    }
    let fields = |d: &gd_sim::attributes::FieldDef| {
        [d.min, d.max, d.chance, d.duration_min, d.duration_max]
            .into_iter()
            .flatten()
    };
    let mut rest = bonus.clone();
    Arc::make_mut(&mut rest.fields).retain(|(k, _)| {
        !slots
            .iter()
            .any(|(_, d)| fields(d).any(|f| k.eq_ignore_ascii_case(f)))
    });
    out.push((rest, level_index));
    for (id, d) in slots {
        let mut dot = bonus.clone();
        let fields_of = Arc::make_mut(&mut dot.fields);
        fields_of.retain(|(k, _)| fields(d).any(|f| k.eq_ignore_ascii_case(f)));
        fields_of.push((
            gd_sim::actor::DOT_SLOT_FIELD.into(),
            vec![gd_formats::arz::RawValue::Float(id as f32)],
        ));
        out.push((dot, level_index));
    }
}

/// The pet bonus character effects a pet wears: (source skill or buff record, its `charFxPakPetNames`
/// pak), in bonus order. Kept by [`sync_pet_bonus_fx`].
#[derive(Component, Default, Debug, PartialEq)]
pub struct PetBonusFx(pub Vec<(Sym, String)>);

/// The engine keys a pet bonus effect by the source skill's object id, apart from the pet's own buffs.
pub fn pet_bonus_fx_key(source: Sym) -> Sym {
    Sym::new(&format!("petbonus:{source}"))
}

/// Every skill-installed bonus that reaches the pet with a `charFxPakPetNames` entry at its level.
pub(super) fn bonus_fx(
    bonuses: &[(Option<Sym>, gd_formats::arz::Record, usize)],
    pet_types: &[String],
) -> Vec<(Sym, String)> {
    let mut out: Vec<(Sym, String)> = Vec::new();
    for (src, b, li) in bonuses {
        let Some(src) = *src else { continue };
        if !bonus_applies(b, pet_types) {
            continue;
        }
        if let Some(pak) = gd_game_core::skill_fx::level_str(b, "charFxPakPetNames", *li)
            && !out.iter().any(|(s, _)| *s == src)
        {
            out.push((src, pak));
        }
    }
    out
}

/// Re-read when the owner's loadout changes and for a new pet (`Player::PostPetSpawn`); a dead pet wears
/// none.
pub(super) fn sync_pet_bonus_fx(
    mut commands: Commands,
    data: Res<GameData>,
    owners: Query<(Entity, Ref<Loadout>)>,
    mut pets: Query<(Entity, &Pet, Option<&mut PetBonusFx>, Has<Dead>)>,
    fx: Query<(Entity, &gd_game_core::visuals::BuffFx)>,
) {
    for (owner, loadout) in &owners {
        let mut sources = None;
        for (e, pet, have, dead) in pets.iter_mut().filter(|(_, p, ..)| p.owner == owner) {
            if !loadout.is_changed() && have.as_ref().is_some_and(|h| !dead || h.0.is_empty()) {
                continue;
            }
            let want = if dead {
                Vec::new()
            } else {
                let sources =
                    sources.get_or_insert_with(|| pet_bonus_sources(&data, &loadout, None));
                let types: Vec<String> = data
                    .db
                    .get(&pet.record)
                    .map(|r| r.strs_iter("petTypeNames").map(|s| s.to_string()).collect())
                    .unwrap_or_default();
                bonus_fx(sources, &types)
            };
            let old = have.as_ref().map(|h| h.0.clone()).unwrap_or_default();
            if have.is_some() && old == want {
                continue;
            }
            let dropped: Vec<Sym> = old
                .iter()
                .filter(|w| !want.contains(w))
                .map(|&(s, _)| pet_bonus_fx_key(s))
                .collect();
            for (f, b) in &fx {
                if b.owner == e && dropped.contains(&b.skill) {
                    commands.entity(f).try_despawn();
                }
            }
            for (src, pak) in want.iter().filter(|w| !old.contains(w)) {
                debug!("{e}: pet bonus effect {pak} ({src})");
                crate::casting::attach_buff_fx(
                    &mut commands,
                    &data,
                    pak,
                    e,
                    pet_bonus_fx_key(*src),
                    false,
                );
            }
            match have {
                Some(mut h) => h.0 = want,
                None => {
                    commands.entity(e).try_put(PetBonusFx(want));
                }
            }
        }
    }
}
