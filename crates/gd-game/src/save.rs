//! Saving the current character to the port's own save folder, laid out like the game's:
//! `main/_<name>/player.gdc` (`Choice::player_folder`) and `<map folder>/<Difficulty>/{quests,conversations}.gdd`,
//! `map.fow` and `map.dat` ([`write_map_dat`]; `Choice::map_folder`).
//!
//! The template is the loaded `player.gdc`, or for a new character [`new_character`] ([`NewCharacter`], rolled
//! once per session, so every save keeps its UID and seed). The session's state replaces level, experience,
//! points, attributes (the bio plus every spent point, baked in like `BioStore::allocate`), money, the loot
//! filter options, equipment (both weapon sets and the active one), bags, the personal stash, skills, the
//! mastery slot count (never lowered), the skill refund count, riftgates and respawn points, the lore codex,
//! the tutorial pages, devotions, factions, play stats, the class name tag and the story state; the rest of the
//! template is written back unchanged. The account-wide files (`transfer.gst`, `reagents.gst`, `formulas.gst`,
//! `transmutes.gst`) go to the session's shared folder (`Choice::shared_file`; `.gsh` twins for hardcore).
//! When: F5, the menu's Exit / Quit, closing the window, a hardcore death, the shrine / potion / reclamation
//! windows, and the engine's autosave ([`AutoSave`]).
//!
//! Items outside every grid: the cursor item (`Inventory::held`) and the window item boxes ([`BoxedItems`]).
//! The engine's `UIPlayerHud::CloseAllWindows` cancels the cursor handler (`CursorHandlerItemMove::Cancel`: back
//! to its source cell, else `GiveItemToPlayer`) and returns the boxes (`ItemBox_ReturnItemToPlayer`). `Game::SaveCharacter`
//! (the one writer behind F5, autosave and quit: `Player::WriteNewFormatHeader` / `Player::SaveNewFormatData`)
//! never calls it (what `Player::SaveNewFormatData` does with a cursor or boxed item is not traced). PORT: whether the quit path closes the windows first is not traced; every save writes those
//! items where the give-back's bag step would put them (main bag, selected bag, the others; then a personal stash
//! page) without touching the session's state. An item no grid has room for is written into the main bag's sack at cell 0,0; the next
//! load places or keeps it (`Inventory::unplaced`), so no save path loses an item.
//!
//! A shared file that could not be read is never written over ([`write_shared`]), and its store takes no
//! deposits that session. A per-character map file (`quests.gdd`, `conversations.gdd`, `map.fow`) the load
//! could not read is set aside to `.bak` and skipped, never rewritten from the empty runtime.
//!
//! Order and failures: the shared files first, then `player.gdc`, `map.dat`, `map.fow` and the story files.
//! Each file is written on its own (write then rename): a failure is logged, the rest are still written, and
//! the save reports every failed file. The files an item moves between (transfer stash, reagents, blueprints,
//! `player.gdc`) are all staged first and renamed in (stores first) only when every one was written, else none
//! is, nor the character's other files: an item moved between the bags and a store is never in neither file.
//! Only a failed rename can still split them. PORT: the engine has no such rule. The story files are the
//! current difficulty's `quests.gdd` / `conversations.gdd` and, when they changed, the other difficulties'
//! `quests.gdd` (rewarded flags set by a completion on a higher difficulty); a difficulty with no file gets one
//! only when the story holds quest state of it.
use crate::prelude::*;
use alloc::borrow::Cow;
use anvil_platform::path::join as pj;
use gd_formats::inventory::{Placed, Sack};
use gd_formats::save::Shared;
use gd_formats::save::gdc::{Gdc, InventorySack, SackItem, Skill};
use gd_formats::save::item::Item;
use gd_formats::save::map_dat::{MapDat, WorldCoords};
use gd_game_core::inventory::Inventory;
use gd_game_core::levels::{region_at, region_origin};
use gd_game_core::player::{Loadout, Player};
use gd_game_core::progress::PlayerProgress;
use gd_game_core::save::DIFFICULTY_DIRS;
use gd_game_core::save::MapLayout;
use gd_game_core::session::LoadedCharacter;
use gd_game_core::session::{LIVE_SAVES, SaveDir};

pub struct SavePlugin;

impl Plugin for SavePlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SaveRequest>()
            .init_default::<BoxedItems>()
            .init_default::<gd_game_core::stash::SharedFiles>()
            .add_systems(Update, save_game.in_set(SaveStage::Save))
            // The deposit's materials reach `reagents.gst` this frame, not at the next save. The
            // deposit handlers run before `PlayerSet`, so this sees the frame's changed store.
            .add_systems(
                Update,
                persist_reagents
                    .run_if(resource_exists::<gd_game_core::stash::Stash>)
                    .after(gd_game_core::player::PlayerSet)
                    .before(SaveStage::Save),
            )
            // After the frame's gameplay, so it sees the frame's changes together.
            .add_systems(
                PostUpdate,
                autosave
                    .run_if(gd_game_core::session::in_game)
                    .run_if(resource_exists::<AutoSave>),
            );
    }
}

/// The player's items that sit in a window's item boxes; empty without such a window.
#[derive(Resource, Default)]
pub struct BoxedItems(pub Vec<Item>);

/// The first free cell for `size` in `sacks`, tried in `order`.
fn free_cell(
    sacks: &[Sack<Item>],
    order: impl Iterator<Item = usize>,
    size: gd_formats::inventory::Footprint,
) -> Option<(usize, (u32, u32))> {
    order
        .filter(|&b| b < sacks.len())
        .find_map(|b| sacks[b].find_position(size).map(|c| (b, c)))
}

