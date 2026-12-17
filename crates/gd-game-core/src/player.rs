//! The player character's build and the values derived from it.
//!
//! Raw state: [`Loadout`] (worn gear, bio attributes, spent points, learned skills, active buffs) and
//! [`PlayerProgress`](crate::progress::PlayerProgress) (level, experience, unspent points, gold). Derived state,
//! each computed by one system and read by everyone else:
//! - [`Loadout::item_granted`]: each skill the worn items and sets grant, once, with its level, derived by
//!   [`Loadout::wear_items`] (every change of the worn items goes through it), so the per-skill queries
//!   ([`Loadout::skill_active`], [`Loadout::is_item_skill`], [`Loadout::item_toggles`]) scan it without resolving
//!   items;
//! - [`EffectiveSkills`]: the skill book with the equipment's `+N` skill bonuses;
//! - the player's [`Combatant`] profile, rebuilt when marked [`ProfileDirty`].
//!
//! Item toggles (`Skill_BuffSelfToggled` / `…RadiusToggled` / `…AttackRadiusToggled` / `Skill_OnHitAttackRadius` as
//! an item's `itemSkillName`; Game.dll):
//! - an item's skills are created on equip (`SkillManager::AddItemSkills`) inactive, and `SkillManager::Update` runs
//!   `AutoActivateNow` on them for the main player: an off, enabled auto toggle with qualifying weapons and an
//!   `ExclusiveSkillCheck` switches on at no cost. So a worn item toggle is on unless stopped (death, a dispel, as
//!   learned ones) or its record is already on from another worn item (the port lists each record once,
//!   [`Loadout::item_toggles`]). No hot slot holds an auto toggle.
//! - while on it counts like a learned toggle (`SkillManager::GetCharAttributes` runs
//!   `CollectPassiveCharAttributes` over the item list too, [`Loadout::profile_with`]).
//! - unequipped: `RemoveItemSkills` starts the cooldown of an active one, `StopSkill`s and uninstalls it; it stops
//!   every other item skill it removes too, so an item-granted summon's pets die.
//! - the save keeps no item toggle state (`SkillManager::WriteProperties`), so a loaded one comes on again.
//! - a worn set's skill (`itemSkillName` on the `ItemSet` record) is an item skill too (`AddItemSkills` with the
//!   set's id); a piece coming off removes it.
//!
//! Item passives (`Skill_Passive`, `Skill_PassiveDualWieldWeapon` as an `itemSkillName`) count the same way
//! ([`Loadout::item_passive_stats`]); the worn items' skill modifiers of learned passives and toggles add to the
//! parent's stats too ([`Loadout::gear_stat_modifiers`]).
//!
//! PORT: an item toggle's weapon requirements are not tested (no stock item toggle has any).
//!
//! The worn gear of a loaded save is the attached items of its equipment and active weapon set (`attached`):
//! `Character::GetEquipCharAttributes` walks the attached items only, a detached one gives no stats or skills.
use crate::combat::Combatant;
use crate::data::GameData;
use crate::prelude::*;
use anvil_platform::borrow::Cow;
use gd_formats::arz::Record;
use gd_formats::inventory::{EquipSlot, slots_for_class};
use gd_formats::name::Name;
use gd_formats::save::gdc::Gdc;
use gd_formats::save::item::Item;
use gd_formats::sym::Sym;
use gd_formats::vfs::Database;
use gd_sim::skills::{SkillBook, SkillTrees};

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PlayerSet;
anvil_ecs::system_sets!(PlayerSet);

pub struct Player;
impl anvil_ecs::component::Component for Player {
    fn register_required_components(
        _requiree: anvil_ecs::component::ComponentId,
        r: &mut anvil_ecs::component::RequiredComponentsRegistrator,
    ) {
        r.register_required::<ControllerDirection>(
            <ControllerDirection as ::core::default::Default>::default,
        );
        r.register_required::<crate::inventory::Requirements>(
            <crate::inventory::Requirements as ::core::default::Default>::default,
        );
    }
}

/// A player the Crucible keeps dead (`Game.DisableRespawn`; gd-game's `survival`).
pub struct RespawnHeld;
anvil_ecs::components!(RespawnHeld);

/// The keyboard movement's controller direction (`ControllerPlayer.controllerDirection`, horizontal, normalised) and
/// length (`ControllerPlayer.movementLength`: 1, or 1.414 for a diagonal; 0 with no key held), set every frame by
/// `InGameUI::Update`, and Keyboard Only's aim direction (`InGameUI.aimDirection`: the last direction a key gave,
/// kept when the keys are let go; zero before the first). Written by the game's input only.
#[derive(Default, Clone, Copy, PartialEq)]
pub struct ControllerDirection {
    pub dir: Vec3,
    pub length: f32,
    pub aim: Vec3,
}
anvil_ecs::components!(ControllerDirection);

pub struct ProfileDirty;
anvil_ecs::components!(ProfileDirty);

/// `records/skills/default/` skills: always level 1 for the player.
pub fn is_default_skill(skill: &str) -> bool {
    const P: &[u8] = b"records/skills/default/";
    skill
        .as_bytes()
        .get(..P.len())
        .is_some_and(|h| h.eq_ignore_ascii_case(P))
}

pub fn player_record(female: bool) -> &'static str {
    if female {
        "records/creatures/pc/femalepc01.dbr"
    } else {
        "records/creatures/pc/malepc01.dbr"
    }
}

