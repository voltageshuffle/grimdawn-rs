use super::*;
use anvil_platform::collections::ArrayVec;

/// One map icon. `offset`: a Custom quad's quest `areaOffsetX` / `Y` (px along / across its facing).
pub struct MapIcon {
    pub at: Vec3,
    pub kind: u8,
    pub name: Label,
    pub facing: Option<Vec3>,
    pub bitmap: Option<&'static str>,
    pub scale: f32,
    pub offset: Vec2,
}

/// An icon's name, resolved only for the hovered icon ([`MapSources::label`]): record tags stay unresolved (`Tag`,
/// `Npc`: description and profession tags); `Item` and `Quest` are read from the ground item / the quest log;
/// `Grave` is the grave's tag with the player's name.
pub enum Label {
    None,
    Tag(&'static str),
    Npc(&'static str, Option<&'static str>),
    Item(Entity),
    /// The [`RecIcon::id`] of the record whose in-progress quests name the icon.
    Quest(u32),
    Grave,
}

impl MapIcon {
    pub(super) fn new(at: Vec3, kind: u8, name: Label) -> Self {
        Self {
            at,
            kind,
            name,
            facing: None,
            bitmap: None,
            scale: 1.0,
            offset: Vec2::ZERO,
        }
    }

    /// A Custom quad's screen offset: `offset` × `k` px along the screen direction of its facing and across it
    /// (`DetailMapWidget::RenderMinimapIcons`: x·d + y·(−d.y, d.x)).
    pub(super) fn screen_offset(&self, angle: f32, k: f32) -> Vec2 {
        let d = Vec2::new(angle.sin(), -angle.cos());
        (d * self.offset.x + Vec2::new(-d.y, d.x) * self.offset.y) * k
    }
}

/// `Actor::Load`'s `mapNuggetType` (`None` / unknown: no icon).
pub(super) fn nugget_type(name: &str) -> Option<u8> {
    Some(match name {
        "Hero" => 0,
        "Party" => 1,
        "NPC" => 2,
        "Teleport" => 3,
        "Respawn" => 4,
        "Shrine" => 5,
        "AreaOfInterest" => 6,
        "Merchant" => 7,
        "Quest" => 8,
        "Marker" => 10,
        "Enchanter" => 11,
        "Grave" => 12,
        "Caravan" => 13,
        "Custom" => 14,
        "Crafter" => 15,
        "Boss" => 17,
        "Transmuter" => 18,
        "Regular" => 19,
        "EndlessDungeonExit" => 20,
        _ => return None,
    })
}

/// A quest marker's area quad of a record ([`RecIcon::area`]).
struct Area {
    bitmap: &'static str,
    /// The quad's own facing when `areaRotate` is set, else the entity's.
    facing: Option<Vec3>,
    offset: Vec2,
}

/// The record fields the map reads, taken once per record ([`ICONS`]).
pub(super) struct RecIcon {
    /// Dense id of the record's entry: indexes [`IconMemo::quests`].
    id: u32,
    /// `mapNuggetType`'s kind (`None` / unknown / a Custom one without bitmap: no icon).
    nugget: Option<u8>,
    /// `mapNuggetCustom`, non-empty.
    custom: Option<&'static str>,
    /// [`npc_kind`] of the record.
    npc: Option<u8>,
    is_npc: bool,
    is_area_of_interest: bool,
    quest_only: bool,
    hide_icon: bool,
    /// `monsterClassification` is Boss or up.
    boss: bool,
    desc: Option<&'static str>,
    profession: Option<&'static str>,
    area_desc: &'static str,
    text_tag: &'static str,
    /// `markerRange`; 0 is unbounded.
    range: f32,
    /// The marker's (`questFileN`, `taskUidN`), up to the first empty file.
    quests: ArrayVec<(&'static str, u32), QUESTS>,
    area: Option<Area>,
}

/// [`RecIcon`] per record (`arz::Side`); `id`s are dense from 0.
static ICONS: gd_formats::arz::Side<RecIcon> = gd_formats::arz::Side::new();
static NEXT_ID: anvil_platform::sync::atomic::AtomicU32 =
    anvil_platform::sync::atomic::AtomicU32::new(0);

/// The `questFileN` / `taskUidN` fields a marker record has.
const QUESTS: usize = 10;
const QUEST_FILES: [&str; QUESTS] = [
    "questFile1",
    "questFile2",
    "questFile3",
    "questFile4",
    "questFile5",
    "questFile6",
    "questFile7",
    "questFile8",
    "questFile9",
    "questFile10",
];
const TASK_UIDS: [&str; QUESTS] = [
    "taskUid1",
    "taskUid2",
    "taskUid3",
    "taskUid4",
    "taskUid5",
    "taskUid6",
    "taskUid7",
    "taskUid8",
    "taskUid9",
    "taskUid10",
];

impl RecIcon {
    /// `rec`'s icon data. Database records always have a side-table slot.
    pub(super) fn of(rec: &gd_formats::arz::Record) -> Option<&'static RecIcon> {
        ICONS.get(rec, || Self::read(rec))
    }