#[allow(clippy::too_many_arguments)] // the engine system params
fn build_gdc(
    template: &Gdc,
    progress: &PlayerProgress,
    loadout: &Loadout,
    inv: &Inventory,
    rules: &gd_sim::actor::Rules,
    travel: Option<&crate::riftgates::TravelState>,
    stash: Option<&gd_game_core::stash::Stash>,
    factions: Option<&crate::factions::PlayerFactions>,
    devotion: Option<&crate::devotion::DevotionState>,
    unlock: Option<usize>,
    db: &gd_formats::vfs::Database,
    boxed: &[Item],
) -> Gdc {
    let mut g = template.clone();
    if let Some(f) = factions {
        g.factions.factions = f.list.clone();
    }
    // The items outside every grid find a cell in a copy of the bags, else of the stash pages.
    let mut bags = Cow::Borrowed(&inv.bags[..]);
    let mut pages = stash.map(|s| Cow::Borrowed(&s.pages[..]));
    let mut homeless: Vec<&Item> = Vec::new();
    for item in inv.held.iter().chain(boxed) {
        let size = inv.size_of(item);
        let placed = |x, y| Placed {
            item: item.clone(),
            x,
            y,
            size,
        };
        let sel = inv.bag_tab;
        let order = [0, sel].into_iter().chain(1..bags.len());
        if let Some((b, (x, y))) = free_cell(&bags, order, size) {
            bags.to_mut()[b].items.push(placed(x, y));
        } else if let Some(pages) = pages.as_mut()
            && let Some((p, (x, y))) = free_cell(pages, 0..pages.len(), size)
        {
            pages.to_mut()[p].items.push(placed(x, y));
        } else {
            error!(
                "save: no bag or stash page has room for {}: written on top of the main bag's first cell",
                item.base_name
            );
            homeless.push(item);
        }
    }
    if let (Some(s), Some(pages)) = (stash, &pages) {
        g.stash.sacks = gd_game_core::stash::to_sacks(
            &template.stash.sacks,
            pages,
            s.unplaced.iter().filter(|(t, _)| !t).map(|(_, u)| u),
        );
    }
    if let Some(t) = travel {
        use gd_formats::map::uid_bytes;
        let d = t.difficulty.min(2);
        g.teleports.lists[d] = t.teleports.iter().map(uid_bytes).collect();
        g.respawns.lists[d] = t.respawns.iter().map(uid_bytes).collect();
        g.respawns.current[d] = t.current.as_ref().map(uid_bytes).unwrap_or([0; 16]);
        for (od, u) in &t.unlocked {
            let (od, u) = ((*od).min(2), uid_bytes(u));
            if od != d && !g.teleports.lists[od].contains(&u) {
                g.teleports.lists[od].push(u);
            }
        }
    }
    let p = &progress.progress;
    g.bio.level = p.level.max(1) as u32;
    g.bio.experience = p.experience.min(u32::MAX as u64) as u32;
    g.bio.attribute_points = p.attribute_points.max(0) as u32;
    g.bio.skill_points = p.skill_points.max(0) as u32;
    g.header.level = g.bio.level;
    // `SkillManager::UpdateMasteriesAllowed` opens the mastery slots of the level.
    g.skills.masteries_allowed = g
        .skills
        .masteries_allowed
        .max(gd_sim::skills::masteries_allowed(p.level) as u32);
    // Every spent attribute point goes into the bio (`BioStore::allocate`) on the base without them (a new
    // character's is the template's).
    let l = &rules.levels;
    let a = loadout.allocated;
    let [physique, cunning, spirit] =
        loadout
            .bio
            .unwrap_or([g.bio.physique, g.bio.cunning, g.bio.spirit]);
    g.bio.physique = physique + (a.physique as i32 * l.strength_increment) as f32;
    g.bio.cunning = cunning + (a.cunning as i32 * l.dexterity_increment) as f32;
    g.bio.spirit = spirit + (a.spirit as i32 * l.intelligence_increment) as f32;
    // Life and energy are the ones `CharacterBio::UpdateHealthAndMana` rebuilds from these attributes.
    if let Some(r) = db.get(gd_game_core::player::player_record(loadout.female)) {
        use gd_sim::attributes::CharAttr::*;
        let mut b = gd_sim::stats::BioStore::from_record(r);
        let original = [Physique, Cunning, Spirit, Life, Energy].map(|x| b.base.value[x as usize]);
        b.base.value[Physique as usize] = g.bio.physique;
        b.base.value[Cunning as usize] = g.bio.cunning;
        b.base.value[Spirit as usize] = g.bio.spirit;
        b.update_health_and_mana(&rules.rates, original);
        g.bio.health = b.base.value[Life as usize];
        g.bio.energy = b.base.value[Energy as usize];
    }
    g.info.money = progress.gold.min(u32::MAX as u64) as u32;
    // `Player::SaveNewFormatData` writes the current set (`GetAlternateConfig`).
    g.info.alternate_config = inv.alternate as u8;
    g.info.alternate_config_enabled = inv.alternate_enabled as u8;
    // A template whose inventory block has no data gets a fresh one, so the items are never dropped.
    if g.inventory.data.is_none() {
        g.inventory.data = new_character("", false, false, [0; 16], 0).inventory.data;
    }
    if let Some(d) = g.inventory.data.as_mut() {
        for (i, slot) in d.equipment.iter_mut().enumerate().take(12) {
            slot.item = inv.equipped[i].clone().unwrap_or_default();
            slot.attached = inv.is_attached(i) as u8;
        }
        // The inactive weapon set is flagged and detached (`EquipmentCtrl::SetAlternateEquipment`); a worn item
        // failing its requirements is detached too.
        d.use_alternate = inv.alternate as u8;
        for (set, w) in d.weapons.iter_mut().enumerate() {
            let active = (set == 1) == inv.alternate;
            w.flag = (!active) as u8;
            for k in 0..2 {
                let s = &mut w.slots[k];
                s.item = if active {
                    inv.equipped[12 + k].clone()
                } else {
                    inv.other_weapons[k].clone()
                }
                .unwrap_or_default();
                s.attached = (active && inv.is_attached(12 + k)) as u8;
            }
        }
        // An extra bag the template lacks is a new sack with block id 0. Empty bags too: the load takes the bag
        // count from the sacks.
        while d.sacks.len() < bags.len() {
            d.sacks.push(InventorySack {
                block_id: 0,
                temp_bool: 0,
                items: Vec::new(),
            });
        }
        for (b, sack) in d.sacks.iter_mut().enumerate() {
            if let Some(bag) = bags.get(b) {
                sack.items = bag
                    .items
                    .iter()
                    .map(|p| SackItem {
                        item: p.item.clone(),
                        x: p.x,
                        y: p.y,
                    })
                    .collect();
            }
        }
        // The load's unplaced items at their saved sack and cell, the homeless ones on the main bag's first cell.
        let last = d.sacks.len().saturating_sub(1);
        let extra = inv
            .unplaced
            .iter()
            .map(|u| (u.sack.min(last), u.x, u.y, &u.item))
            .chain(homeless.iter().map(|item| (0, 0, 0, *item)));
        for (b, x, y, item) in extra {
            if let Some(sack) = d.sacks.get_mut(b) {
                sack.items.push(SackItem {
                    item: item.clone(),
                    x,
                    y,
                });
            }
        }
    }
    for &(name, level) in &loadout.skills.skills {
        let active = !loadout.skills.inactive.contains(&name);
        match g
            .skills
            .skills
            .iter_mut()
            .find(|s| s.name.eq_ignore_ascii_case(name.as_str()))
        {
            Some(s) => {
                s.level = level;
                s.unk_205 = loadout.skills.locked.contains(&name) as u8;
                if let Some(u) = loadout.skills.unlock.get(&name) {
                    s.sublevel = *u;
                }
                if db
                    .get_sym(name)
                    .is_some_and(|r| gd_sim::skills::is_toggle(r.class))
                {
                    s.skill_active = active as u8;
                }
            }
            None => g.skills.skills.push(Skill {
                name: name.as_str().to_owned(),
                level,
                enabled: 1,
                unk_205: loadout.skills.locked.contains(&name) as u8,
                devotion_level: 0,
                devotion_experience: 0,
                sublevel: loadout.skills.unlock.get(&name).copied().unwrap_or(0),
                skill_active: (active
                    && db
                        .get_sym(name)
                        .is_some_and(|r| gd_sim::skills::is_toggle(r.class)))
                    as u8,
                skill_transition: 0,
                autocast_skill: String::new(),
                autocast_controller: String::new(),
            }),
        }
    }
    // `Player::WriteNewFormatHeader`: every save writes `GetClassTag`.
    g.header.class_tag = gd_sim::progress::class_tag(db, &loadout.skills);
    if let Some(d) = devotion {
        write_devotion(&mut g, d, loadout);
    }
    if let Some(u) = unlock {
        // 3 reads as 0 (`CompleteDifficulty`).
        if g.info.greatest_difficulty == 3 || (g.info.greatest_difficulty as usize) < u {
            g.info.greatest_difficulty = u as u8;
        }
    }
    g
}