/// Splits a saved `[physique, cunning, spirit]` into the base without the spent attribute points, and those points:
/// per attribute `(saved − initial) / increment` rounded down (at most 10 000), the initial values being the pc
/// record's `characterStrength` / `characterDexterity` / `characterIntelligence`. Adding the points back gives the
/// saved values again. The base life and energy come from the attributes (`BioStore::update_health_and_mana`).
pub fn split_bio(
    db: &Database,
    levels: &gd_sim::stats::LevelTable,
    female: bool,
    saved: [f32; 3],
) -> ([f32; 3], gd_sim::stats::AllocatedPoints) {
    use gd_sim::attributes::CharAttr;
    let Some(initial) = db.get(player_record(female)).map(|r| {
        let b = gd_sim::stats::BioStore::from_record(r);
        [CharAttr::Physique, CharAttr::Cunning, CharAttr::Spirit].map(|a| b.base.get(a))
    }) else {
        return (saved, Default::default());
    };
    let [p, c, s] = saved;
    let points = |v: f32, init: f32, inc: i32| {
        if inc > 0 {
            ((v - init) / inc as f32).floor().clamp(0.0, 10_000.0) as u32
        } else {
            0
        }
    };
    let a = gd_sim::stats::AllocatedPoints {
        physique: points(p, initial[0], levels.strength_increment),
        cunning: points(c, initial[1], levels.dexterity_increment),
        spirit: points(s, initial[2], levels.intelligence_increment),
    };
    let share = |n: u32, inc: i32| (n as i32 * inc) as f32;
    let base = [
        p - share(a.physique, levels.strength_increment),
        c - share(a.cunning, levels.dexterity_increment),
        s - share(a.spirit, levels.intelligence_increment),
    ];
    (base, a)
}

/// A new character's starting gear (item records) from the player record's `loot<Slot>Item1` with a non-zero
/// `chanceToEquip<Slot>`.
pub fn starting_gear(db: &Database, female: bool) -> Vec<String> {
    let rec = db.get(player_record(female));
    let mut out = Vec::new();
    if let Some(r) = rec {
        for s in [
            "RightHand",
            "LeftHand",
            "Head",
            "Chest",
            "Shoulders",
            "Hands",
            "Legs",
            "Feet",
        ] {
            if r.f32(&text!("chanceToEquip", s)).unwrap_or(0.0) > 0.0
                && let Some(i) = r.str(&text!("loot", s, "Item1"))
            {
                out.push(i.to_owned());
            }
        }
    }
    out
}

pub fn equipped_items(gdc: &Gdc) -> Vec<Item> {
    let Some(inv) = &gdc.inventory.data else {
        return Vec::new();
    };
    let set = &inv.weapons[if inv.use_alternate != 0 { 1 } else { 0 }];
    inv.equipment
        .iter()
        .chain(set.slots.iter())
        .filter(|s| s.attached != 0 && !s.item.is_empty())
        .map(|s| s.item.clone())
        .collect()
}

/// An attached item's identity and optional cosmetic record. The base item, not the illusion,
/// determines which hand holds it and which weapon animation set to use.
#[derive(Clone, PartialEq, Eq)]
pub struct WornLook {
    pub slot: EquipSlot,
    pub base: Name,
    pub illusion: Name,
}

impl WornLook {
    pub fn from_item(slot: EquipSlot, item: &Item) -> Self {
        Self {
            slot,
            base: item.base_name,
            illusion: item.transmute_name,
        }
    }
}

/// The saved attachments of the active set, or a new character's starting gear in the first
/// free slot of its class (as in `init_inventory`).
pub fn worn_looks(db: &Database, gdc: Option<&Gdc>, female: bool) -> Vec<WornLook> {
    use crate::inventory::SLOTS;
    let mut out = Vec::new();
    match gdc {
        Some(g) => {
            let Some(inv) = &g.inventory.data else {
                return out;
            };
            let set = &inv.weapons[(inv.use_alternate != 0) as usize];
            let hands = set
                .slots
                .iter()
                .zip([EquipSlot::MainHand, EquipSlot::OffHand]);
            for (s, at) in inv
                .equipment
                .iter()
                .zip(SLOTS[..12].iter().copied())
                .chain(hands)
            {
                if s.attached != 0 && !s.item.base_name.is_empty() {
                    out.push(WornLook::from_item(at, &s.item));
                }
            }
        }
        None => {
            for r in starting_gear(db, female) {
                let Some(rec) = db.get(&r) else { continue };
                if let Some(&at) = slots_for_class(rec.class)
                    .iter()
                    .find(|&&s| !out.iter().any(|look| look.slot == s))
                {
                    out.push(WornLook {
                        slot: at,
                        base: r.into(),
                        illusion: Name::EMPTY,
                    });
                }
            }
        }
    }
    out
}

/// `EquipmentCtrl::GetEquippedLocation` of the save's 12 equipment slots, in `EquipmentCtrl::WriteProperties` order.
/// A weapon set's two slots are 9 and 10, the second set's also setting [`ALT_WEAPON_SET`].
const EQUIP_LOCATIONS: [u32; 12] = [1, 2, 3, 4, 5, 8, 6, 7, 12, 13, 14, 11];
/// `SkillManager::WriteProperties`.
pub const ALT_WEAPON_SET: u32 = 0x8000_0000;

/// The item `record` / `seed` as a save holds it: its record and location word (0 in a bag or stash page); none
/// once gone.
fn item_location(gdc: &Gdc, record: Sym, seed: u32) -> Option<(&str, u32)> {
    let is = |it: &Item| it.seed == seed && it.base_name.sym() == record;
    let inv = gdc.inventory.data.as_ref()?;
    let worn = inv
        .equipment
        .iter()
        .zip(EQUIP_LOCATIONS)
        .chain(inv.weapons[0].slots.iter().zip([9, 10]))
        .chain(
            inv.weapons[1]
                .slots
                .iter()
                .zip([9 | ALT_WEAPON_SET, 10 | ALT_WEAPON_SET]),
        )
        .map(|(s, l)| (&s.item, l));
    let packed = inv
        .sacks
        .iter()
        .flat_map(|s| s.items.iter().map(|i| (&i.item, 0)))
        .chain(
            gdc.stash
                .sacks
                .iter()
                .flat_map(|s| s.items.iter().map(|i| (&i.item, 0))),
        );
    worn.chain(packed)
        .find(|(it, _)| is(it))
        .map(|(it, l)| (it.base_name.as_str(), l))
}

