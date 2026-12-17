//! The loot filter's options (rules: `gd_sim::items::loot_filter`).
//!
//! [`LootFilter`] holds the 42 options of the character, read from its
//! file (`CharacterInfo` `loot_filters`, like the real game, which keeps them
//! per character: `Player::GetLootFilter`) or a new character's defaults,
//! and written back with it (`save.rs`, the port's own save folder). The
//! loot filter window sends [`LootFilterRequest`]s; the game reads
//! [`LootFilter::passes`] for each ground item's label and pick. That also applies the item styles' "hide
//! label" (`crate::item_style`, a port addition): only after the stock filter passed an item, and not in
//! `Mode::ShowAll` (key 35 held), so a style can hide more but never show what the 42 options hide.
//!
//! The `ItemIgnore` mode each reader passes (`Item::PassLootFilter`, modes
//! [`Mode`]) comes from the held keys 35 "Show Items (No Filter)" / 37 "Show Items (Filter Common)"
//! and the HUD's "Toggle Hide All Items" flag (UI state, `grimdawn::loot`):
//! - the ground label and loot beam: [`label_mode`] (GrimDawn.exe `UIWorldDescManager::ApplyLootFilter`);
//! - the cursor pick and the Pickup key: [`pick_mode`] (GrimDawn.exe `InGameUI::GetPickFilterMode`), which
//!   adds the `lockItemPickup` option: off, every item but Broken ones can be picked unless
//!   key 37 is held. Its callers: the world mouse handler `InGameUI::HandleMouseEvent` (cursor pick,
//!   `grimdawn::loot`), the HUD's Pickup key `UIPlayerHud::PickUpNearest` ([`PickUpNearest`]) and the controller
//!   targeting of `InGameUI::Update` (stored in `InGameUI.controllerTarget` for
//!   `InGameUI::CollectEnemyCandidates`; PORT: the port's controller targeting (grimdawn `controller_target`)
//!   skips `Unpickable` items and does not read the pick mode).
//!
//! [`PickUpNearest`], key action 55 "Pickup" (`tagPickup`, no default key), GrimDawn.exe
//! `UIPlayerHud::PickUpNearest` (HUD key handler `UIPlayerHud::HandleKeyAction`): of the items within the 10 m
//! sphere around the
//! player, the nearest whose distance is at most the player's radius + the item's radius + 2 m and
//! which passes the filter in the pick mode; the player controller is ordered to pick it up (walks
//! over: [`gd_game_core::player_orders::InteractTarget`]). The item's radius is `Actor::GetRadius`: the length of
//! its scale vector (`Actor::Load` passes the record's `scale` three times to `SetScale`) x `actorRadius`
//! ([`item_radius`]). The engine also skips an item that is not of interest (`Item::IsOfInterest`:
//! the record's `cannotPickUp` is clear and `SetPickupOk` was called with true: PORT: a [`crate::loot::Tossed`]
//! item is pickable once released, like the cursor pick) or not visible (a thrown item waiting for its release
//! is hidden), one the player already has that cannot be picked up twice (`Character::HasItem` by record name
//! && `cannotPickUpMultiple`, [`Inventory::has_record`]) and one that belongs to another player (single player
//! here). A gold pile's radius is its `OneShot_Gold` record's ([`crate::loot::GOLD_RECORD`]). The radius is read
//! from the item's [`crate::player_orders::Interactable`], resolved once at spawn.
use crate::prelude::*;
use gd_formats::save::item::Item;
use gd_game_core::inventory::Inventory;
use gd_game_core::player::{Loadout, Player};
use gd_sim::items::loot_filter::{COUNT, ItemFacts, Masteries, Mode, defaults, passes};

#[derive(Clone, PartialEq)]
pub struct LootFilter {
    pub options: [bool; COUNT],
}
anvil_ecs::resources!(LootFilter);

impl LootFilter {
    /// From a character file's flags (missing ones take the defaults).
    pub fn from_save(flags: &[u8]) -> Self {
        let d = defaults();
        Self {
            options: core::array::from_fn(|i| flags.get(i).map_or(d[i], |f| *f != 0)),
        }
    }

    /// The flags as the character file stores them.
    pub fn to_save(&self) -> Vec<u8> {
        self.options.iter().map(|b| *b as u8).collect()
    }