/// Devotion points, shrine lists, stars (removed ones dropped), celestial
/// power levels and bindings.
fn write_devotion(g: &mut Gdc, d: &crate::devotion::DevotionState, loadout: &Loadout) {
    g.bio.devotion_points = d.points;
    g.bio.total_devotion = d.total;
    g.skills.devotion_reclamation_points_used = d.reclaimed;
    g.shrines.lists[d.difficulty.min(2)] = crate::devotion::shrine_lists(d);
    g.skills.skills.retain(|s| {
        let name = Sym::new(&s.name);
        d.data.locate(name).is_none() || loadout.skills.level(name) > 0
    });
    for s in &mut g.skills.skills {
        let name = Sym::new(&s.name);
        if let Some(&(level, xp)) = d.powers.get(&name) {
            s.devotion_level = level.max(1);
            s.devotion_experience = xp;
        } else if d.data.locate(name).is_some() {
            s.devotion_level = s.devotion_level.max(1);
        }
        match d
            .bindings
            .iter()
            .find(|b| b.item.is_none() && b.skill == name)
        {
            Some(b) => {
                s.autocast_skill = b.power.as_str().to_owned();
                s.autocast_controller = b.controller.clone();
            }
            None => {
                s.autocast_skill.clear();
                s.autocast_controller.clear();
            }
        }
    }
    // An item skill instance's binding is on the save's item skill list; a learned skill's is on its entry above.
    let items = gd_game_core::player::bound_item_skills(
        g,
        &loadout.worn_item_skills,
        &loadout.item_skill_cache,
        |s, src| {
            d.bindings
                .iter()
                .find(|b| b.item.as_ref() == Some(src) && b.skill == s)
                .map(|b| (b.power.as_str().to_owned(), b.controller.clone()))
        },
    );
    g.skills.item_skills = items;
}

/// The hotbar's slots go into their set's bar (`PlayerHotSlotCtrl`); an unchanged skill or scroll keeps its
/// fields. A skill put on the bar is a plain skill slot (`is_item_skill` 0, no item, location 0).
fn write_hotbar(g: &mut Gdc, db: &gd_formats::vfs::Database, set: i32, slots: &[Option<Sym>]) {
    use gd_formats::save::gdc::{HotSlot, HotSlotBar};
    let per = g.ui.slots_per_bar.max(slots.len() as u32) as usize;
    // One bar per skill set, keyed by its set id (`PlayerHotSlotCtrl::WriteProperties`); the default set is the
    // first bar.
    let i = match g.ui.bars.iter().position(|b| b.id == set as u32) {
        Some(i) => i,
        None if set == 0 && !g.ui.bars.is_empty() => 0,
        None => {
            g.ui.bars.push(HotSlotBar {
                id: set as u32,
                slots: Vec::new(),
            });
            g.ui.bars.len() - 1
        }
    };
    let bar = &mut g.ui.bars[i];
    while bar.slots.len() < per {
        bar.slots.push(HotSlot::Empty);
    }
    for (i, want) in slots.iter().enumerate() {
        let cur = &mut bar.slots[i];
        let Some(w) = want else {
            *cur = HotSlot::Empty;
            continue;
        };
        let w = w.as_str();
        let new = match crate::hotbar::option_kind(db, w) {
            crate::hotbar::OptionKind::HealthPotion => HotSlot::Plain(2),
            crate::hotbar::OptionKind::EnergyPotion => HotSlot::Plain(3),
            crate::hotbar::OptionKind::Evade => HotSlot::Plain(5),
            crate::hotbar::OptionKind::Scroll => {
                if matches!(&*cur, HotSlot::Scroll { a, .. } if a.eq_ignore_ascii_case(w)) {
                    continue;
                }
                let r = db.get(w);
                let s = |k: &str| r.as_ref().and_then(|r| r.str(k)).unwrap_or("").to_owned();
                HotSlot::Scroll {
                    a: w.to_owned(),
                    b: s("bitmapButtonUp"),
                    c: s("bitmapButtonDown"),
                    label: String::new(),
                }
            }
            crate::hotbar::OptionKind::Skill => {
                if matches!(&*cur, HotSlot::Skill { skill, .. } if skill.eq_ignore_ascii_case(w)) {
                    continue;
                }
                HotSlot::Skill {
                    skill: w.to_owned(),
                    is_item_skill: 0,
                    item: String::new(),
                    equip_location: 0,
                }
            }
        };
        *cur = new;
    }
}

/// `map.dat`'s `spawnCoords` (`Player::GetClosestRespawnPoint`): the player's rotation, at the current respawn
/// point when it is known, else at the player's own position; None outside every region (the engine's
/// `streamSpawnCoords` false).
pub fn spawn_coords(
    map: &gd_formats::map::MapFile,
    player: &Transform,
    respawn: Option<Vec3>,
) -> Option<WorldCoords> {
    let at = respawn.unwrap_or(player.translation);
    let i = region_at(map, at)?;
    let r = &map.regions[i];
    Some(WorldCoords {
        // The engine's Mat3 rows = ECS columns.
        rotation: Mat3::from_quat(player.rotation).to_cols_array(),
        position: (at - region_origin(r)).to_array(),
        region: r.id,
    })
}

/// Where a `map.dat` spawn is in the world; None when its region is not in the map.
pub fn spawn_position(map: &gd_formats::map::MapFile, dat: &MapDat) -> Option<Vec3> {
    let s = dat.spawn.as_ref()?;
    let r = map.regions.iter().find(|r| r.id == s.region)?;
    Some(region_origin(r) + Vec3::from(s.position))
}

/// `GD_START`, taken before [`player_start`]: with x,z the y is taken from the ground once loaded; with x,y,z
/// the ground below y + 2. Other lengths: no start.
#[cfg(feature = "dev")]
pub fn start_hook(hook: &[f32]) -> Option<Vec3> {
    match *hook {
        [x, z] => Some(Vec3::new(x, 100.0, z)),
        [x, y, z] => Some(Vec3::new(x, y + 2.0, z)),
        _ => None,
    }
}

/// Where the player starts a session (None: a new character on a map without a spawn point).
pub fn player_start(
    map: &gd_formats::map::MapFile,
    groups: &gd_formats::map::sector::InstanceGroups,
    map_spawn: Option<Vec3>,
    loaded: Option<&Gdc>,
    choice: &gd_game_core::session::Choice,
) -> Option<Vec3> {
    let Some(ch) = loaded else { return map_spawn };
    // `Game::LoadModMap`: `map.dat`'s spawn when its region is in the map, else the map's spawn point.
    let diff = ch.info.difficulty();
    if let Some(dat) = choice.read_map_dat(diff) {
        let p = spawn_position(map, &dat)
            .or(map_spawn)
            .unwrap_or(Vec3::ZERO);
        info!("player start {p:?} (map.dat)");
        return Some(p);
    }
    // PORT: a save without `map.dat` (the engine fails such a load) starts at its current respawn point
    // (`Player::GetClosestRespawnPoint`: the uid's instance-group entity data), else the map's spawn point.
    let want = gd_formats::map::uid_words(&ch.respawns.current[diff]);
    let found = groups
        .entity_data(&want)
        .and_then(|e| e.world)
        .map(Vec3::from);
    let p = found.or(map_spawn).unwrap_or(Vec3::ZERO);
    info!(
        "player start {p:?} (respawn point {})",
        if found.is_some() {
            "found"
        } else {
            "missing, using map spawn"
        }
    );
    Some(p)
}

