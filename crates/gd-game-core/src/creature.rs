//! Creatures (monsters, NPCs, pets) as gameplay entities: which look a
//! record's variant gets (`Monster::SelectAlternativeMeshAndTextures`, worn
//! gear rolls) and its animation state. The game dresses the entity with
//! meshes when it sees the [`BodyRequest`].
//!
//! Scale: `Actor::Load` sets the record's `scale`, then `Actor::Read` replaces
//! it with the level entity's (`gd_formats::map::level::Entity::scale`) for a
//! placed creature; a spawned one keeps the record's ([`record_scale`]).
//! PORT: the use radius (`combat::get_radius`) stays the record's for placed
//! creatures.
use crate::data::GameData;
use crate::prelude::*;
use anvil_scene::assets::{Assets, Handle};
use gd_formats::msh::Mesh as Msh;
use gd_formats::sym::Sym;
use gd_sim::equip::WeaponType;

/// Equipment slot of an item record (`EquipManager::AttachItemAction`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    RightHand,
    LeftHand,
    Head,
    Chest,
    Shoulders,
    Hands,
    Legs,
    Feet,
}

// A one-byte key: `SmallMap<Slot, _>` compares all stored slots in one vector instruction.
anvil_platform::small_key!(Slot => u8);

impl Slot {
    pub const ALL: [Slot; 8] = [
        Slot::RightHand,
        Slot::LeftHand,
        Slot::Head,
        Slot::Chest,
        Slot::Shoulders,
        Slot::Hands,
        Slot::Legs,
        Slot::Feet,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Slot::RightHand => "RightHand",
            Slot::LeftHand => "LeftHand",
            Slot::Head => "Head",
            Slot::Chest => "Chest",
            Slot::Shoulders => "Shoulders",
            Slot::Hands => "Hands",
            Slot::Legs => "Legs",
            Slot::Feet => "Feet",
        }
    }
}

pub fn slot_of(class: &str) -> Option<Slot> {
    Some(match class {
        "ArmorProtective_Head" => Slot::Head,
        "ArmorProtective_Chest" => Slot::Chest,
        "ArmorProtective_Shoulders" => Slot::Shoulders,
        "ArmorProtective_Hands" => Slot::Hands,
        "ArmorProtective_Legs" => Slot::Legs,
        "ArmorProtective_Feet" => Slot::Feet,
        "WeaponArmor_Shield" | "WeaponArmor_Offhand" => Slot::LeftHand,
        c if WeaponType::from_class(c).is_some() => Slot::RightHand,
        _ => return None,
    })
}

/// A creature's look: body mesh, the variant's base / bump texture, and the
/// item worn in each slot (default pieces, then the rolled gear).
#[derive(Clone, Copy, Default)]
pub struct CreatureLook {
    pub mesh: &'static str,
    pub base_texture: Option<&'static str>,
    pub bump_texture: Option<&'static str>,
    /// The item record worn in each slot, by `Slot as usize`.
    pub items: [Option<&'static str>; Slot::ALL.len()],
}

impl CreatureLook {
    pub fn item(&self, slot: Slot) -> Option<&'static str> {
        self.items[slot as usize]
    }

    pub fn worn(&self) -> impl Iterator<Item = (Slot, &'static str)> + '_ {
        Slot::ALL
            .into_iter()
            .filter_map(|s| Some((s, self.item(s)?)))
    }

    pub fn weapons(
        &self,
        db: &gd_formats::vfs::Database,
    ) -> (Option<WeaponType>, Option<WeaponType>) {
        let w = |s: Slot| {
            self.item(s)
                .and_then(|p| db.get(p))
                .and_then(|r| WeaponType::from_class(r.class))
        };
        (w(Slot::RightHand), w(Slot::LeftHand))
    }
}

/// The look of `record`'s `variant` (`variant` stands in for the object id
/// that selects the mesh / texture and seeds the gear rolls).
pub fn creature_look(
    db: &gd_formats::vfs::Database,
    record: &str,
    variant: u32,
) -> Option<CreatureLook> {
    let rec = db.get(record)?;
    let (mesh, base_texture, bump_texture) = look_mesh(rec, variant)?;
    let mut look = CreatureLook {
        mesh,
        base_texture,
        bump_texture,
        ..Default::default()
    };
    // Default pieces first (EquipManager::Load): NPC meshes are often just a head.
    for (key, slot) in [
        ("defaultHeadPiece", Slot::Head),
        ("defaultShouldersPiece", Slot::Shoulders),
        ("defaultChestPiece", Slot::Chest),
        ("defaultLegsPiece", Slot::Legs),
        ("defaultFeetPiece", Slot::Feet),
        ("defaultHandsPiece", Slot::Hands),
    ] {
        if let Some(p) = rec.str(key) {
            look.items[slot as usize] = Some(p);
        }
    }
    // Worn equipment: each slot's `chanceToEquip<Slot>` roll, then its
    // `loot<Slot>Item<n>` entry (item records or loot tables).
    let idb = db;
    let mut rng = gd_rules::Rng(variant.wrapping_mul(2_654_435_761).max(1) & 0x7FFF_FFFF);
    let params = gd_sim::items::LootParams::at_level(10);
    for (loc, chance_key, hand) in [
        (7usize, "chanceToEquipRightHand", Some(Slot::RightHand)),
        (6, "chanceToEquipLeftHand", Some(Slot::LeftHand)),
        (0, "chanceToEquipHead", None),
        (2, "chanceToEquipChest", None),
        (14, "chanceToEquipShoulders", None),
        (5, "chanceToEquipHands", None),
        (3, "chanceToEquipLegs", None),
        (4, "chanceToEquipFeet", None),
    ] {
        let chance = rec.f32(chance_key).unwrap_or(0.0);
        if chance <= 0.0 || !gd_sim::items::loot::chance_roll(chance, &mut rng) {
            continue;
        }
        if let Some(roll) = gd_sim::items::loot::loot_loader(idb, rec, loc, &params, &mut rng)
            && let Some(r) = db.get(&roll.base)
            && let Some(cs) = slot_of(r.class)
        {
            // A weapon goes to the hand its roll was for; a shield / focus is always left, armour its own slot.
            let slot = match (hand, cs) {
                (Some(h), Slot::RightHand) => h,
                (_, s) => s,
            };
            look.items[slot as usize] = Some(r.name);
        }
    }
    Some(look)
}

pub fn creature_mesh(
    db: &gd_formats::vfs::Database,
    record: &str,
    variant: u32,
) -> Option<&'static str> {
    look_mesh(db.get(record)?, variant).map(|(m, ..)| m)
}