    /// Whether `item` gets a label in `mode` for a player with `masteries` ([`masteries_of`]): the stock filter,
    /// then the item styles' hide (module doc).
    pub fn passes(
        &self,
        styles: &crate::item_style::ItemStyles,
        inv: &Inventory,
        data: &gd_game_core::data::GameData,
        item: &Item,
        mode: Mode,
        masteries: &[(Sym, bool)],
    ) -> bool {
        let Some(info) = inv.info(item) else {
            return true;
        };
        let r = &info.resolved;
        let db = data.db;
        let rec = |n: &str| (!n.is_empty()).then(|| db.get(n)).flatten();
        let pet_bonus = [&item.base_name, &item.prefix_name, &item.suffix_name]
            .iter()
            .any(|n| rec(n).is_some_and(|r| r.str("petBonusName").is_some_and(|p| !p.is_empty())));
        // The skill bonuses leave out the inserted relic and augment: an item without either is read as is.
        let skills = if item.relic_name.is_empty()
            && item.relic_bonus.is_empty()
            && item.augment_name.is_empty()
        {
            gd_sim::skills::item_skill_bonuses(db, item)
        } else {
            gd_sim::skills::item_skill_bonuses(
                db,
                &Item {
                    relic_name: gd_formats::name::Name::EMPTY,
                    relic_bonus: gd_formats::name::Name::EMPTY,
                    augment_name: gd_formats::name::Name::EMPTY,
                    ..item.clone()
                },
            )
        };
        let stock = passes(
            &self.options,
            mode,
            &ItemFacts {
                resolved: r,
                pet_bonus,
                skills: &skills,
            },
            &Masteries(masteries),
        );
        // The item styles' hide can only hide more, never under "Show Items (No Filter)" (module doc).
        stock && (mode == Mode::ShowAll || !styles.hides(inv, data, item))
    }
}

/// The masteries [`LootFilter::passes`] reads, into `out` (cleared): the learned `_classtraining_` skills of
/// `loadout` and whether each has points. Built once per pass over the items.
pub fn masteries_of(loadout: Option<&Loadout>, out: &mut Vec<(Sym, bool)>) {
    out.clear();
    if let Some(l) = loadout {
        out.extend(
            l.skills
                .skills
                .iter()
                .filter(|(n, _)| n.as_str().contains("_classtraining_"))
                .map(|&(n, lv)| (n, lv > 0)),
        );
    }
}

/// The ground label's mode (module doc; GrimDawn.exe `UIWorldDescManager::ApplyLootFilter`): key 37 held wins
/// over key 35, then the hide-all toggle.
pub fn label_mode(show_all: bool, hide_common: bool, items_hidden: bool) -> Mode {
    if hide_common {
        Mode::HideCommon
    } else if show_all {
        Mode::ShowAll
    } else if items_hidden {
        Mode::HideAll
    } else {
        Mode::Filter
    }
}

/// The pick mode (module doc; GrimDawn.exe `InGameUI::GetPickFilterMode`): `lockItemPickup` on, the
/// label's mode; off, `ShowAll`; the held keys override either way (37 over 35).
pub fn pick_mode(
    lock_item_pickup: bool,
    show_all: bool,
    hide_common: bool,
    items_hidden: bool,
) -> Mode {
    if lock_item_pickup || hide_common || show_all {
        label_mode(show_all, hide_common, items_hidden)
    } else {
        Mode::ShowAll
    }
}

/// The Pickup key (module doc), with the [`pick_mode`] of the moment.
#[derive(Clone, Copy)]
pub struct PickUpNearest(pub Mode);
anvil_ecs::messages!(PickUpNearest);

/// The engine's search sphere around the player (`World::GetEntitiesInSphere`, 10 m).
const PICKUP_SPHERE: f32 = 10.0;

/// A ground item's `Actor::GetRadius` (module doc) from its base record: [`gd_game_core::combat::get_radius`] with the
/// engine's `actorRadius` default (a missing `scale` is 1, `Actor::Load`).
pub fn item_radius(rec: &gd_formats::arz::Record) -> f32 {
    gd_game_core::combat::get_radius(Some(rec), gd_game_core::combat::ACTOR_RADIUS)
}