/// The session's `map.dat` (`Game::SaveCharacter`). PORT: without the map layout (headless) the spawn is left
/// out, as the engine does for a position outside every region.
pub fn write_map_dat(
    choice: &gd_game_core::session::Choice,
    layout: Option<&MapLayout>,
    player: Option<&Transform>,
    respawn: Option<Vec3>,
) -> MapDat {
    let spawn = layout
        .zip(player)
        .and_then(|(l, t)| spawn_coords(&l.0, t, respawn));
    MapDat::new(choice.map_path(), choice.mod_name(), spawn)
}

pub(crate) fn write(path: &str, bytes: &[u8]) -> anyhow::Result<()> {
    // Write then rename: a crash never leaves half a save.
    let tmp = stage(path, bytes)?;
    anvil_platform::fs::rename(&tmp, path)?;
    Ok(())
}

/// [`write`]'s first half: `bytes` in the temp file beside `path`, which the caller renames over `path`.
fn stage(path: &str, bytes: &[u8]) -> anyhow::Result<String> {
    anyhow::ensure!(
        !path.contains(LIVE_SAVES),
        "refusing to write into the game's save folder: {path}"
    );
    if let Some(d) = anvil_platform::path::parent(path) {
        anvil_platform::fs::create_dir_all(d)?;
    }
    let tmp = anvil_platform::path::with_extension(path, "tmp");
    anvil_platform::fs::write(&tmp, bytes)?;
    Ok(tmp)
}

/// Writes the account-wide `file` into the session's shared folder, unless this session could not read it and
/// could not set it aside (`stash::SharedFiles`).
pub(crate) fn write_shared(
    shared: &gd_game_core::stash::SharedFiles,
    choice: &gd_game_core::session::Choice,
    save_dir: &SaveDir,
    file: Shared,
    bytes: &[u8],
) -> anyhow::Result<()> {
    match shared_target(shared, choice, save_dir, file) {
        Some(path) => write(&path, bytes),
        None => Ok(()),
    }
}

/// The `reagents.gst` write target and encoded bytes (`GameEngine::AddItemToReagents` /
/// `WriteReagents`), None (logged) for a store the save leaves as it is. The header's entry count is
/// brought up to date, as every save does.
fn reagents_save(
    shared: &gd_game_core::stash::SharedFiles,
    choice: &gd_game_core::session::Choice,
    save_dir: &SaveDir,
    materials: &gd_formats::save::gst::Reagents,
) -> Option<(String, anyhow::Result<Vec<u8>>)> {
    let path = shared_target(shared, choice, save_dir, Shared::Reagents)?;
    let mut m = materials.clone();
    m.count = m.entries.len() as u32;
    Some((path, m.encode()))
}

/// Writes `reagents.gst` at once: `GameEngine::AddItemToReagents` (reached by
/// `PlayerInventoryCtrl::DepositReagents`) writes the shared file when the materials change, not only
/// at the next save. [`gd_game_core::stash::SharedFiles::accepts`] guards the write like every save.
pub(crate) fn write_reagents(
    shared: &gd_game_core::stash::SharedFiles,
    choice: &gd_game_core::session::Choice,
    save_dir: &SaveDir,
    materials: &gd_formats::save::gst::Reagents,
) {
    let Some((path, bytes)) = reagents_save(shared, choice, save_dir, materials) else {
        return;
    };
    if let Err(e) = bytes.and_then(|b| write(&path, &b)) {
        error!("save: reagents: {e:#}");
    }
}

/// Writes the material storage after the frame's [`gd_game_core::stash::DepositReagents`]
/// (`PlayerInventoryCtrl::DepositReagents` → `GameEngine::AddItemToReagents`), before any save of the
/// frame so a full save never stages an older store.
fn persist_reagents(
    mut msgs: MessageReader<gd_game_core::stash::DepositReagents>,
    stash: Res<gd_game_core::stash::Stash>,
    (shared, choice, save_dir): (
        Res<gd_game_core::stash::SharedFiles>,
        Res<gd_game_core::session::Choice>,
        Res<SaveDir>,
    ),
) {
    if msgs.read().count() == 0 {
        return;
    }
    write_reagents(&shared, &choice, &save_dir, &stash.materials);
}

/// Where [`write_shared`] writes `file`; None (logged) for a file it leaves as it is.
fn shared_target(
    shared: &gd_game_core::stash::SharedFiles,
    choice: &gd_game_core::session::Choice,
    save_dir: &SaveDir,
    file: Shared,
) -> Option<String> {
    let path = choice.shared_file(save_dir, file);
    if !shared.writable(&path) {
        error!("save: {path} was unreadable at load and is not written");
        return None;
    }
    Some(path)
}

/// Save now (F5, and when the window closes).
#[derive(Message, Clone, Copy, Debug)]
pub struct SaveRequest;

/// A new character's file before anything of the session is in it, rolled once by `session::begin`: every save
/// of the session builds on it, so the character keeps one identity (the engine creates the player object once,
/// `Game::CreatePlayer`).
#[derive(Resource)]
pub struct NewCharacter(pub Gdc);

impl NewCharacter {
    pub fn roll(choice: &gd_game_core::session::Choice) -> Self {
        let mut uid = [0u8; 16];
        uid.iter_mut().for_each(|b| *b = gd_game_core::rng::u8(..));
        let mut g = new_character(
            &choice.name,
            choice.female,
            choice.hardcore,
            uid,
            gd_game_core::rng::u32(..),
        );
        // `Game::CreatePlayer`: `Player::SetIsInMainQuest(modName empty)`.
        g.info.is_in_main_quest = choice.mod_name().is_empty() as u8;
        Self(g)
    }
}

/// The menu's Create Character Accept (`DifficultyWindow::HandleButton`): rolls the character, sets its
/// difficulty byte as [`crate::session::begin`] does, and writes `player.gdc` into the character's folder. An
/// existing folder is refused: the menu's name check only sees characters whose file parses.
pub fn create_character(
    save_dir: &SaveDir,
    choice: &gd_game_core::session::Choice,
    difficulty: usize,
    veteran: bool,
) -> anyhow::Result<(String, Gdc)> {
    let mut g = NewCharacter::roll(choice).0;
    // No challenge in the Crucible.
    let mode = gd_rules::mode::Mode::new(difficulty, veteran && choice.survival.is_none());
    g.info.last_difficulty = gd_game_core::session::last_difficulty(mode, choice);
    // `Player::GetHasBeenInGame`: its first entry gets the intro, the new-character time of day and tutorial
    // page 7; the session's saves set the flag.
    g.info.has_been_in_game = 0;
    let dir = choice.player_folder(save_dir, &g.header.name, g.info.is_in_main_quest != 0);
    anyhow::ensure!(!anvil_platform::fs::exists(&dir), "{dir} already exists");
    let path = pj(&dir, "player.gdc");
    g.encode().and_then(|b| write(&path, &b))?;
    Ok((path, g))
}