/// An item skill instance (the engine's `Skill` in `SkillManager.itemSkills` / `itemSkillCache`): its record and
/// source.
pub type ItemSkillKey = (Sym, ItemSkillSource);

/// The worn items' and sets' item skills in the order the engine creates them on putting `items` on one by one
/// (`EquipmentCtrl::ReadProperties` → … → `ItemEquipment::AttachItem`): the item's own skills, then on the set's
/// count change its set skill (`ItemSet::SkillAugmentInstall` regrants it, so a set's skill follows its last piece),
/// then the component's and the augment's. PORT: within one item, the port's record order.
fn attach_order(db: &Database, items: &[Item]) -> Vec<ItemSkillKey> {
    let sets = gd_sim::items::sets::set_skills(db, items);
    let set_of = |it: &Item| {
        db.get(&it.base_name)
            .and_then(|r| db.get(r.str("itemSetName")?))
            .map(|r| r.name)
    };
    let mut out = Vec::new();
    for (i, it) in items.iter().enumerate() {
        let own = |it: &Item| {
            gd_sim::skills::item_skill_grants(db, core::slice::from_ref(it))
                .into_iter()
                .filter(|g| g.item.is_some())
                .map(|g| g.skill)
                .collect::<Vec<_>>()
        };
        let all = own(it);
        let bare = own(&Item {
            relic_name: Name::EMPTY,
            relic_bonus: Name::EMPTY,
            augment_name: Name::EMPTY,
            ..it.clone()
        });
        let key = || ItemSkillSource::Item {
            record: it.base_name.sym(),
            seed: it.seed,
        };
        let pre = bare.len().min(all.len());
        out.extend(all[..pre].iter().map(|&s| (s, key())));
        let set = set_of(it);
        let last = set.is_some() && !items[i + 1..].iter().any(|o| set_of(o) == set);
        if last {
            out.extend(
                sets.iter()
                    .filter(|s| Some(s.set) == set)
                    .map(|s| (s.skill, ItemSkillSource::Set(s.set.to_owned()))),
            );
        }
        out.extend(all[pre..].iter().map(|&s| (s, key())));
    }
    out
}

/// The save's item skill list (`SkillManager::WriteProperties`): every item skill bound to a celestial power, the
/// worn ones (`worn`) then the cache's, each as skill record, power, controller, location word and the item's
/// record (bit 31 for the second weapon set), or else the set name (location 0). `bound` gives an instance's
/// (power, controller).
pub fn bound_item_skills(
    gdc: &Gdc,
    worn: &[ItemSkillKey],
    cache: &[CachedItemSkill],
    bound: impl Fn(Sym, &ItemSkillSource) -> Option<(String, String)>,
) -> Vec<gd_formats::save::gdc::ItemSkill> {
    let cached = cache.iter().map(|c| (&c.grant.skill, &c.source));
    worn.iter()
        .map(|(s, src)| (s, src))
        .chain(cached)
        .filter_map(|(&skill, src)| {
            let (autocast_skill, autocast_controller) = bound(skill, src)?;
            let (item_name, item_slot) = match src {
                ItemSkillSource::Item { record, seed } => item_location(gdc, *record, *seed)
                    .map(|(r, l)| (r.to_owned(), l))
                    .unwrap_or_default(),
                ItemSkillSource::Set(set) => (set.clone(), 0),
            };
            Some(gd_formats::save::gdc::ItemSkill {
                skill_name: skill.as_str().to_owned(),
                autocast_skill,
                autocast_controller,
                item_slot,
                item_name,
            })
        })
        .collect()
}

/// The worn item skill a saved entry's binding comes back on (`SkillManager::ReadProperties`): a worn item's skill
/// of that record at that location and weapon set, or a set's skill of that set name. The cache is empty on load,
/// so a cached skill's binding is dropped.
pub fn item_skill_binding_restored(
    db: &Database,
    gdc: &Gdc,
    entry: &gd_formats::save::gdc::ItemSkill,
) -> Option<ItemSkillSource> {
    let named = Sym::new(&entry.skill_name);
    attach_order(db, &equipped_items(gdc))
        .into_iter()
        .find(|(skill, src)| {
            *skill == named
                && match src {
                    ItemSkillSource::Item { record, seed } => item_location(gdc, *record, *seed)
                        .is_some_and(|(r, l)| {
                            l == entry.item_slot && r.eq_ignore_ascii_case(&entry.item_name)
                        }),
                    ItemSkillSource::Set(set) => set.eq_ignore_ascii_case(&entry.item_name),
                }
        })
        .map(|(_, src)| src)
}

/// The learned skills of a save (or an empty book for a new character), with the always-present potion skills.
pub fn skill_book_from_save(db: &Database, gdc: Option<&Gdc>) -> SkillBook {
    let mut skills = SkillBook {
        bonus: Default::default(),
        // Locked skills (`unk_205`) and potion containers' unlock levels (`sublevel`).
        locked: gdc
            .map(|g| {
                g.skills
                    .skills
                    .iter()
                    .filter(|s| s.unk_205 != 0)
                    .map(|s| Sym::new(&s.name))
                    .collect()
            })
            .unwrap_or_default(),
        unlock: gdc
            .map(|g| {
                g.skills
                    .skills
                    .iter()
                    .filter(|s| s.sublevel > 0)
                    .map(|s| (Sym::new(&s.name), s.sublevel))
                    .collect()
            })
            .unwrap_or_default(),
        skills: gdc
            .map(|g| {
                g.skills
                    .skills
                    .iter()
                    .map(|s| (Sym::new(&s.name), s.level))
                    .collect()
            })
            .unwrap_or_default(),
        // Toggles saved as off (`skill_active` 0).
        inactive: gdc
            .map(|g| {
                g.skills
                    .skills
                    .iter()
                    .filter(|s| {
                        s.skill_active == 0
                            && db
                                .get(&s.name)
                                .is_some_and(|r| gd_sim::skills::is_toggle(r.class))
                    })
                    .map(|s| Sym::new(&s.name))
                    .collect()
            })
            .unwrap_or_default(),
        dispelled: Default::default(),
        gear_pet_mods: Vec::new(),
        item_grants: Vec::new(),
        ..Default::default()
    };
    gd_sim::potions::ensure_skills(db, &mut skills);
    skills.finish()
}