    fn read(rec: &gd_formats::arz::Record) -> Self {
        let custom = rec.str("mapNuggetCustom").filter(|b| !b.is_empty());
        let nugget = rec
            .str("mapNuggetType")
            .and_then(nugget_type)
            .filter(|&k| k != 14 || custom.is_some());
        let mut quests = ArrayVec::new();
        for (file_key, uid_key) in QUEST_FILES.iter().zip(&TASK_UIDS) {
            let Some(file) = rec.str(file_key).filter(|f| !f.is_empty()) else {
                break;
            };
            quests.push((file, rec.i32(uid_key).unwrap_or(0) as u32));
        }
        let area = rec
            .str("areaBitmap")
            .filter(|b| !b.is_empty())
            .map(|bitmap| {
                let facing = rec.bool("areaRotate").then(|| {
                    let degrees = rec.f32("areaRotation").unwrap_or(0.0);
                    let (sin, cos) = (degrees % 360.0).to_radians().sin_cos();
                    Vec3::new(cos, 0.0, sin)
                });
                Area {
                    bitmap,
                    facing,
                    offset: Vec2::new(
                        rec.i32("areaOffsetX").unwrap_or(0) as f32,
                        rec.i32("areaOffsetY").unwrap_or(0) as f32,
                    ),
                }
            });
        Self {
            id: NEXT_ID.fetch_add(1, anvil_platform::sync::atomic::Ordering::Relaxed),
            nugget,
            custom,
            npc: npc_kind(rec),
            is_npc: rec.class == "Npc",
            is_area_of_interest: rec.class == "AreaOfInterest",
            quest_only: rec.bool("questOnly"),
            hide_icon: rec.bool("hideMapIcon"),
            boss: gd_story::story::quest::monster_classification(
                rec.str("monsterClassification").unwrap_or(""),
            ) >= 3,
            desc: rec.str("description"),
            profession: rec.str("professionTag"),
            area_desc: rec.str("AreaDescription").unwrap_or(""),
            text_tag: rec.str("textTag").unwrap_or(""),
            range: rec.f32("markerRange").unwrap_or(0.0),
            quests,
            area,
        }
    }

    /// `Actor::AppendDetailMapData`: the record's `mapNuggetType` with `mapNuggetCustom` as its bitmap; a Custom
    /// one draws at 0.75.
    pub(super) fn actor_icon(&self, at: Vec3, facing: Vec3, name: Label) -> Option<MapIcon> {
        let kind = self.nugget?;
        Some(MapIcon {
            facing: Some(facing),
            bitmap: self.custom,
            scale: if kind == 14 { 0.75 } else { 1.0 },
            ..MapIcon::new(at, kind, name)
        })
    }

    fn described(&self) -> Label {
        Label::Tag(self.desc.unwrap_or(""))
    }

    fn npc_name(&self) -> Label {
        Label::Npc(self.desc.unwrap_or(""), self.profession)
    }