/// `Player::kAutoSavePeriod` (60000 ms).
pub const AUTOSAVE_PERIOD: f32 = 60.0;

/// The player's autosave (`Player::UpdateSelf` / `Player::AutoSave`): a dirty flag and a countdown
/// ([`AUTOSAVE_PERIOD`]) that runs only while the flag is set; at 0 it saves if autosave is on, saving is enabled
/// (`devotion::save_disabled` / `cauldron::save_disabled`) and the player is the main one, then resets the
/// countdown and clears the flag, saved or not. A manual save leaves both alone.
///
/// The flag's setters: an item given to or leaving the character, a riftgate / respawn point found, a devotion
/// shrine restored or discovered, a quest update or token, a dye, a rename or death reset. [`autosave`] watches
/// for those: the inventory contents (an item picked up and put back is no change; a dye is used up), the
/// riftgate / respawn and shrine lists growing, the story's token count growing and its `ObjectiveSatisfied` /
/// `QuestTaskCompleted` effects (`OnQuestUpdated`). No stock record is a `StaticMarker`, so map markers never
/// set it.
///
/// PORT: a hook-started session (`GD_NAME` / `GD_SAVE`) writes a new character on its first frame with a player
/// (`Player::ForceSave`: flag set, countdown 1 ms, [`AutoSave::created`]); the menu writes it at creation.
#[derive(Resource)]
pub struct AutoSave {
    pub dirty: bool,
    /// Seconds left while dirty.
    pub countdown: f32,
    /// What [`autosave`] saw last frame (inventory contents hash, riftgates + respawns, restored + discovered
    /// shrines; None while that state does not exist yet); None before its first look.
    seen: Option<[Option<u64>; 3]>,
    /// The `Inventory::version` the contents hash was taken at.
    version: u64,
    /// The story's token count last frame (None: no story yet; one appearing is no change).
    tokens: Option<usize>,
}

impl Default for AutoSave {
    fn default() -> Self {
        Self {
            dirty: false,
            countdown: AUTOSAVE_PERIOD,
            seen: None,
            version: 0,
            tokens: None,
        }
    }
}

impl AutoSave {
    /// A new character's session: saved on its first frame (`Player::ForceSave`: flag set,
    /// countdown 1 ms).
    pub fn created() -> Self {
        Self {
            dirty: true,
            countdown: 0.001,
            ..Self::default()
        }
    }
}

fn contents_hash(inv: &Inventory) -> u64 {
    use core::hash::{Hash, Hasher};
    let mut h = anvil_platform::collections::hasher();
    for (b, sack) in inv.bags.iter().enumerate() {
        for p in &sack.items {
            (b, p.x, p.y, &p.item).hash(&mut h);
        }
    }
    inv.equipped.hash(&mut h);
    inv.other_weapons.hash(&mut h);
    inv.held.hash(&mut h);
    h.finish()
}

/// [`AutoSave`]'s per-frame part of `Player::UpdateSelf`.
#[allow(clippy::too_many_arguments)] // the engine system params
pub fn autosave(
    time: Res<Time>,
    mut auto: ResMut<AutoSave>,
    inv: Res<Inventory>,
    travel: Option<Res<crate::riftgates::TravelState>>,
    devotion: Option<Res<crate::devotion::DevotionState>>,
    shrine: Res<crate::devotion::ShrineWindow>,
    potions: Res<crate::cauldron::PotionWindow>,
    mut save: MessageWriter<SaveRequest>,
    mut quests: MessageReader<gd_game_core::story::StoryEffect>,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
) {
    let quest_updated = quests
        .read()
        .filter(|e| {
            matches!(
                e.0,
                gd_story::story::Effect::ObjectiveSatisfied { .. }
                    | gd_story::story::Effect::QuestTaskCompleted { .. }
            )
        })
        .count()
        > 0;
    let tokens = rt.map(|rt| rt.story.player.tokens.len());
    let token_added = matches!((auto.tokens, tokens), (Some(a), Some(b)) if b > a);
    auto.tokens = tokens;
    if quest_updated || token_added {
        auto.dirty = true;
    }
    let contents = match auto.seen {
        Some([c, ..]) if auto.version == inv.version => c,
        _ => Some(contents_hash(&inv)),
    };
    auto.version = inv.version;
    let now = [
        contents,
        travel
            .as_ref()
            .map(|t| (t.teleports.len() + t.respawns.len()) as u64),
        devotion
            .as_ref()
            .map(|d| (d.restored.len() + d.discovered.len()) as u64),
    ];
    // A list that appears (its `init_*` ran) is not a change.
    if let Some(seen) = auto.seen
        && seen
            .iter()
            .zip(&now)
            .any(|(a, b)| a.is_some() && b.is_some() && a != b)
    {
        auto.dirty = true;
    }
    auto.seen = Some(now);
    if !auto.dirty {
        return;
    }
    auto.countdown -= time.delta_secs();
    if auto.countdown > 0.0 {
        return;
    }
    if !crate::devotion::save_disabled(&shrine) && !crate::cauldron::save_disabled(&potions) {
        save.write(SaveRequest);
    }
    auto.countdown = AUTOSAVE_PERIOD;
    auto.dirty = false;
}