/// Walks the player over to the nearest item the filter lets it pick (module doc).
#[inline(never)]
pub fn pick_up_nearest(
    mut requests: MessageReader<PickUpNearest>,
    mut scratch: Local<gd_sim::nav::PathScratch>,
    filter: Res<LootFilter>,
    styles: Res<crate::item_style::ItemStyles>,
    inv: Option<Res<Inventory>>,
    data: Res<gd_game_core::data::GameData>,
    nav: Res<gd_game_actors::nav::Nav>,
    mut players: Query<
        (
            &Transform,
            &mut gd_game_core::combat::Combatant,
            Option<&Loadout>,
            &mut gd_game_core::player_orders::InteractTarget,
            &mut gd_game_actors::movement::MovePath,
        ),
        With<Player>,
    >,
    items: Query<(
        Entity,
        &GlobalTransform,
        &crate::loot::GroundItem,
        Option<&crate::loot::Tossed>,
        &crate::player_orders::Interactable,
    )>,
) {
    let Some(&PickUpNearest(mode)) = requests.read().last() else {
        return;
    };
    let Some((tf, mut cb, loadout, mut target, mut path)) = players.single_mut() else {
        return;
    };
    let mut masteries = Vec::new();
    masteries_of(loadout, &mut masteries);
    let mut best: Option<(Entity, Vec3, f32)> = None;
    for (e, gt, gi, toss, interact) in &items {
        let p = gt.translation();
        let d = p.distance(tf.translation);
        if d > PICKUP_SPHERE || best.is_some_and(|b| d >= b.2) {
            continue;
        }
        if toss.is_some_and(|t| t.wait > 0.0) {
            continue;
        }
        if d > cb.radius + interact.radius + 2.0 {
            continue;
        }
        if let Some(it) = &gi.item
            && let Some(rec) = data.db.get(&it.base_name)
            && (rec.bool("cannotPickUp")
                || rec.bool("cannotPickUpMultiple")
                    && inv.as_ref().is_some_and(|i| i.has_record(&it.base_name)))
        {
            continue;
        }
        let pass = match (&gi.item, inv.as_deref()) {
            (Some(it), Some(inv)) => filter.passes(&styles, inv, &data, it, mode, &masteries),
            _ => true,
        };
        if pass {
            best = Some((e, p, d));
        }
    }
    let Some((e, p, _)) = best else { return };
    cb.target = None;
    target.0 = Some(e);
    if let Some(pts) = nav.0.find_path(
        &mut scratch,
        tf.translation.to_array(),
        p.to_array(),
        gd_game_actors::nav::PATH_BUDGET_LONG,
    ) {
        path.points = pts.into_iter().skip(1).map(Vec3::from).collect();
    }
}

/// The window's checkboxes and its Defaults button.
#[derive(Clone, Copy)]
pub enum LootFilterRequest {
    Set(usize, bool),
    Defaults,
}
anvil_ecs::messages!(LootFilterRequest);

pub fn init_loot_filter(
    mut commands: Commands,
    have: Option<Res<LootFilter>>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    players: Query<(), With<Player>>,
) {
    if have.is_some() || players.is_empty() {
        return;
    }
    let f = match &loaded {
        Some(c) => LootFilter::from_save(&c.0.info.loot_filters),
        None => LootFilter {
            options: defaults(),
        },
    };
    info!(
        "loot filter: ",
        f.options.iter().filter(|b| **b).count(),
        " of ",
        COUNT,
        " options on"
    );
    commands.insert_resource(f);
}

pub fn apply_requests(mut requests: MessageReader<LootFilterRequest>, mut f: ResMut<LootFilter>) {
    for r in requests.read() {
        match *r {
            LootFilterRequest::Set(i, on) if i < COUNT => f.options[i] = on,
            LootFilterRequest::Set(..) => {}
            LootFilterRequest::Defaults => f.options = defaults(),
        }
    }
}

pub struct LootFilterPlugin;

impl Plugin for LootFilterPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<LootFilterRequest>()
            .add_message::<PickUpNearest>()
            .add_message::<crate::item_style::ItemStyleRequest>()
            // Empty until the binary loads the file (`ItemStyles::load`); tests keep it so.
            .init_default::<crate::item_style::ItemStyles>()
            .add_systems(
                Update,
                (
                    init_loot_filter,
                    apply_requests
                        .in_set(LootFilterStage::Apply)
                        .run_if(resource_exists::<LootFilter>),
                )
                    .chain()
                    .after(gd_game_core::inventory::InventorySet),
            )
            .add_systems(
                Update,
                crate::item_style::apply_requests
                    .in_set(LootFilterStage::Apply)
                    .after(gd_game_core::inventory::InventorySet),
            )
            .add_systems(
                Update,
                pick_up_nearest
                    .after(LootFilterStage::Apply)
                    .after(gd_game_core::player::PlayerSet)
                    .before(crate::loot::pick_up)
                    .run_if(resource_exists::<LootFilter>),
            );
    }
}

/// Loot filter requests applied: what reads the filter orders after `Apply`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum LootFilterStage {
    Apply,
}
anvil_ecs::system_sets!(LootFilterStage { Apply });