    /// A quest marker's area quad (`QuestMarkerArea::Load` / `QuestMarkerArea::Test`): the record's `areaBitmap` as
    /// a Custom nugget (scale 1) at the entity, facing `areaRotation` degrees (world (cos r, 0, sin r)) when
    /// `areaRotate` is set, else the entity's facing, offset by `areaOffsetX` / `areaOffsetY`. Pushed before the
    /// star, so it draws under it.
    fn area_icon(&self, at: Vec3, facing: Vec3) -> Option<MapIcon> {
        let a = self.area.as_ref()?;
        Some(MapIcon {
            facing: Some(a.facing.unwrap_or(facing)),
            bitmap: Some(a.bitmap),
            offset: a.offset,
            ..MapIcon::new(at, 14, Label::None)
        })
    }
}

/// What the map keeps between frames: the quest tasks of each record resolved against the story's quest log, and
/// the ground items' icons under the loot filter.
#[derive(Default)]
pub struct IconMemo {
    /// Per [`RecIcon::id`]: the (quest, task) indices its marker's `questFileN` / `taskUidN` resolve to.
    quests: Vec<Option<ArrayVec<(u32, u32), QUESTS>>>,
    /// The quest count `quests` was resolved against.
    quests_of: usize,
    /// Per ground item: its bitmap (`None`: hidden by the filter or no nugget for its rarity); outer `None`:
    /// no item info.
    items: anvil_platform::collections::HashMap<Entity, Option<Option<&'static str>>>,
    /// `<rarity>ItemMapNugget` bitmaps by `display_color_index`.
    nuggets: Option<[Option<&'static str>; 18]>,
    exit_gate: Option<Sym>,
    /// The player's masteries the loot filter reads ([`gd_game::loot_filter::masteries_of`]), built at the first
    /// item lookup after `items` was cleared (`masteries_built`).
    masteries: Vec<(Sym, bool)>,
    masteries_built: bool,
}
anvil_ecs::resources!(IconMemo);

impl IconMemo {
    fn pairs(&mut self, ri: &RecIcon, log: &gd_story::story::quest::QuestLog) -> &[(u32, u32)] {
        if self.quests_of != log.defs.list.len() {
            self.quests.clear();
            self.quests_of = log.defs.list.len();
        }
        let i = ri.id as usize;
        if i >= self.quests.len() {
            self.quests.resize_with(i + 1, || None);
        }
        self.quests[i].get_or_insert_with(|| {
            ri.quests
                .iter()
                .filter_map(|&(file, uid)| {
                    let qi = log.defs.by_path(file)?;
                    Some((qi as u32, log.task_index(qi, uid)? as u32))
                })
                .collect()
        })
    }

    /// The marker of `ri` while one of its tasks is in progress (`QuestMarkerArea::Test`).
    fn quest_marker(
        &mut self,
        ri: &RecIcon,
        log: &gd_story::story::quest::QuestLog,
        at: Vec3,
        player: Vec3,
    ) -> bool {
        if ri.quests.is_empty()
            || (ri.range > 0.0 && at.distance_squared(player) > ri.range * ri.range)
        {
            return false;
        }
        self.pairs(ri, log).iter().any(|&(qi, ti)| {
            log.task_state(qi as usize, ti as usize) == gd_story::story::quest::STATE_IN_PROGRESS
        })
    }