#[allow(clippy::too_many_arguments)] // the engine system params
#[inline(never)]
pub fn save_game(
    mut requests: MessageReader<SaveRequest>,
    #[cfg(feature = "dev")] (hooks, time, mut since, shrine, potions): (
        Res<gd_game_core::hooks::Hooks>,
        Res<Time>,
        Local<f32>,
        Res<crate::devotion::ShrineWindow>,
        Res<crate::cauldron::PotionWindow>,
    ),
    // Option: the save writes whatever exists; the player-state ones are checked together, the others (stash,
    // factions, fog, ...) are written only when present.
    loaded: Option<Res<LoadedCharacter>>,
    progress: Option<Res<PlayerProgress>>,
    inv: Option<Res<Inventory>>,
    rules: Option<Res<gd_game_core::rules::CombatRules>>,
    players: Query<
        (
            &Loadout,
            Option<&gd_game_core::casting::Caster>,
            Option<&Transform>,
        ),
        With<Player>,
    >,
    mut story: Option<NonSendMut<gd_game_core::story::StoryRuntime>>,
    travel: Option<Res<crate::riftgates::TravelState>>,
    stash: Option<Res<gd_game_core::stash::Stash>>,
    factions: Option<Res<crate::factions::PlayerFactions>>,
    devotion: Option<Res<crate::devotion::DevotionState>>,
    unlock: Option<Res<gd_game_core::session::DifficultyUnlock>>,
    (
        counts,
        died,
        data,
        fog,
        (choice, game_mode),
        illusions,
        (loot_filter, compass),
        save_dir,
        lore,
        tutorials,
        waypoints,
        layout,
        new_character,
        reclaim,
        boxed,
        shared,
    ): (
        Res<crate::play_stats::PlayCounts>,
        Query<(), (With<Player>, Added<gd_game_core::combat::Dead>)>,
        Res<gd_game_core::data::GameData>,
        Option<Res<crate::fog::FogOfWar>>,
        (
            Res<gd_game_core::session::Choice>,
            Res<gd_game_core::session::GameMode>,
        ),
        Option<Res<crate::illusion::Illusions>>,
        (
            Option<Res<crate::loot_filter::LootFilter>>,
            Option<Res<crate::compass::CompassMode>>,
        ),
        Res<SaveDir>,
        Option<Res<crate::lore::LoreCodex>>,
        Option<Res<crate::tutorials::TutorialPages>>,
        Option<Res<crate::riftgates::WaypointIndex>>,
        Option<Res<MapLayout>>,
        Option<Res<NewCharacter>>,
        Option<Res<crate::reclamation::SkillReclamation>>,
        Res<BoxedItems>,
        Res<gd_game_core::stash::SharedFiles>,
    ),
) {
    #[cfg(feature = "dev")]
    let auto = {
        *since += time.delta_secs();
        hooks.session.autosave_secs.is_some_and(|s| *since >= s)
            && !crate::devotion::save_disabled(&shrine)
            && !crate::cauldron::save_disabled(&potions)
    };
    #[cfg(not(feature = "dev"))]
    let auto = false;

    let requested = requests.read().count() > 0;
    let hardcore_death =
        !died.is_empty() && gd_game_core::session::is_hardcore(loaded.as_deref(), &choice);
    if !requested && !auto && !hardcore_death {
        return;
    }
    #[cfg(feature = "dev")]
    {
        *since = 0.0;
    }
    let (Some(progress), Some(inv), Some(rules), Some((loadout, caster, player_at))) =
        (progress, inv, rules, players.single())
    else {
        warn!("save: no player yet");
        return;
    };
    let template = match (&loaded, &new_character) {
        (Some(l), _) => &l.0,
        (None, Some(n)) => &n.0,
        (None, None) => {
            warn!("save: no session character");
            return;
        }
    };
    let mut g = build_gdc(
        template,
        &progress,
        loadout,
        &inv,
        &rules.0,
        travel.as_deref(),
        stash.as_deref(),
        factions.as_deref(),
        devotion.as_deref(),
        unlock.map(|u| u.0),
        data.db,
        &boxed.0,
    );
    g.info.last_difficulty = gd_game_core::session::last_difficulty(game_mode.0, &choice);
    // `Player::SetHasBeenInGame`.
    g.info.has_been_in_game = 1;
    if let Some(c) = caster {
        for (set, page) in c.pages() {
            write_hotbar(
                &mut g,
                data.db,
                set,
                &crate::weapon_sets::save_order(page, inv.alternate),
            );
        }
    }
    if let Some(r) = &reclaim {
        g.skills.skill_reclamation_points_used = r.used;
    }
    if let Some(l) = &lore {
        g.notes.notes = l.notes.clone();
    }
    if let Some(t) = &tutorials {
        g.tutorials.pages = t.pages.clone();
    }
    counts.apply(&mut g.stats);
    // The Crucible's records.
    if let Some(rt) = story.as_mut() {
        let st = &mut rt.story;
        st.game.survival.merge_records();
        let sv = &st.game.survival;
        g.info.greatest_survival_difficulty = sv.greatest_difficulty;
        g.stats.survival_greatest_wave = sv.greatest_wave;
        g.stats.survival_greatest_score = sv.greatest_score;
        g.stats.survival_defenses_built = sv.defenses_built;
        g.stats.survival_powerups_activated = sv.power_ups;
        g.info.current_tribute = st.player.tribute;
        g.stats.difficulty_skip = st.player.difficulty_skip;
        // A Crucible session's tokens are the character's survival vector of this difficulty.
        if choice.survival.is_some() {
            let d = g.info.difficulty();
            crate::survival::store_tokens(&mut g, d, &st.player.tokens);
        }
    }
    if let Some(f) = &loot_filter {
        g.info.loot_filters = f.to_save();
        g.info.loot_filter_count = g.info.loot_filters.len() as u32;
    }
    if let Some(c) = &compass {
        g.info.compass_state = c.0;
    }
    let dir = choice.player_folder(&save_dir, &g.header.name, g.info.is_in_main_quest != 0);
    let mut failed: Vec<String> = Vec::new();
    let mut attempt = |what: &str, r: anyhow::Result<()>| match r {
        Ok(()) => true,
        Err(e) => {
            error!("save: {what}: {e:#}");
            failed.push(what.to_owned());
            false
        }
    };
    if let Some(i) = &illusions {
        attempt(
            "transmutes",
            i.file
                .encode()
                .and_then(|b| write_shared(&shared, &choice, &save_dir, Shared::Transmutes, &b)),
        );
    }
    // The files an item moves between: the stores, then the character, all staged before any is renamed in.
    let mut items: Vec<(&str, String, anyhow::Result<Vec<u8>>)> = Vec::new();
    if let Some(s) = &stash {
        let mut t = s.transfer_file.clone();
        t.sacks = gd_game_core::stash::to_sacks(
            &s.transfer_file.sacks,
            &s.transfer,
            s.unplaced.iter().filter(|(t, _)| *t).map(|(_, u)| u),
        );
        // `GameEngine::WritePlayerTransfer`: every write names the session's mod (none in the Crucible) and the
        // loaded expansions.
        t.mod_name = match choice.game_mode() {
            1 => String::new(),
            _ => choice.mod_name().to_owned(),
        };
        t.expansion_status = gd_game_core::stash::LOADED_EXPANSIONS;
        // `reagents.gst` is also written at once after a deposit ([`write_reagents`]).
        if let Some((path, bytes)) = reagents_save(&shared, &choice, &save_dir, &s.materials) {
            items.push(("reagents", path, bytes));
        }
        for (what, file, bytes) in [
            ("transfer stash", Shared::Transfer, t.encode()),
            ("formulas", Shared::Formulas, s.formulas.encode()),
        ] {
            if let Some(path) = shared_target(&shared, &choice, &save_dir, file) {
                items.push((what, path, bytes));
            }
        }
    }
    items.push(("player.gdc", pj(&dir, "player.gdc"), g.encode()));
    let mut staged = Vec::new();
    let mut all_staged = true;
    for (what, path, bytes) in items {
        match bytes.and_then(|b| stage(&path, &b)) {
            Ok(tmp) => staged.push((what, tmp, path)),
            Err(e) => all_staged &= attempt(what, Err(e)),
        }
    }
    if !all_staged {
        for (_, tmp, _) in &staged {
            if let Err(e) = anvil_platform::fs::remove_file(tmp) {
                warn!("save: {tmp}: {e}");
            }
        }
        error!(
            "save failed: an item store or the character was not written, so all of them keep the last save"
        );
        return;
    }
    for (what, tmp, path) in staged {
        attempt(
            what,
            anvil_platform::fs::rename(&tmp, &path).map_err(Into::into),
        );
    }
    let map_folder = pj(&dir, &choice.map_folder());
    // `Player::GetClosestRespawnPoint`: the current respawn point's uid looked up in the instance-group entity
    // data (the map-wide waypoint index); the player's own position when it is not found (or not built yet).
    let respawn = travel
        .as_ref()
        .and_then(|t| t.current)
        .and_then(|u| waypoints.as_ref()?.0.get(&u).map(|p| p.pos));
    let map_dat = write_map_dat(&choice, layout.as_deref(), player_at, respawn);
    attempt(
        "map.dat",
        map_dat.encode().and_then(|b| {
            write(
                &pj(
                    &pj(&map_folder, DIFFICULTY_DIRS[g.info.difficulty()]),
                    "map.dat",
                ),
                &b,
            )
        }),
    );
    if let Some(f) = &fog {
        let out = pj(&map_folder, crate::fog::FogOfWar::dir_name(f.difficulty));
        let path = pj(&out, "map.fow");
        if shared.writable(&path) {
            attempt(
                "map.fow",
                f.to_fow().encode().and_then(|b| write(&path, &b)),
            );
        } else {
            error!("save: {path} was unreadable at load and is not written");
        }
    }
    if let Some(rt) = &story {
        let s = &rt.story;
        let current = s.difficulty();
        let src_folder = choice.save_file(&choice.map_folder());
        for (d, name) in DIFFICULTY_DIRS.iter().enumerate() {
            let read = |f: &str| {
                src_folder
                    .as_ref()
                    .and_then(|p| anvil_platform::fs::read(&pj(&pj(p, name), f)).ok())
            };
            let q_tpl =
                read("quests.gdd").and_then(|b| gd_formats::save::gdd::Quests::parse(&b).ok());
            // Another difficulty's file: only where the character has one or holds state of it.
            if d != current && q_tpl.is_none() && !s.has_quest_state(d) {
                continue;
            }
            let out = pj(&map_folder, name);
            let mut quests = s.save_quests(d, q_tpl.as_ref());
            // PORT: the arena's `quests.gdd` carries no tokens (they are in `player.gdc`, shared by the arenas).
            if choice.survival.is_some() {
                quests.tokens.clear();
            }
            let path = pj(&out, "quests.gdd");
            if shared.writable(&path) {
                attempt(
                    &format!("{name}/quests.gdd"),
                    quests.encode().and_then(|b| {
                        if d != current && anvil_platform::fs::read(&path).is_ok_and(|old| old == b)
                        {
                            return Ok(());
                        }
                        write(&path, &b)
                    }),
                );
            } else {
                error!("save: {path} was unreadable at load and is not written");
            }
            if d == current {
                let c_tpl = read("conversations.gdd")
                    .and_then(|b| gd_formats::save::gdd::Conversations::parse(&b).ok());
                let path = pj(&out, "conversations.gdd");
                if shared.writable(&path) {
                    attempt(
                        &format!("{name}/conversations.gdd"),
                        s.save_conversations(c_tpl.as_ref())
                            .encode()
                            .and_then(|b| write(&path, &b)),
                    );
                } else {
                    error!("save: {path} was unreadable at load and is not written");
                }
            }
        }
    }
    if failed.is_empty() {
        info!("saved {}", pj(&dir, "player.gdc"));
    } else {
        error!("save failed: {} not written", failed.join(", "));
    }
}