/// What the player's combat profile is built from: worn gear and the bio base values (save).
#[derive(Clone)]
pub struct Loadout {
    pub female: bool,
    /// The worn items; written only by [`Self::wear_items`].
    pub items: Vec<Item>,
    /// Each skill `items` grant ([`gd_sim::skills::item_skill_grants`]), once, in first-grant order; written only by
    /// [`Self::wear_items`].
    pub item_granted: Vec<ItemGrantedSkill>,
    /// The bio base Physique / Cunning / Spirit without the spent attribute points; None for a new character (the pc
    /// record's).
    pub bio: Option<[f32; 3]>,
    /// Every attribute point spent, the save's and this session's, on top of `bio`.
    pub allocated: gd_sim::stats::AllocatedPoints,
    pub skills: SkillBook,
    pub buffs: crate::skill_buffs::TimedBuffs,
    /// Skills granted for a while with their level (a shapeshift form's).
    pub granted: Vec<(Sym, u32)>,
    /// An active form: (its skill, `allowedSkillTypes`).
    pub form: Option<(Sym, Vec<String>)>,
    /// `SkillManager.itemSkillCache`: skills of items taken off this session, left at level 0.
    pub item_skill_cache: Vec<CachedItemSkill>,
    /// The worn items' and sets' item skills (`SkillManager.itemSkills`) in the order the engine created them: the
    /// load's [`attach_order`], then each skill put on later appended.
    pub worn_item_skills: Vec<ItemSkillKey>,
}
anvil_ecs::components!(Loadout);

/// A skill the worn items or sets grant ([`Loadout::item_granted`]).
#[derive(Clone, Copy, PartialEq)]
pub struct ItemGrantedSkill {
    pub skill: Sym,
    /// The highest level a worn item or set grants it at ([`gd_sim::skills::granted_level`]); at least 1.
    pub level: u32,
    /// [`gd_sim::skills::is_toggle`] of its record.
    pub toggle: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub enum ItemSkillSource {
    /// A worn item, by its record and seed (the port's identity of the engine's item object).
    Item { record: Sym, seed: u32 },
    /// A worn set's skill, by the set record (`Skill::GetItemSetName`).
    Set(String),
}

/// An item skill cache entry (`SkillManager.itemSkillCache`): the skill at level 0 and its source.
#[derive(Clone, PartialEq)]
pub struct CachedItemSkill {
    pub grant: gd_sim::skills::ItemSkillGrant,
    pub source: ItemSkillSource,
}

pub fn sourced_grants(
    db: &Database,
    items: &[Item],
) -> Vec<(gd_sim::skills::ItemSkillGrant, ItemSkillSource)> {
    // `item_skill_grants` lists the sets' grants last, in `set_skills` order.
    let mut sets = gd_sim::items::sets::set_skills(db, items).into_iter();
    gd_sim::skills::item_skill_grants(db, items)
        .into_iter()
        .map(|g| {
            let source = match g.item.and_then(|i| items.get(i)) {
                Some(it) => ItemSkillSource::Item {
                    record: it.base_name.sym(),
                    seed: it.seed,
                },
                None => {
                    ItemSkillSource::Set(sets.next().map(|s| s.set.to_owned()).unwrap_or_default())
                }
            };
            (g, source)
        })
        .collect()
}

impl Loadout {
    /// A character's loadout from its save (or a new character's starting gear and empty book), with `skills` as
    /// learned. The save bio's spent attribute points are split off into [`Self::allocated`] ([`split_bio`]).
    pub fn from_save(
        db: &Database,
        levels: &gd_sim::stats::LevelTable,
        gdc: Option<&Gdc>,
        female: bool,
        skills: SkillBook,
    ) -> Self {
        let items = match gdc {
            Some(g) => equipped_items(g),
            None => starting_gear(db, female)
                .into_iter()
                .map(|r| Item {
                    base_name: r.into(),
                    stack_count: 1,
                    ..Default::default()
                })
                .collect(),
        };
        let (bio, allocated) = match gdc {
            Some(g) => {
                let b = &g.bio;
                let (bio, allocated) =
                    split_bio(db, levels, female, [b.physique, b.cunning, b.spirit]);
                (Some(bio), allocated)
            }
            None => (None, Default::default()),
        };
        let worn_item_skills = attach_order(db, &items);
        let mut loadout = Loadout {
            female,
            items: Vec::new(),
            item_granted: Vec::new(),
            bio,
            allocated,
            skills,
            buffs: crate::skill_buffs::TimedBuffs::default(),
            granted: Vec::new(),
            form: None,
            item_skill_cache: Vec::new(),
            worn_item_skills,
        };
        loadout.wear_items(db, items);
        loadout
    }

    /// Wears `items` and derives [`Self::item_granted`] from them: the one writer of both. [`Self::set_items`] ends
    /// here after its item skill bookkeeping; a loadout trying gear on calls it directly.
    pub fn wear_items(&mut self, db: &Database, items: Vec<Item>) {
        self.item_granted.clear();
        for g in &gd_sim::skills::item_skill_grants(db, &items) {
            debug_assert!(g.level > 0);
            match self.item_granted.iter_mut().find(|e| e.skill == g.skill) {
                Some(e) => e.level = e.level.max(g.level),
                None => self.item_granted.push(ItemGrantedSkill {
                    skill: g.skill,
                    level: g.level,
                    toggle: db
                        .get_sym(g.skill)
                        .is_some_and(|r| gd_sim::skills::is_toggle(r.class)),
                }),
            }
        }
        self.items = items;
    }