/// `Monster::SelectAlternativeMeshAndTextures`.
fn look_mesh(
    rec: &gd_formats::arz::Record,
    variant: u32,
) -> Option<(&'static str, Option<&'static str>, Option<&'static str>)> {
    let mesh = rec.str("mesh")?;
    let (ms, bs, ns) = (
        rec.strs("monsterMesh"),
        rec.strs("monsterBaseTexture"),
        rec.strs("monsterBumpTexture"),
    );
    Some(if !ms.is_empty() {
        let i = variant as usize % ms.len();
        (ms[i], bs.get(i).copied(), ns.get(i).copied())
    } else if !bs.is_empty() {
        let i = variant as usize % bs.len();
        (mesh, Some(bs[i]), ns.get(i).copied())
    } else if !ns.is_empty() {
        (mesh, None, Some(ns[variant as usize % ns.len()]))
    } else {
        (mesh, None, None)
    })
}

/// Parsed meshes (skeleton, attach points, hit boxes) by path, shared with the render models: the meshes live in
/// `Assets<Msh>`, this names them. A mesh lives while a holder does ([`crate::weak_cache`]);
/// [`BodyCache::ready`] parses it in the background.
#[derive(Default)]
pub struct BodyCache {
    pub cache: crate::weak_cache::WeakCache<Msh>,
    pub loading: Vec<anvil_tasks::Job<(Sym, Option<Msh>)>>,
    pub in_flight: anvil_platform::collections::IdSet<Sym>,
}
anvil_ecs::resources!(BodyCache);

impl BodyCache {
    pub fn count(&self) -> usize {
        self.cache.live()
    }

    pub fn get(
        &mut self,
        meshes: &mut Assets<Msh>,
        data: &GameData,
        path: &str,
    ) -> Option<Handle<Msh>> {
        let key = Sym::new(path);
        self.cache.get_or_load(meshes, key, || {
            data.vfs
                .read(key.as_str())
                .and_then(|b| Msh::parse(&b))
                .inspect_err(|e| warn!("mesh ", key, ": ", e))
                .ok()
        })
    }

    pub fn loaded(&self, key: Sym) -> Option<Option<Handle<Msh>>> {
        self.cache.get(key)
    }

    pub fn put(&mut self, key: Sym, msh: &Handle<Msh>) {
        self.cache.insert(key, Some(msh));
    }

    /// Whether the mesh at `path` is parsed (or failed). Otherwise its parse starts in the background
    /// and the caller spawns on a later frame.
    pub fn ready(&mut self, data: &GameData, path: &str) -> bool {
        let key = Sym::new(path);
        if self.cache.get_kept(key).is_some() {
            return true;
        }
        if self.in_flight.insert(key) {
            let data = *data;
            self.loading.push(anvil_tasks::Job::spawn(move || {
                let msh = data
                    .vfs
                    .read(key.as_str())
                    .and_then(|b| Msh::parse(&b))
                    .inspect_err(|e| warn!("mesh ", key, ": ", e))
                    .ok();
                (key, msh)
            }));
        }
        false
    }

    pub fn clear(&mut self) {
        self.cache.clear();
        self.loading.clear();
        self.in_flight.clear();
    }
}

#[derive(Clone)]
pub struct BodyRequest {
    pub record: Sym,
    pub look: CreatureLook,
}
anvil_ecs::components!(BodyRequest);

/// `Actor::Load`; missing or 0: 1.
pub fn record_scale(rec: &gd_formats::arz::Record) -> f32 {
    rec.f32("scale").filter(|s| *s > 0.0).unwrap_or(1.0)
}