#[derive(crate::prelude::SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SaveStage {
    Save,
}

/// Hotbar 0 of a new character: `(slot, type)` with type 0 = default weapon attack,
/// otherwise a `HotSlot::Plain` type (2/3 health/mana potion, 5 evade).
const NEW_HOTBAR: [(usize, u32); 6] = [(10, 0), (11, 0), (24, 2), (25, 3), (26, 0), (46, 5)];

/// Hotbar 0 of a new character ([`NEW_HOTBAR`]).
pub fn new_hotbar() -> Vec<gd_formats::save::gdc::HotSlot> {
    use gd_formats::save::gdc::HotSlot;
    let mut hotbar = vec![HotSlot::Empty; 47];
    for (i, ty) in NEW_HOTBAR {
        hotbar[i] = if ty == 0 {
            HotSlot::Skill {
                skill: "records/skills/default/defaultweaponattack.dbr".into(),
                is_item_skill: 0,
                item: String::new(),
                equip_location: 0,
            }
        } else {
            HotSlot::Plain(ty)
        };
    }
    hotbar
}

/// A level-1 character as the game writes it after creating it and loading it once. Differences:
/// - The starting armour/weapon are rolled on first load; the port's inventory replaces them when saving. Item
///   seeds here derive from `seed`.
/// - The starting necklace is given by the story on first load (`GiveItem`).
/// - `sex` is 1 for male, 0 for female. `texture` is the record's `playerTextures` entry
///   (`Player::PickNewTexture`); `femalepc01.dbr` has none, so a female keeps the empty string.
pub fn new_character(
    name: &str,
    female: bool,
    hardcore: bool,
    uid: gd_formats::save::gdc::Uid,
    seed: u32,
) -> Gdc {
    use gd_formats::save::gdc::*;
    use gd_formats::save::item::StashSack;
    let mut rng = seed ^ 0x9E37_79B9;
    let mut roll = || {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        rng
    };
    let gear = |seed: u32, base: &str| EquipSlot {
        item: Item {
            base_name: base.into(),
            seed,
            stack_count: 1,
            ..Item::default()
        },
        attached: 1,
    };
    let empty = |seed: u32| EquipSlot {
        item: Item {
            seed,
            stack_count: 1,
            ..Item::default()
        },
        attached: 0,
    };

    let chest = gear(roll(), "records/items/geartorso/a00_torso003.dbr");
    let legs = gear(roll(), "records/items/gearlegs/a00_legs01.dbr");
    let legs_seed = legs.item.seed;
    let mut equipment = vec![empty(0), empty(0), chest, legs];
    equipment.extend((0..8).map(|_| empty(legs_seed)));
    let weapons = [
        WeaponSet {
            flag: 0,
            slots: [
                gear(roll(), "records/items/gearweapons/blunt1h/a00_blunt001.dbr"),
                gear(roll(), "records/items/gearweapons/shields/a00_shield01.dbr"),
            ],
        },
        WeaponSet {
            flag: 1,
            slots: [empty(0), empty(0)],
        },
    ];

    let per_diff = || PerDifficultyStats {
        greatest_monster_killed_name: String::new(),
        greatest_monster_killed_level: 0,
        greatest_monster_killed_life_and_mana: 0,
        last_monster_hit: String::new(),
        last_monster_hit_by: String::new(),
    };
    let hotbar = new_hotbar();

    Gdc {
        seed,
        header: Header {
            version: 2,
            name: name.into(),
            sex: u8::from(!female),
            class_tag: String::new(),
            level: 1,
            hardcore: u8::from(hardcore),
            expansion_status: 7,
        },
        data_version: 8,
        uid,
        info: CharacterInfo {
            version: 5,
            is_in_main_quest: 1,
            has_been_in_game: 1,
            last_difficulty: 0,
            greatest_difficulty: 0,
            money: 0,
            greatest_survival_difficulty: 0,
            current_tribute: 0,
            compass_state: 3,
            skill_window_show_help: 1,
            alternate_config: 0,
            alternate_config_enabled: 0,
            texture: if female {
                ""
            } else {
                "creatures/pc/hero02.tex"
            }
            .into(),
            loot_filter_count: 42,
            loot_filters: NEW_LOOT_FILTERS.to_vec(),
        },
        bio: Bio {
            version: 8,
            level: 1,
            experience: 0,
            attribute_points: 0,
            skill_points: 0,
            devotion_points: 0,
            total_devotion: 0,
            physique: 50.0,
            cunning: 50.0,
            spirit: 50.0,
            health: 250.0,
            energy: 250.0,
        },
        inventory: Inventory {
            version: 11,
            data: Some(InventoryData {
                focused: 0,
                selected: 0,
                sacks: vec![InventorySack {
                    block_id: 0,
                    temp_bool: 0,
                    items: Vec::new(),
                }],
                use_alternate: 0,
                equipment,
                weapons,
            }),
        },
        stash: Stash {
            version: 11,
            sacks: vec![StashSack {
                block_id: 0,
                width: 0,
                height: 0,
                items: Vec::new(),
                unk: [0; 4],
                name: String::new(),
            }],
        },
        respawns: Respawns {
            version: 1,
            lists: Default::default(),
            current: [[0; 16]; 3],
        },
        teleports: UidLists {
            version: 1,
            lists: Default::default(),
        },
        markers: UidLists {
            version: 1,
            lists: Default::default(),
        },
        shrines: Shrines {
            version: 2,
            lists: [
                [Vec::new(), Vec::new()],
                [Vec::new(), Vec::new()],
                [Vec::new(), Vec::new()],
            ],
        },
        skills: Skills {
            version: 8,
            skills: NEW_SKILLS
                .iter()
                .map(|&(name, level, enabled, unk_205)| Skill {
                    name: format!("{SKILL_DIR}{name}"),
                    level,
                    enabled,
                    unk_205,
                    devotion_level: 0,
                    devotion_experience: 0,
                    sublevel: 0,
                    skill_active: 0,
                    skill_transition: 0,
                    autocast_skill: String::new(),
                    autocast_controller: String::new(),
                })
                .collect(),
            masteries_allowed: 0,
            skill_reclamation_points_used: 0,
            devotion_reclamation_points_used: 0,
            item_skills: Vec::new(),
            extra_skills: Vec::new(),
        },
        notes: Notes {
            version: 1,
            notes: Vec::new(),
        },
        factions: Factions {
            version: 5,
            current: 0,
            factions: NEW_FACTION_VALUES
                .iter()
                .map(|&value| Faction {
                    modified: 0,
                    unlocked: 0,
                    value,
                    positive_boost: 0.0,
                    negative_boost: 0.0,
                })
                .collect(),
        },
        ui: UiSettings {
            version: 7,
            unk1: 0,
            unk2: 0,
            unk3: 0,
            slots: (0..5)
                .map(|i| UiSlot {
                    a: String::new(),
                    b: String::new(),
                    flag: u8::from(i == 0),
                })
                .collect(),
            slots_per_bar: 47,
            bars: vec![HotSlotBar {
                id: 0,
                slots: hotbar,
            }],
            camera_distance: 36.0,
        },
        tutorials: Tutorials {
            version: 1,
            pages: vec![7, 69],
        },
        stats: PlayStats {
            version: 12,
            play_time: 0,
            deaths: 0,
            kills: 0,
            experience_from_kills: 0,
            health_potions_used: 0,
            mana_potions_used: 0,
            max_level: 1,
            hits_received: 0,
            hits_inflicted: 0,
            crits_inflicted: 0,
            crits_received: 0,
            greatest_damage_inflicted: 0.0,
            per_difficulty: vec![per_diff(), per_diff(), per_diff()],
            champion_kills: 0,
            last_hit: 0.0,
            last_hit_by: 0.0,
            greatest_damage_received: 0.0,
            hero_kills: 0,
            items_crafted: 0,
            relics_crafted: 0,
            transcendent_relics_crafted: 0,
            mythical_relics_crafted: 0,
            shrines_restored: 0,
            one_shot_chests_opened: 0,
            lore_notes_collected: 0,
            boss_kills: [0; 3],
            survival_greatest_wave: 0,
            survival_greatest_score: 0,
            survival_defenses_built: 0,
            survival_powerups_activated: 0,
            skill_stats: Vec::new(),
            endless_souls: 0,
            endless_essence: 0,
            difficulty_skip: 0,
            ultimate_veteran_boss_kills: 0,
            hidden_chests_opened: 0,
            player_u4901: 0,
            player_u4902: 0,
        },
        tokens: Tokens {
            version: 2,
            lists: Default::default(),
        },
    }
}