    /// The item skill instance named `skill` a binding by name goes to: the first worn, else cached, one.
    pub fn item_skill_source(&self, skill: Sym) -> Option<ItemSkillSource> {
        self.worn_item_skills
            .iter()
            .map(|(s, src)| (s, src))
            .chain(
                self.item_skill_cache
                    .iter()
                    .map(|c| (&c.grant.skill, &c.source)),
            )
            .find(|(s, _)| **s == skill)
            .map(|(_, src)| src.clone())
    }

    /// Puts on the worn items `items`. `SkillManager::RemoveItemSkills`: the skills of an item taken off are set to
    /// level 0 and, for a player that is not a copy, moved into the item skill cache. `AddItemSkills` first asks
    /// `RetrieveCachedItemSkill` for each skill of an item (or set) put on, which takes out the first cached skill of
    /// that name whose source matches: the same item coming back to the same location and weapon set, or, once its
    /// item is gone, the set name (only a set's skill matches). So a skill of another copy of the record stays
    /// cached. The worn ones keep their creation order: a skill taken off leaves it, one put on is appended in
    /// [`attach_order`], as is a set's skill regranted on a count change.
    pub fn set_items(&mut self, db: &Database, items: Vec<Item>) {
        let old = sourced_grants(db, &self.items);
        let new = sourced_grants(db, &items);
        let same = |a: &(gd_sim::skills::ItemSkillGrant, ItemSkillSource),
                    b: &(gd_sim::skills::ItemSkillGrant, ItemSkillSource)| {
            a.0.skill == b.0.skill && a.1 == b.1
        };
        for g in new.iter().filter(|g| !old.iter().any(|o| same(o, g))) {
            if let Some(i) = self
                .item_skill_cache
                .iter()
                .position(|c| c.grant.skill == g.0.skill && c.source == g.1)
            {
                self.item_skill_cache.remove(i);
            }
        }
        for (grant, source) in old
            .iter()
            .filter(|o| !new.iter().any(|g| same(o, g)))
            .cloned()
        {
            self.item_skill_cache.push(CachedItemSkill {
                grant: gd_sim::skills::ItemSkillGrant {
                    level: 0,
                    item: None,
                    ..grant
                },
                source,
            });
        }
        let regranted = gd_sim::items::sets::regranted_set_skills(
            &gd_sim::items::sets::worn_sets(db, &self.items),
            &gd_sim::items::sets::worn_sets(db, &items),
            &gd_sim::items::sets::set_skills(db, &items),
        );
        let kept: Vec<ItemSkillKey> = new
            .iter()
            .filter(|g| old.iter().any(|o| same(o, g)))
            .filter(|g| !matches!(g.1, ItemSkillSource::Set(_)) || !regranted.contains(&g.0.skill))
            .map(|g| (g.0.skill, g.1.clone()))
            .collect();
        self.worn_item_skills.retain(|k| kept.contains(k));
        for k in attach_order(db, &items) {
            if !self.worn_item_skills.contains(&k) {
                self.worn_item_skills.push(k);
            }
        }
        self.wear_items(db, items);
    }

    /// The skill's active byte (`Skill.active`): set while a timed buff or a shapeshift form runs and for a learned
    /// or worn-item toggle that is switched on and not dispelled. The port keeps `buffs` / `skills.inactive` /
    /// `skills.dispelled` rather than a byte on each skill.
    pub fn skill_active(&self, db: &Database, skill: Sym) -> bool {
        self.buffs.running(skill)
            || ((self.skills.level(skill) > 0 || self.grants_skill(skill))
                && !self.skills.switched_off(skill)
                && db
                    .get_sym(skill)
                    .is_some_and(|r| gd_sim::skills::is_toggle(r.class)))
    }

    /// The worn items' and sets' toggles that are not also learned, each once with its granted level, on or off,
    /// in first-grant order.
    #[inline]
    pub fn item_toggles(&self) -> impl Iterator<Item = (Sym, u32)> + '_ {
        self.item_granted
            .iter()
            .filter(move |g| g.toggle && self.skills.level(g.skill) == 0)
            .map(|g| (g.skill, g.level))
    }