    fn nuggets(&mut self, data: &GameData) -> &[Option<&'static str>; 18] {
        self.nuggets.get_or_insert_with(|| {
            let rec = data.db.get("records/game/gameiteminfo.dbr");
            core::array::from_fn(|i| {
                let key = gd_ui::character::rarity_key(i as u32)?;
                rec.as_ref()?
                    .str(&text!(key, "ItemMapNugget"))
                    .filter(|b| !b.is_empty())
            })
        })
    }
}

pub(super) fn icon_texture(kind: u8, local: bool) -> Option<&'static str> {
    Some(match kind {
        0 if local => "ui/mapaerial/symbols/mapsymbol_herodirectional.tex",
        0 => "ui/mapaerial/symbols/mapsymbol_herodirectionalover.tex",
        1 => "ui/mapaerial/symbols/mapsymbol_party.tex",
        2 => "ui/mapaerial/symbols/mapsymbol_npc.tex",
        3 => "ui/riftgatemap/icon_riftgatedown.tex",
        4 => "ui/mapaerial/symbols/mapsymbol_respawn.tex",
        5 => "ui/mapaerial/symbols/mapsymbol_meal.tex",
        6 => "ui/mapaerial/symbols/mapsymbol_aoi.tex",
        7 => "ui/mapaerial/symbols/mapsymbol_vendor.tex",
        8 => "ui/mapaerial/symbols/mapsymbol_mission.tex",
        10 => "ui/mapaerial/symbols/mapsymbol_witch.tex",
        11 => "ui/mapaerial/symbols/mapsymbol_inventor.tex",
        12 => "ui/mapaerial/symbols/mapsymbol_grave.tex",
        13 => "ui/mapaerial/symbols/mapsymbol_caravan.tex",
        15 => "ui/mapaerial/symbols/mapsymbol_smith.tex",
        16 => "ui/mapaerial/symbols/mapsymbol_shrine.tex",
        17 => "ui/mapaerial/symbols/mapsymbol_boss.tex",
        18 => "ui/mapaerial/symbols/mapsymbol_illusionist.tex",
        20 => "ui/mapaerial/symbols/mapsymbol_exit.tex",
        _ => return None,
    })
}

pub(super) fn npc_kind(rec: &gd_formats::arz::Record) -> Option<u8> {
    Some(match rec.class {
        "NpcMerchant" | "NpcItemAscension" => 7,
        "NpcCrafter" => 15,
        "NpcEnchanter" => 11,
        "NpcTransmuter" => 18,
        "NpcCaravan" => 13,
        "NpcSkillReallocator" => 10,
        "Npc" if rec.bool("IncludeInMap") => 2,
        _ => return None,
    })
}

pub(super) type Friends<'w, 's> = Query<
    'w,
    's,
    (
        &'static GlobalTransform,
        &'static gd_render::character::Character,
        Option<&'static gd_game_core::story::StoryActor>,
        Option<&'static Visibility>,
    ),
    (
        Without<gd_game_core::monsters::Monster>,
        Without<gd_game_core::player::Player>,
        Without<gd_game_core::combat::Dead>,
    ),
>;

anvil_ecs::system_param! {
pub struct MapSources<'w, 's> {
    pub(super) friends: Friends<'w, 's>,
    pub(super) gates: Query<
        'w,
        's,
        (
            &'static GlobalTransform,
            &'static gd_game::riftgates::Waypoint,
        ),
    >,
    pub(super) shrines:
        Query<'w, 's, (&'static GlobalTransform, &'static gd_game::devotion::Shrine)>,
    pub(super) monsters: Query<
        'w,
        's,
        (
            &'static GlobalTransform,
            &'static gd_game_core::monsters::Monster,
            Option<&'static Visibility>,
            Has<crate::combat::Allied>,
        ),
        Without<gd_game_core::combat::Dead>,
    >,
    pub(super) breakables: Query<
        'w,
        's,
        (
            &'static GlobalTransform,
            &'static gd_game_core::world::Breakable,
        ),
    >,
    pub(super) chests: Query<'w, 's, (&'static GlobalTransform, &'static gd_game::chests::Chest)>,
    pub(super) endless_shrines: Query<
        'w,
        's,
        (
            &'static GlobalTransform,
            &'static gd_game::endless::EndlessShrine,
        ),
    >,
    pub(super) exit_gates:
        Query<'w, 's, &'static GlobalTransform, With<gd_game::endless::EndlessGate>>,
    pub(super) items: Query<
        'w,
        's,
        (
            Entity,
            &'static GlobalTransform,
            &'static gd_game::loot::GroundItem,
        ),
    >,
    pub(super) graves: Query<'w, 's, &'static GlobalTransform, With<gd_game::death::Gravestone>>,
    pub(super) points: Query<
        'w,
        's,
        (
            &'static GlobalTransform,
            &'static gd_game_core::world::MapPoint,
        ),
    >,
    pub(super) devotion: Option<Res<'w, gd_game_core::devotion::DevotionState>>,
    pub(super) inv: Option<Res<'w, gd_game_core::inventory::Inventory>>,
    pub(super) filter: Option<Res<'w, gd_game::loot_filter::LootFilter>>,
    pub(super) styles: Res<'w, gd_game::item_style::ItemStyles>,
    pub(super) loadout: Query<
        'w,
        's,
        Ref<'static, gd_game_core::player::Loadout>,
        With<gd_game_core::player::Player>,
    >,
    pub(super) values: Res<'w, gd_ui::HudValues>,
    pub(super) memo: ResMut<'w, IconMemo>,
}
}

impl MapSources<'_, '_> {
    /// The hovered icon's name.
    pub(super) fn label<'a>(
        &'a self,
        label: &'a Label,
        fonts: &'a FontCache,
        story: Option<&gd_story::story::Story>,
    ) -> anvil_platform::borrow::Cow<'a, str> {
        use anvil_platform::borrow::Cow;
        match label {
            Label::None => Cow::Borrowed(""),
            Label::Tag(t) => Cow::Borrowed(fonts.tag(t)),
            Label::Npc(d, None) => Cow::Borrowed(fonts.tag(d)),
            Label::Npc(d, Some(p)) => Cow::Owned(format!(fonts.tag(d), " - ", fonts.tag(p))),
            Label::Grave => Cow::Owned(
                fonts
                    .tag("tagGrave01")
                    .replace("{%t0}", &self.values.name)
                    .replace("%t0", &self.values.name),
            ),
            Label::Item(e) => Cow::Owned(
                self.items
                    .get(*e)
                    .ok()
                    .and_then(|(_, _, g)| g.item.as_ref())
                    .zip(self.inv.as_deref())
                    .and_then(|(item, inv)| inv.info(item))
                    .map_or_else(String::new, |info| {
                        gd_sim::items::naming::item_name(fonts.tags, &info.resolved)
                    }),
            ),
            Label::Quest(id) => {
                let (Some(st), Some(Some(pairs))) = (story, self.memo.quests.get(*id as usize))
                else {
                    return Cow::Borrowed("");
                };
                let log = &st.quests;
                let mut names: Vec<String> = Vec::new();
                for &(qi, ti) in pairs.iter() {
                    if log.task_state(qi as usize, ti as usize)
                        == gd_story::story::quest::STATE_IN_PROGRESS
                    {
                        let name =
                            gd_formats::text::strip_markup(log.defs.list[qi as usize].quest.name());
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
                Cow::Owned(names.join("\n"))
            }
        }
    }
}

/// Appends the quest marker of an entity if one of its quest tasks is in progress (`QuestMarkerArea::Test`: its
/// area quad, then the star); false: the entity shows its own icon.
fn marker(
    out: &mut Vec<MapIcon>,
    memo: &mut IconMemo,
    story: Option<&gd_story::story::Story>,
    ri: &RecIcon,
    at: Vec3,
    facing: Vec3,
    player: Vec3,
) -> bool {
    let Some(st) = story else { return false };
    if !memo.quest_marker(ri, &st.quests, at, player) {
        return false;
    }
    out.extend(ri.area_icon(at, facing));
    out.push(MapIcon::new(at, 8, Label::Quest(ri.id)));
    true
}

/// A ground item's icon: the rarity's `<key>ItemMapNugget` bitmap when the loot filter passes it (the item
/// styles' hide applies here too); `None` outer: the item has no info. Cached per item in [`IconMemo::items`].
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn item_icon(
    memo: &mut IconMemo,
    inv: &gd_game_core::inventory::Inventory,
    filter: Option<&gd_game::loot_filter::LootFilter>,
    styles: &gd_game::item_style::ItemStyles,
    loadout: Option<&gd_game_core::player::Loadout>,
    data: &GameData,
    e: Entity,
    item: &gd_formats::save::item::Item,
) -> Option<Option<&'static str>> {
    if let Some(&v) = memo.items.get(&e) {
        return v;
    }
    if !memo.masteries_built {
        gd_game::loot_filter::masteries_of(loadout, &mut memo.masteries);
        memo.masteries_built = true;
    }
    let v = inv.info(item).map(|info| {
        let bitmap = memo
            .nuggets(data)
            .get(info.resolved.display_color_index() as usize)
            .copied()
            .flatten()?;
        filter
            .is_none_or(|f| {
                f.passes(
                    styles,
                    inv,
                    data,
                    item,
                    gd_sim::items::loot_filter::Mode::Filter,
                    &memo.masteries,
                )
            })
            .then_some(bitmap)
    });
    memo.items.insert(e, v);
    v
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
pub(super) fn gather(
    data: &GameData,
    fonts: &FontCache,
    story: Option<&gd_story::story::Story>,
    player: Option<(Vec3, Vec3)>,
    src: &mut MapSources,
    centre: Vec2,
    radius: f32,
    out: &mut Vec<MapIcon>,
) {
    if src.filter.as_ref().is_some_and(|f| f.is_changed())
        || src.styles.is_changed()
        || src.inv.as_ref().is_some_and(|i| i.is_changed())
        || src.loadout.iter().any(|l| l.is_changed())
        || src.memo.items.len() > 2048
    {
        src.memo.items.clear();
        src.memo.masteries_built = false;
    }
    let near = |p: Vec3| (Vec2::new(p.x, p.z) - centre).abs().max_element() <= radius;
    let ppos = player.map_or(Vec3::ZERO, |p| p.0);
    out.clear();
    let forward = |t: &GlobalTransform| t.rotation() * Vec3::Z;
    // The main player's grave (`GameEngine::GetDetailMapData`).
    for t in &src.graves {
        let p = t.translation();
        if near(p) {
            out.push(MapIcon::new(p, 12, Label::Grave));
        }
    }
    for (t, m) in &src.points {
        let p = t.translation();
        if !near(p) {
            continue;
        }
        let Some(ri) = data.db.get_sym(m.record).and_then(RecIcon::of) else {
            continue;
        };
        if ri.is_area_of_interest {
            if !marker(out, &mut src.memo, story, ri, p, forward(t), ppos) && !ri.quest_only {
                out.push(MapIcon::new(p, 6, Label::Tag(ri.area_desc)));
            }
        } else {
            out.extend(ri.actor_icon(p, forward(t), ri.described()));
        }
    }
    // Monsters and the player's pets (`Monster::AppendDetailMapData`, campaign branch: alive, not hiding). Dungeon
    // branch (running Shattered Realm dungeon): own icon until the generator reveals the monsters; then a live foe
    // is a star (8) or, Boss and up, the boss icon (17) named by its description; others get none.
    // PORT: the dungeon's monsters are those of its activated proxies (the engine: in any of its regions).
    let dungeon = story.and_then(|s| s.endless.dungeon.as_ref().map(|d| (s, d)));
    let reveal = dungeon.is_some_and(|(_, d)| d.reveal_monsters());
    for (t, m, vis, allied) in &src.monsters {
        let p = t.translation();
        if !near(p) || vis.is_some_and(|v| *v == Visibility::Hidden) {
            continue;
        }
        let Some(ri) = data.db.get_sym(m.record).and_then(RecIcon::of) else {
            continue;
        };
        let in_dungeon = dungeon.is_some_and(|(s, _)| {
            s.endless
                .activated
                .iter()
                .any(|(_, key)| *key == (m.slot.0, m.slot.1))
        });
        if !in_dungeon {
            if !marker(out, &mut src.memo, story, ri, p, forward(t), ppos) {
                out.extend(ri.actor_icon(p, forward(t), ri.described()));
            }
        } else if !reveal {
            out.extend(ri.actor_icon(p, forward(t), ri.described()));
        } else if !allied {
            out.push(MapIcon::new(
                p,
                if ri.boss { 17 } else { 8 },
                ri.described(),
            ));
        }
    }
    for (t, b) in &src.breakables {
        let p = t.translation();
        if !near(p) {
            continue;
        }
        let Some(ri) = data.db.get_sym(b.record).and_then(RecIcon::of) else {
            continue;
        };
        if !marker(out, &mut src.memo, story, ri, p, forward(t), ppos) {
            out.extend(ri.actor_icon(p, forward(t), ri.described()));
        }
    }
    for (t, c) in &src.chests {
        let p = t.translation();
        if c.opened || !near(p) {
            continue;
        }
        let Some(ri) = data.db.get_sym(c.record).and_then(RecIcon::of) else {
            continue;
        };
        if !marker(out, &mut src.memo, story, ri, p, forward(t), ppos) {
            out.extend(ri.actor_icon(p, forward(t), ri.described()));
        }
    }
    // The Shattered Realm's buff shrines: the record's own Custom nugget (`Actor::AppendDetailMapData`).
    // PORT: always drawn, used or not (whether a used state changes it is not traced).
    for (t, s) in &src.endless_shrines {
        let p = t.translation();
        if near(p)
            && let Some(ri) = data.db.get_sym(s.record).and_then(RecIcon::of)
        {
            out.extend(ri.actor_icon(p, forward(t), ri.described()));
        }
    }
    // The Shattered Realm's exit gates: `mapsymbol_exit` (`FixedItemDungeonTeleport::AppendDetailMapData`), named by
    // its `textTag`.
    if !src.exit_gates.is_empty() {
        let sym = *src
            .memo
            .exit_gate
            .get_or_insert_with(|| Sym::new(gd_game::endless::EXIT_GATE_RECORD));
        if let Some(ri) = data.db.get_sym(sym).and_then(RecIcon::of) {
            for t in &src.exit_gates {
                let p = t.translation();
                if near(p) {
                    out.extend(ri.actor_icon(p, forward(t), Label::Tag(ri.text_tag)));
                }
            }
        }
    }
    // Ground items (`Item::AppendDetailMapData`): a quest marker, else the
    // rarity's `<key>ItemMapNugget` (type 19) when the loot filter passes it.
    let loadout = src.loadout.iter().next();
    let loadout = loadout.as_deref();
    for (e, t, g) in src.items.iter() {
        let p = t.translation();
        let (Some(item), true) = (&g.item, near(p)) else {
            continue;
        };
        let Some(ri) = data.db.get_sym(item.base_name.sym()).and_then(RecIcon::of) else {
            continue;
        };
        let Some(inv) = src.inv.as_deref() else {
            continue;
        };
        if marker(out, &mut src.memo, story, ri, p, forward(t), ppos) {
            continue;
        }
        let filter = src.filter.as_deref();
        if let Some(Some(bitmap)) = item_icon(
            &mut src.memo,
            inv,
            filter,
            &src.styles,
            loadout,
            data,
            e,
            item,
        ) {
            out.push(MapIcon {
                bitmap: Some(bitmap),
                ..MapIcon::new(p, 19, Label::Item(e))
            });
        }
    }
    for (t, w) in &src.gates {
        let p = t.translation();
        if near(p) {
            let tag = data
                .db
                .get_sym(w.record)
                .and_then(RecIcon::of)
                .and_then(|ri| ri.desc);
            // A respawn point only with a name (StaticRespawner::AppendDetailMapData).
            if w.kind == WaypointKind::Riftgate || tag.is_some_and(|t| !fonts.tag(t).is_empty()) {
                out.push(MapIcon::new(
                    p,
                    if w.kind == WaypointKind::Riftgate {
                        3
                    } else {
                        4
                    },
                    tag.map_or(Label::None, Label::Tag),
                ));
            }
        }
    }
    // Devotion shrines (16) and monster totems (`MonsterShrine`: type 19
    // with its bitmap until cleared); `hideMapIcon` hides either.
    for (t, s) in &src.shrines {
        let p = t.translation();
        if !near(p) {
            continue;
        }
        let Some(ri) = data
            .db
            .get_sym(s.record)
            .and_then(RecIcon::of)
            .filter(|ri| !ri.hide_icon)
        else {
            continue;
        };
        if !s.totem {
            out.push(MapIcon::new(p, 16, ri.described()));
        } else if s.is_of_interest(src.devotion.as_deref())
            && let Some(b) = ri.custom
        {
            out.push(MapIcon {
                bitmap: Some(b),
                ..MapIcon::new(p, 19, ri.described())
            });
        }
    }
    for (t, c, actor, vis) in &src.friends {
        let p = t.translation();
        if !near(p) || vis.is_some_and(|v| *v == Visibility::Hidden) {
            continue;
        }
        if let (Some(a), Some(st)) = (actor, story)
            && st.entities.get(a.0).is_some_and(|o| !o.in_world)
        {
            continue;
        }
        let Some(ri) = data.db.get_sym(c.record).and_then(RecIcon::of) else {
            continue;
        };
        if ri.is_npc && marker(out, &mut src.memo, story, ri, p, forward(t), ppos) {
            continue;
        }
        if let Some(kind) = ri.npc {
            // NPCs turn with their facing (`DetailMapWidget::RenderMinimapIcons` cases 0–2).
            out.push(MapIcon {
                facing: (kind == 2).then(|| forward(t)),
                ..MapIcon::new(p, kind, ri.npc_name())
            });
        }
    }
    if let Some((p, f)) = player {
        out.push(MapIcon {
            facing: Some(f),
            ..MapIcon::new(p, 0, Label::None)
        });
    }
}