/// Skill-record prefix of `NEW_SKILLS`.
const SKILL_DIR: &str = "records/skills/";

/// `(record, level, enabled, unk_205)` of the skills a level-1 character starts with;
/// every other `Skill` field is 0 / empty.
const NEW_SKILLS: [(&str, u32, u8, u8); 54] = [
    ("default/defaultkickattack.dbr", 1, 1, 0),
    ("default/defaultwpbasicattack.dbr", 1, 1, 0),
    ("default/defaultmoveto.dbr", 1, 1, 0),
    ("default/defaultweaponattack.dbr", 1, 1, 0),
    ("default/defaultpetattack.dbr", 1, 0, 0),
    ("default/defaulthealthpotion.dbr", 1, 1, 0),
    ("default/defaultmanapotion.dbr", 1, 1, 0),
    ("default/defaultevade.dbr", 1, 1, 0),
    (
        "itemskillsgdx3/potionmodifiers/container_healthpotion_flask.dbr",
        0,
        0,
        0,
    ),
    (
        "itemskillsgdx3/potionmodifiers/container_healthpotion_tincture.dbr",
        0,
        0,
        0,
    ),
    (
        "itemskillsgdx3/potionmodifiers/container_healthpotion_vial.dbr",
        0,
        0,
        0,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_healovertime.dbr",
        1,
        1,
        0,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_absorbing.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_amplification.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_bloodrite.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_electrified.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_energyovertime.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_explosive.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_freezeimmunity.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_infusion.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_instantenergy.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_instantheal.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_pure.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_savior.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_selfless.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_stoneskin.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_swift.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_transfusion.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_truesight.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_vampire.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/healthpotion_wealth.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/container_energypotion_flask.dbr",
        0,
        0,
        0,
    ),
    (
        "itemskillsgdx3/potionmodifiers/container_energypotion_tincture.dbr",
        0,
        0,
        0,
    ),
    (
        "itemskillsgdx3/potionmodifiers/container_energypotion_vial.dbr",
        0,
        0,
        0,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_healovertime.dbr",
        0,
        0,
        0,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_absorbing.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_amplification.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_bloodrite.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_electrified.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_energyovertime.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_explosive.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_freezeimmunity.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_infusion.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_instantenergy.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_instantheal.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_pure.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_savior.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_selfless.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_stoneskin.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_swift.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_transfusion.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_truesight.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_vampire.dbr",
        0,
        0,
        1,
    ),
    (
        "itemskillsgdx3/potionmodifiers/energypotion_wealth.dbr",
        0,
        0,
        1,
    ),
];

/// `Faction::value` of the 47 factions of a fresh character; all other fields are 0.
pub(crate) const NEW_FACTION_VALUES: [f32; 47] = [
    24000.0, 0.0, -1.0, -1.0, -1.0, -1.0, 0.0, 0.0, 0.0, -1000.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0,
    0.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, -1.0, -1.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
];

/// Loot-filter flags: the first 18 categories and #39 enabled.
const NEW_LOOT_FILTERS: [u8; 42] = [
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 1, 0, 0,
];