    /// The learned skills followed by the worn items' toggles: (record, level).
    #[inline]
    pub fn skills_and_item_toggles(&self) -> impl Iterator<Item = (Sym, u32)> + '_ {
        self.skills
            .skills
            .iter()
            .copied()
            .chain(self.item_toggles())
    }

    /// The character stats of the item toggles that are on (`SkillManager::GetCharAttributes` runs the item list's
    /// `CollectPassiveCharAttributes` like the learned ones'): self and radius toggles and `Skill_OnHitAttackRadius`
    /// as [`SkillBook::stat_sources`] takes the learned ones; a damage aura only its `character*` fields (PORT: that
    /// prefix is taken as its char and penalty stores' fields), its reserve among them.
    fn item_toggle_stats<'a>(
        &self,
        db: &'a Database,
        trees: &SkillTrees,
        replaced: &[Sym],
    ) -> Vec<(Cow<'a, Record>, usize)> {
        let book = SkillBook {
            skills: self
                .item_toggles()
                .filter(|&(s, _)| {
                    db.get_sym(s)
                        .is_some_and(|r| r.class != "Skill_BuffAttackRadiusToggled")
                })
                .collect(),
            inactive: self.skills.inactive.clone(),
            dispelled: self.skills.dispelled.clone(),
            ..Default::default()
        }
        .finish();
        let mut out = book.stat_sources(db, trees, replaced);
        for (s, level) in self.item_toggles() {
            let Some(r) = db
                .get_sym(s)
                .filter(|r| r.class == "Skill_BuffAttackRadiusToggled")
            else {
                continue;
            };
            if self.skills.switched_off(s) {
                continue;
            }
            let fields = r
                .fields()
                .iter()
                .filter(|(k, _)| {
                    k.to_ascii_lowercase().starts_with("character")
                        || k.eq_ignore_ascii_case("Class")
                        || k.eq_ignore_ascii_case("templateName")
                })
                .cloned()
                .collect();
            out.push((
                Cow::Owned(Record::new(r.name, r.class, fields)),
                level as usize - 1,
            ));
        }
        out
    }

    /// The worn items' skill modifiers (`modifiedSkillName{n}` → `modifierSkillName{n}`, once each for the item, its
    /// component and its augment, at level index 0: `SkillManager::AddItemSkillModifiers`) of learned stat skills
    /// (passives, toggles: [`gd_sim::skills::STAT`]) that are switched on: like the learned modifiers of
    /// [`SkillBook::stat_sources`] they add to the parent's stats (`CollectPassiveCharAttributes` runs over the
    /// skill's modifier list, gear ones included), a debuff aura's only its penalty store. A modifier of a
    /// transmuter-exclusive call is off while that learned transmuter is ([`crate::weapon_pool`] `build_links`). A parent
    /// or modifier whose weapon requirements fail for the worn weapons is not enabled (`Skill::IsSkillEnabled`) and
    /// gives nothing.
    fn gear_stat_modifiers<'a>(
        &self,
        db: &'a Database,
        trees: &SkillTrees,
        book: &SkillBook,
    ) -> Vec<(Cow<'a, Record>, usize)> {
        let mut out = Vec::new();
        for it in &self.items {
            for names in [
                &[
                    &it.base_name,
                    &it.prefix_name,
                    &it.suffix_name,
                    &it.modifier_name,
                    &it.ascendant_name,
                ][..],
                &[&it.relic_name, &it.relic_bonus][..],
                &[&it.augment_name][..],
            ] {
                let pairs: Vec<(Sym, Sym)> = names
                    .iter()
                    .filter(|n| !n.is_empty())
                    .filter_map(|n| db.get(n.as_str()))
                    .flat_map(|r| {
                        MODIFIED_SKILL_KEYS
                            .iter()
                            .filter_map(move |&(target_key, m_key)| {
                                let target = r.str(target_key)?;
                                let m = r.str(m_key)?;
                                (!target.is_empty() && !m.is_empty())
                                    .then(|| (Sym::new(target), Sym::new(m)))
                            })
                    })
                    .collect();
                for &(target, m) in &pairs {
                    if book.level(target) == 0 || self.skills.switched_off(target) {
                        continue;
                    }
                    let (Some(tr), Some(mr)) = (db.get_sym(target), db.get_sym(m)) else {
                        continue;
                    };
                    if !gd_sim::skills::STAT.contains(&tr.class)
                        || gd_sim::skills::is_secondary_class(mr.class)
                    {
                        continue;
                    }
                    // The parent and the modifier collect only while `Skill::IsSkillEnabled` (the worn weapons
                    // qualify), as the learned modifiers of `SkillBook::stat_sources`.
                    let (hr, hl) = book.hands;
                    if [tr, mr].iter().any(|r| {
                        gd_sim::skills::enabled_gated(r.class)
                            && !gd_sim::weapon_pool::qualifies(r, None, hr, hl)
                    }) {
                        continue;
                    }
                    let learned = book.modifiers_of(db, trees, target);
                    let off = pairs.iter().any(|&(t, _)| {
                        t != target
                            && learned.iter().any(|(l, _)| *l == t)
                            && db
                                .get_sym(t)
                                .is_some_and(|tr| tr.class == "Skill_Transmuter")
                    });
                    if off {
                        continue;
                    }
                    out.push((
                        if gd_sim::skills::is_debuff_aura(db, tr) {
                            gd_sim::skills::penalty_only(mr)
                        } else if tr.class == "Skill_OnHitAttackRadius" {
                            // Its offensive and conversion collectors are the empty ones (as in `stat_sources`).
                            gd_sim::skills::without_offense(mr)
                        } else {
                            Cow::Borrowed(mr)
                        },
                        0,
                    ));
                }
            }
        }
        out
    }

    /// The character stats of the worn items' and sets' passive skills (`Skill_Passive`, `Skill_PassiveDualWieldWeapon`
    /// as an item's `itemSkillName`), each record once at its highest granted level: `SkillManager::GetCharAttributes`
    /// runs `CollectPassiveCharAttributes` over the item list too, like the learned ones'. A learned copy counts
    /// through [`SkillBook::stat_sources`] alone. A dual-wield passive is available only in its hand state
    /// (`Skill_PassiveDualWieldWeapon::SetAvailability`: `dualWieldOnly` in `DualMelee`, `dualRangedOnly` in
    /// `DualRanged`, [`gd_sim::equip::HandState::from_weapons`]: the left hand decides, so an axe with a one-handed
    /// gun in the left hand is dual ranged). Every passive also needs its weapon requirements to hold for the worn
    /// weapons `worn` ((right, left): `Skill::SetAvailability`, [`gd_sim::weapon_pool::qualifies`]).
    fn item_passive_stats<'a>(
        &self,
        db: &'a Database,
        worn: (
            Option<gd_sim::equip::WeaponType>,
            Option<gd_sim::equip::WeaponType>,
        ),
    ) -> Vec<(Cow<'a, Record>, usize)> {
        use gd_sim::equip::HandState;
        let mut out = Vec::new();
        let hand_state = HandState::from_weapons(worn.0, worn.1);
        for g in &self.item_granted {
            if self.skills.level(g.skill) > 0 {
                continue;
            }
            let Some(r) = db.get_sym(g.skill) else {
                continue;
            };
            let dual = r.class == "Skill_PassiveDualWieldWeapon";
            if r.class != "Skill_Passive" && !dual {
                continue;
            }
            if dual {
                let on = (r.bool("dualWieldOnly") && hand_state == HandState::DualMelee)
                    || (r.bool("dualRangedOnly") && hand_state == HandState::DualRanged);
                if !on {
                    continue;
                }
            }
            if !gd_sim::weapon_pool::qualifies(r, None, worn.0, worn.1) {
                continue;
            }
            out.push((Cow::Borrowed(r), g.level as usize - 1));
        }
        out
    }

    /// The learned skills with the worn equipment's skill bonuses: the one definition of the player's effective
    /// skill levels.
    pub fn effective_skills(&self, db: &Database, trees: &SkillTrees) -> SkillBook {
        self.skills.with_item_bonuses(db, trees, &self.items)
    }

    /// The character's dual-wield mask: its learned skills, the worn items' and sets' skills (`SkillManager::Update`
    /// walks the item list too) and a form's granted skills.
    pub fn dual_mask(&self, db: &Database) -> u32 {
        let learned = self.skills.skills.iter().copied();
        let items = self.item_granted.iter().map(|g| (g.skill, g.level));
        let granted = self.granted.iter().copied();
        gd_sim::skills::dual_mask(db, learned.chain(items).chain(granted))
    }

    /// Effective level of a skill for the player: the highest of the learned level with item bonuses, an
    /// item-granted skill's level and a form's granted level; default skills (`records/skills/default/`) are always
    /// level 1. `effective` is the player's current [`EffectiveSkills`].
    pub fn skill_level(&self, db: &Database, effective: &SkillBook, skill: Sym) -> u32 {
        if is_default_skill(skill.as_str()) {
            return 1;
        }
        let learned = effective.effective_level(db, skill);
        let granted = self
            .granted
            .iter()
            .filter(|(g, _)| *g == skill)
            .map(|g| g.1)
            .max()
            .unwrap_or(0);
        learned
            .max(gd_sim::skills::granted_level(&effective.item_grants, skill))
            .max(granted)
    }

    #[inline]
    fn grants_skill(&self, skill: Sym) -> bool {
        self.item_granted.iter().any(|g| g.skill == skill)
    }

    /// An item skill (`Skill.isItemSkill`): a skill the worn gear grants that the book has not learned.
    /// `Skill::GetManaCost` takes its cost unreduced.
    #[inline]
    pub fn is_item_skill(&self, skill: Sym) -> bool {
        self.skills.level(skill) == 0 && self.grants_skill(skill)
    }

    pub fn profile(
        &self,
        data: &GameData,
        rules: &gd_sim::actor::Rules,
        level: i32,
    ) -> Option<gd_sim::actor::Profile> {
        self.profile_with(data, rules, level, None, None, &[], None)
    }

    /// [`Loadout::profile`] plus the buffs allies' auras keep on the player and the charged
    /// `Skill_WeaponPool_ChargedScaling`s' passive part (`charges`). `replaced`: the player's own aura buffs that
    /// a stronger received one replaced ([`SkillBook::stat_sources`]). `infos`: the memo of resolved items, whose
    /// per-item sums outlive the call; without it the items resolve afresh.
    #[allow(clippy::too_many_arguments, reason = "flat build parameters")]
    pub fn profile_with(
        &self,
        data: &GameData,
        rules: &gd_sim::actor::Rules,
        level: i32,
        auras: Option<&crate::skill_buffs::ReceivedBuffs>,
        charges: Option<&crate::weapon_pool::PoolCharges>,
        replaced: &[Sym],
        infos: Option<&crate::item_infos::ItemInfos>,
    ) -> Option<gd_sim::actor::Profile> {
        let idb = data.db;
        let (cached, fresh);
        let items: Vec<&gd_sim::items::ResolvedItem> = match infos {
            Some(infos) => {
                cached = self
                    .items
                    .iter()
                    .filter_map(|i| infos.get(i))
                    .collect::<Vec<_>>();
                cached.iter().map(|c| &c.resolved).collect()
            }
            None => {
                fresh = self
                    .items
                    .iter()
                    .filter_map(|i| gd_sim::items::resolve(idb, i))
                    .collect::<Vec<_>>();
                fresh.iter().collect()
            }
        };
        // Item skill bonuses (+N to a skill / mastery) raise effective levels.
        let trees = data.skill_trees();
        let book = self.effective_skills(data.db, trees);
        let mut skills = book.stat_sources(data.db, trees, replaced);
        skills.extend(self.item_toggle_stats(data.db, trees, replaced));
        skills.extend(self.gear_stat_modifiers(data.db, trees, &book));
        skills.extend(self.item_passive_stats(data.db, book.hands));
        skills.extend(
            self.buffs
                .stat_records(data.db, replaced)
                .into_iter()
                .map(|(r, li)| (Cow::Borrowed(r), li)),
        );
        skills.extend(auras.map(|a| a.stat_records(data.db)).unwrap_or_default());
        let charged = charges.map_or_else(Vec::new, |c| {
            Self::charged_passives(data.db, trees, &book, c)
        });
        let refs: Vec<(&Record, usize)> = skills
            .iter()
            .map(|(r, li)| (&**r, *li))
            .chain(
                charged
                    .iter()
                    .flat_map(|(_, recs, _)| recs.iter().map(|(r, li)| (&**r, *li))),
            )
            .collect();
        let mut p = gd_sim::actor::player_from_items(
            data.db,
            idb,
            rules,
            player_record(self.female),
            level.max(1),
            self.bio,
            self.allocated,
            &items,
            &refs,
        )?;
        p.active_costs = self.active_costs(data.db, trees, &book);
        p.charged = charged.into_iter().map(|(s, _, o)| (s, o)).collect();
        Some(p)
    }

    /// The learned `Skill_WeaponPool_ChargedScaling`s with charges (`charges`) of the effective `book`: (skill,
    /// passive records, their offensive modifiers).
    #[allow(clippy::type_complexity, reason = "one-off tuple return")]
    fn charged_passives(
        db: &Database,
        trees: &SkillTrees,
        book: &SkillBook,
        charges: &crate::weapon_pool::PoolCharges,
    ) -> Vec<(
        Sym,
        Vec<(Cow<'static, Record>, usize)>,
        gd_sim::stat_map::Stats,
    )> {
        let mut out = Vec::new();
        for &(s, l) in &book.skills {
            if l == 0 || charges.0.get(&s).is_none_or(|c| c.count == 0) {
                continue;
            }
            let Some(rec) = db
                .get_sym(s)
                .filter(|r| r.class == "Skill_WeaponPool_ChargedScaling")
            else {
                continue;
            };
            let li = book.effective_level(db, s).max(1) as usize - 1;
            let mods: Vec<(&Record, usize)> = book
                .modifiers_of(db, trees, s)
                .into_iter()
                .filter_map(|(m, ml)| db.get_sym(m).map(|r| (r, ml)))
                .collect();
            let (recs, off) = gd_sim::skills::charged_scaling_passive(rec, li, &mods);
            out.push((s, recs, off));
        }
        out
    }

    /// `SkillManager::GetActiveLifeCost` / `GetActiveManaCost`: [`gd_sim::actor::active_cost`] summed over the
    /// active `SkillActivatedBuffSelf` skills: the learned and item toggles that are on (at the effective level of
    /// `book`, with the learned modifiers) and the running timed buffs ([`Self::buffs`]). PORT: the gear skill
    /// modifiers are not summed (no stock modifier has an active cost).
    fn active_costs(&self, db: &Database, trees: &SkillTrees, book: &SkillBook) -> [f32; 3] {
        use gd_sim::actor::active_cost;
        let buff_self = |r: &gd_formats::arz::Record| gd_sim::skills::skill_class(r).buff_self;
        let mut c = [0.0f32; 3];
        let mut add = |v: [f32; 3]| {
            for (c, v) in c.iter_mut().zip(v) {
                *c += v;
            }
        };
        let toggles = book
            .skills
            .iter()
            .filter(|(_, l)| *l > 0)
            .map(|&(s, _)| (s, book.effective_level(db, s)))
            .chain(self.item_toggles());
        for (s, level) in toggles {
            let Some(r) = db.get_sym(s) else {
                continue;
            };
            if level == 0
                || !buff_self(r)
                || !gd_sim::skills::is_toggle(r.class)
                || self.skills.switched_off(s)
            {
                continue;
            }
            let Some(prof) = gd_sim::skills::profile_record_ref(db, s.as_str()) else {
                continue;
            };
            let mods: Vec<_> = book
                .modifiers_of(db, trees, s)
                .into_iter()
                .filter_map(|(m, li)| db.get_sym(m).map(|r| (r, li)))
                .collect();
            add(active_cost(prof, level as usize - 1, &mods));
        }
        self.buffs.each_stat_record(db, &[], |r, li, wrapper, own| {
            // A running buff's stat record is its profile: its own record, a wrapper's buff record, or a learned
            // modifier.
            if buff_self(r)
                || r.class.starts_with("SkillBuff_")
                || gd_sim::skills::is_modifier_class(r.class)
            {
                let mut cost = active_cost(r, li, &[]);
                // `SkillBuff::Update`: the percent life cost × the owner's `Skill::GetPotionScale`: the wrapper
                // that applied the buff (a potion buff's; 1 for every other buff), not the buff record, which the
                // health and energy potion's wrappers share.
                if own && cost[2] > 0.0 {
                    cost[2] *= gd_sim::skills::potion_scale(db, trees, book, wrapper);
                }
                add(cost);
            }
        });
        c
    }
}

/// `modifiedSkillName{n}` / `modifierSkillName{n}` for `n` in 1..=8.
static MODIFIED_SKILL_KEYS: [(&str, &str); 8] = [
    ("modifiedSkillName1", "modifierSkillName1"),
    ("modifiedSkillName2", "modifierSkillName2"),
    ("modifiedSkillName3", "modifierSkillName3"),
    ("modifiedSkillName4", "modifierSkillName4"),
    ("modifiedSkillName5", "modifierSkillName5"),
    ("modifiedSkillName6", "modifierSkillName6"),
    ("modifiedSkillName7", "modifierSkillName7"),
    ("modifiedSkillName8", "modifierSkillName8"),
];

/// What spawning a player builds from the save (or a new character), shared by the game and the test harness.
pub struct SpawnData {
    pub female: bool,
    pub equipment: Vec<WornLook>,
    pub bundle: (Player, Combatant, Loadout),
}

/// The player's skill book with equipment bonuses applied ([`Loadout::effective_skills`]): what every reader uses
/// as the player's skill levels.
#[derive(Clone, Default, PartialEq)]
pub struct EffectiveSkills(pub SkillBook);
anvil_ecs::components!(EffectiveSkills);

impl core::ops::Deref for EffectiveSkills {
    type Target = SkillBook;
    #[inline]
    fn deref(&self) -> &SkillBook {
        &self.0
    }
}

/// The worn items' toggles of the player (record, level), the worn sets' piece counts and every item / set skill
/// that is not also learned, kept to see one leave with its item or a set's count change.
#[derive(Clone, Default, PartialEq)]
pub struct ItemToggles(
    pub Vec<(Sym, u32)>,
    pub gd_sim::items::sets::WornSets,
    pub Vec<Sym>,
);
anvil_ecs::components!(ItemToggles);
