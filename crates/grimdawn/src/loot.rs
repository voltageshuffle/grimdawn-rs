//! Ground items, presentation side: the lying model and the name label of
//! each `gd_game::loot::GroundItem`, labels placed over their items, cursor picking.
//!
//! Labels as `UIWorldDescManager` (`UIWorldDescManager::Update`, `FindWorldPosition`, `StackLabel`, `Draw`):
//! a box in the `uiGroundItemRolloverStyle` style tinted by rarity ([`label_box`]), centred 40 px above the
//! item, stacked upwards over earlier labels with 4 px gaps ([`stack_label`]) and eased into place
//! ([`animate_offset`]). The cursor selects the label whose drawn rect it is on, the last placed first
//! ([`label_at`], [`HoveredLabel`]).
//!
//! The loot filter hides the labels of the items it rejects ([`FilteredOut`]); its check also applies the
//! item styles' "hide label" (a port addition). An item style recolours and tags a label ([`styled_label`]).
//! The label mode ([`LabelMode`], `UIWorldDescManager::ApplyLootFilter`, held flags set by
//! `UIWorldDescManager::HandleHeldKeys`): "Show Items (No Filter)" (Left Alt) shows every label while held,
//! "Show Items (Filter Common)" (Z) every label but Common ones; with both held, Z wins.
//! The cursor pick and the Pickup key (action 55, unbound by default) use the pick mode ([`PickMode`],
//! `InGameUI::GetPickFilterMode`, adds `lockItemPickup`): [`Unpickable`] marks what the cursor cannot pick.
//!
//! "Toggle Hide All Items" (key action 57, unbound by default; `UIPlayerHud::HandleKey`) flips
//! [`ItemsHidden`] and shows `tagLootFilterToggleOff` / `tagLootFilterToggleOn` with
//! `Engine::ShowCinematicText` (type 9, empty subline, not in front); while hidden the label mode is
//! `ItemIgnore` mode 3 ([`Mode::HideAll`](gd_sim::items::loot_filter::Mode), below the two held keys) and the
//! HUD loot filter button is disabled.
//!
//! Loot beams, `Item::CreateBeamLoop` / `CreateBeamEnd`: the `records/game/gameiteminfo.dbr`
//! `<class>ItemBeamLoop` / `<class>ItemBeamEnd` effects of the item's display class (both affixes rare:
//! doubleRare 16, or monsterDoubleRare 17). The loop is attached once the item lands (`Item::PhysicsUpdate`,
//! retried in `UpdateSelf`) and destroyed on pickup (`Item::OnPickup`), which spawns the end effect. It sits
//! at the item's centre of mass ([`CentreOfMass`], `Actor::GetCenterOfMass`: the centre of the mesh's
//! chunk-10 bounding box) in the item's frame. The beam shows exactly when the label does
//! (`Item::ToggleLootBeam`). A thrown item is hidden until its release (`GameEngineInboundInterface::CreateItem`).
use crate::prelude::*;
use gd_formats::options::Opt;
pub use gd_game::loot::*;
use gd_game_core::player::Player;
use gd_render::character::CharAssets;
use gd_render::hover::LabelGlow;
use gd_render::model::Ready;
use gd_ui::state::loot::{FilteredOut, HoveredLabel, ItemsHidden};

pub struct LootPlugin;

impl Plugin for LootPlugin {
    fn build(&self, app: &mut App) {
        app.register_required_components::<GroundItem, Visibility>()
            .init_default::<LabelMode>()
            .init_default::<PickMode>()
            .init_default::<ItemsHidden>()
            .init_default::<HoveredLabel>()
            .init_default::<ListedLabels>()
            .add_plugins(gd_ui::lootfilter::LootFilterWindowPlugin)
            .add_systems(
                Update,
                (
                    #[cfg(feature = "dev")]
                    test_drops,
                    dress_ground_items,
                    restyle_labels,
                    orphans_and_mode,
                    filter_toss_beams,
                    beam_states,
                )
                    .chain()
                    .after(gd_game::loot_filter::LootFilterStage::Apply),
            )
            .add_systems(
                PostUpdate,
                place_labels
                    .after(TransformSystems::Propagate)
                    .before(UiSystems::Layout),
            );
    }
}

/// The ground items whose label is listed this frame and the selected one when its outline shows (no button
/// held on), set by [`place_labels`].
#[derive(Default)]
pub struct ListedLabels(pub Vec<Entity>, pub Option<Entity>);
anvil_ecs::resources!(ListedLabels);

pub struct Unpickable;
anvil_ecs::components!(Unpickable);

/// Which ground labels show (`gd_sim::items::loot_filter::Mode`), from the
/// held keys.
#[derive(Default, PartialEq)]
pub struct LabelMode(pub gd_sim::items::loot_filter::Mode);
anvil_ecs::resources!(LabelMode);

#[derive(Default, PartialEq)]
pub struct PickMode(pub gd_sim::items::loot_filter::Mode);
anvil_ecs::resources!(PickMode);

fn orphans_and_mode(
    a: (
        Commands,
        Query<(Entity, &ItemLabel)>,
        Query<(), With<GroundItem>>,
    ),
    b: (
        Res<ButtonInput<KeyCode>>,
        Res<gd_ui_kit::keys::KeyBindings>,
        Res<gd_game_core::options::GameOptions>,
        ResMut<ItemsHidden>,
        MessageWriter<gd_game_core::story::CinematicText>,
        MessageWriter<gd_game::loot_filter::PickUpNearest>,
        (ResMut<LabelMode>, ResMut<PickMode>),
    ),
    #[cfg(feature = "dev")] b_dev0: Res<gd_game_core::hooks::Hooks>,
) {
    drop_orphan_labels(a.0, a.1, a.2);
    #[cfg(feature = "dev")]
    label_mode(b_dev0, b.0, b.1, b.2, b.3, b.4, b.5, b.6);
    #[cfg(not(feature = "dev"))]
    label_mode(b.0, b.1, b.2, b.3, b.4, b.5, b.6);
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn label_mode(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<gd_ui_kit::keys::KeyBindings>,
    options: Res<gd_game_core::options::GameOptions>,
    mut hidden: ResMut<ItemsHidden>,
    mut cinematic: MessageWriter<gd_game_core::story::CinematicText>,
    mut pickup: MessageWriter<gd_game::loot_filter::PickUpNearest>,
    (mut mode, mut pick): (ResMut<LabelMode>, ResMut<PickMode>),
) {
    use gd_game::loot_filter::{label_mode, pick_mode};
    if bindings.just_pressed(gd_ui_kit::keys::HIDE_ALL_ITEMS, &keys) {
        hidden.0 = !hidden.0;
        cinematic.write(gd_game_core::story::CinematicText {
            head: if hidden.0 {
                "tagLootFilterToggleOff"
            } else {
                "tagLootFilterToggleOn"
            }
            .into(),
            sub: "".into(),
            sub_args: Vec::new(),
            kind: 9,
            front: false,
        });
    }
    #[cfg(feature = "dev")]
    let hook = hooks.items.label_mode.as_deref();
    #[cfg(not(feature = "dev"))]
    let hook: Option<&str> = None;
    let show_all = bindings.pressed(gd_ui_kit::keys::SHOW_ALL_ITEMS, &keys) || hook == Some("all");
    let hide_common =
        bindings.pressed(gd_ui_kit::keys::HIDE_COMMON_ITEMS, &keys) || hook == Some("common");
    mode.set_if_neq(LabelMode(label_mode(show_all, hide_common, hidden.0)));
    let p = pick_mode(
        options.flag(Opt::LockItemPickup),
        show_all,
        hide_common,
        hidden.0,
    );
    pick.set_if_neq(PickMode(p));
    if bindings.just_pressed(gd_ui_kit::keys::PICKUP, &keys) {
        pickup.write(gd_game::loot_filter::PickUpNearest(p));
    }
}

/// A ground item the loot filter has not checked yet: hidden ([`FilteredOut`]) until [`filter_labels`] does.
struct Unfiltered;
anvil_ecs::components!(Unfiltered);

const FILTER_BUDGET: anvil_platform::time::Duration =
    anvil_platform::time::Duration::from_millis(2);

#[inline(never)]
fn filter_toss_beams(
    a: (
        Commands,
        Option<Res<gd_game::loot_filter::LootFilter>>,
        Res<gd_game::item_style::ItemStyles>,
        (Res<LabelMode>, Res<PickMode>),
        Option<Res<gd_game_core::inventory::Inventory>>,
        Res<gd_game_core::data::GameData>,
        Query<&gd_game_core::player::Loadout, With<Player>>,
        Query<(Entity, &GroundItem, Has<FilteredOut>, Has<Unpickable>)>,
        Query<Entity, With<Unfiltered>>,
        Query<Entity, Added<GroundItem>>,
    ),
    b: Query<(&gd_game::loot::Tossed, &mut Visibility)>,
    c: (
        Commands,
        Query<
            (Entity, &PendingBeam, &CentreOfMass),
            (
                Without<gd_game::loot::Tossed>,
                Without<gd_game::loot::NoBeam>,
            ),
        >,
    ),
    mut masteries: Local<Vec<(Sym, bool)>>,
) {
    filter_labels(
        a.0,
        a.1,
        a.2,
        a.3,
        a.4,
        a.5,
        a.6,
        a.7,
        a.8,
        a.9,
        &mut masteries,
    );
    toss_visibility(b);
    start_beams(c.0, c.1);
}

/// Marks the ground items the filter hides: every item when the options or the mode change; else a new drop is
/// hidden at once ([`Unfiltered`]) and checked within [`FILTER_BUDGET`] a frame.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn filter_labels(
    mut commands: Commands,
    filter: Option<Res<gd_game::loot_filter::LootFilter>>,
    styles: Res<gd_game::item_style::ItemStyles>,
    (mode, pick): (Res<LabelMode>, Res<PickMode>),
    inv: Option<Res<gd_game_core::inventory::Inventory>>,
    data: Res<gd_game_core::data::GameData>,
    players: Query<&gd_game_core::player::Loadout, With<Player>>,
    items: Query<(Entity, &GroundItem, Has<FilteredOut>, Has<Unpickable>)>,
    pending: Query<Entity, With<Unfiltered>>,
    new: Query<Entity, Added<GroundItem>>,
    masteries: &mut Vec<(Sym, bool)>,
) {
    let (Some(filter), Some(inv)) = (filter, inv) else {
        return;
    };
    for e in &new {
        commands.entity(e).try_insert((FilteredOut, Unfiltered));
    }
    let all = filter.is_changed() || styles.is_changed() || mode.is_changed() || pick.is_changed();
    if !all && pending.is_empty() {
        return;
    }
    gd_game::loot_filter::masteries_of(players.single(), masteries);
    let masteries = &masteries[..];
    let mut mark = |(e, gi, hidden, unpickable): (Entity, &GroundItem, bool, bool)| {
        let passes = |m| {
            gi.item
                .as_ref()
                .is_none_or(|it| filter.passes(&styles, &inv, &data, it, m, masteries))
        };
        let show = passes(mode.0);
        let can_pick = if pick.0 == mode.0 {
            show
        } else {
            passes(pick.0)
        };
        let mut ec = commands.entity(e);
        ec.try_strip::<Unfiltered>();
        match (show, hidden) {
            (false, false) => {
                ec.try_put(FilteredOut);
            }
            (true, true) => {
                ec.try_strip::<FilteredOut>();
            }
            _ => {}
        }
        match (can_pick, unpickable) {
            (false, false) => {
                ec.try_put(Unpickable);
            }
            (true, true) => {
                ec.try_strip::<Unpickable>();
            }
            _ => {}
        }
    };
    if all {
        // This frame's drops get their hidden marker after this pass: checked from the next frame.
        for it in items.iter().filter(|it| !new.contains(it.0)) {
            mark(it);
        }
        return;
    }
    let start = anvil_platform::time::Instant::now();
    for (n, e) in pending.iter().enumerate() {
        if n > 0 && start.elapsed() >= FILTER_BUDGET {
            break;
        }
        if let Ok(it) = items.get(e) {
            mark(it);
        }
    }
}

struct LootBeam(Entity);
anvil_ecs::components!(LootBeam);

struct PendingBeam(&'static str);
anvil_ecs::components!(PendingBeam);

/// A ground item's centre of mass in its frame (`Actor::GetCenterOfMass`); the origin without a model.
struct CentreOfMass(Vec3);
anvil_ecs::components!(CentreOfMass);

struct ItemDressed;
anvil_ecs::components!(ItemDressed);

struct ModelBounds(gd_sim::bounds::Aabb);
anvil_ecs::components!(ModelBounds);

/// The pickable ground item (of `drawn`) whose model the cursor ray meets, the nearest along the ray
/// (`InGameUIActorCapture::PickObjectUnderCursor`; only when no button is held on).
/// PORT: the model's bounding box in the item's frame stands in for its triangles.
fn model_under(
    ray: Ray3d,
    drawn: &[(Entity, LabelRect)],
    items: &Query<(&GlobalTransform, &ModelBounds), (With<GroundItem>, Without<Unpickable>)>,
) -> Option<Entity> {
    let mut best: Option<(f32, Entity)> = None;
    for (e, _) in drawn {
        let Ok((gt, b)) = items.get(*e) else { continue };
        if let Some(t) = crate::hover::ray_box(ray, gt, &b.0)
            && best.is_none_or(|x| t < x.0)
        {
            best = Some((t, *e));
        }
    }
    best.map(|b| b.1)
}

fn toss_visibility(mut items: Query<(&gd_game::loot::Tossed, &mut Visibility)>) {
    for (t, mut vis) in &mut items {
        vis.set_if_neq(if t.wait > 0.0 {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        });
    }
}

/// Landed items start their loot beam (`Item::CreateBeamLoop`); one that left the simulation without landing
/// never does (`gd_game::loot::NoBeam`).
#[allow(clippy::type_complexity)] // flat borrowed state and tuple queries
fn start_beams(
    mut commands: Commands,
    items: Query<
        (Entity, &PendingBeam, &CentreOfMass),
        (
            Without<gd_game::loot::Tossed>,
            Without<gd_game::loot::NoBeam>,
        ),
    >,
) {
    for (e, p, com) in &items {
        let fx = gd_render::fx::spawn_effect_record(
            &mut commands,
            p.0,
            Transform::from_translation(com.0),
        );
        gd_render::model::try_add_child(&mut commands, e, fx);
        commands
            .entity(e)
            .try_put(LootBeam(fx))
            .try_strip::<PendingBeam>();
    }
}

fn beam_record(
    db: &'static gd_formats::vfs::Database,
    r: &gd_sim::items::ResolvedItem,
    which: &str,
) -> Option<&'static str> {
    let key = gd_ui::character::rarity_key(r.display_color_index())?;
    db.get("records/game/gameiteminfo.dbr")?
        .str(&text!(key, "ItemBeam", which))
        .filter(|s| !s.is_empty())
}

fn beam_states(
    a: (
        Query<(&LootBeam, Has<FilteredOut>), Or<(Changed<LootBeam>, Added<FilteredOut>)>>,
        Query<(&LootBeam, Has<FilteredOut>)>,
        RemovedComponents<FilteredOut>,
        Query<&mut Visibility>,
    ),
    b: (
        Commands,
        MessageReader<gd_game::loot::ItemPickedUp>,
        Res<gd_game_core::data::GameData>,
    ),
) {
    beam_visibility(a.0, a.1, a.2, a.3);
    beam_ends(b.0, b.1, b.2);
}

fn beam_visibility(
    beams: Query<(&LootBeam, Has<FilteredOut>), Or<(Changed<LootBeam>, Added<FilteredOut>)>>,
    all: Query<(&LootBeam, Has<FilteredOut>)>,
    removed: RemovedComponents<FilteredOut>,
    mut vis: Query<&mut Visibility>,
) {
    let refresh = |(b, hidden): (&LootBeam, bool), vis: &mut Query<&mut Visibility>| {
        if let Ok(mut v) = vis.get_mut(b.0) {
            v.set_if_neq(if hidden {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            });
        }
    };
    if removed.is_empty() {
        beams.iter().for_each(|b| refresh(b, &mut vis));
    } else {
        all.iter().for_each(|b| refresh(b, &mut vis));
    }
}

fn beam_ends(
    mut commands: Commands,
    mut picked: MessageReader<gd_game::loot::ItemPickedUp>,
    data: Res<gd_game_core::data::GameData>,
) {
    for p in picked.read() {
        let idb = data.db;
        if let Some(rec) =
            gd_sim::items::resolve(idb, &p.item).and_then(|r| beam_record(data.db, &r, "End"))
        {
            gd_game_core::visuals::notify(&mut commands, rec);
            gd_render::fx::spawn_effect_record(
                &mut commands,
                rec,
                Transform::from_translation(p.at),
            );
        }
    }
}

pub struct ItemLabel {
    pub owner: Entity,
    /// The stacked offset from the natural y (physical px), smoothed, and the shown offset moving towards it;
    /// `None` before the first placement.
    offsets: Option<(f32, f32)>,
    /// The style's background colour and `backgroundHighlightColor` (RGBA, [`label_background`]).
    backgrounds: [[f32; 4]; 2],
    lit: bool,
}
anvil_ecs::components!(ItemLabel);

/// `records/ui/styles/rollover/style_itemsground.dbr` → `uiGroundItemRolloverStyle`
/// (`InGameUI::LoadWorldDescStyle`).
const LABEL_STYLE_HOLDER: &str = "records/ui/styles/rollover/style_itemsground.dbr";
/// `UIWorldDescManager.labelLift` (40.0): the label's centre sits this far above the projected item.
const LABEL_LIFT: f32 = 40.0;
/// Text size + 6 (`UIWorldDescManager::FindWorldPosition`), measured around the glyph ink ([`label_box`]).
const LABEL_PAD: f32 = 3.0;
/// Gap between stacked labels and the snap distance (`UIWorldDescManager::StackLabel`).
const LABEL_GAP: f32 = 4.0;

/// New ground items get their model and their label: the item's name in its display class's colour or its
/// item style ([`styled_label`]), or the gold amount. The model is the record's `mesh` scaled by its `scale`
/// at the item's coordinates (`GameEngineInboundInterface::CreateItem`, no lay-flat turn). An item is
/// dressed once its model is built ([`ItemDressed`]).
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn dress_ground_items(
    mut commands: Commands,
    new: Query<(Entity, &GroundItem), Without<ItemDressed>>,
    mut fonts: ResMut<gd_ui_kit::text::FontCache>,
    windows: Res<Window>,
    ui_scale: Res<gd_ui_kit::state::settings::UiScaleOption>,
    styles: Res<gd_game::item_style::ItemStyles>,
    mut a: CharAssets,
    mut seq: ResMut<gd_ui_kit::UiSeqCounter>,
) {
    let win = &*windows;
    let db = a.data.db;
    for (e, gi) in &new {
        let record = gi
            .item
            .as_ref()
            .map_or(gd_game::loot::GOLD_RECORD, |i| i.base_name.as_str());
        let rec = db.get(record);
        let model = match rec.and_then(|r| r.str("mesh")).map(|m| a.model_ready(m)) {
            Some(Ready::Loading) => continue,
            Some(Ready::Done(model)) => Some(model),
            Some(Ready::Failed) | None => None,
        };
        commands.entity(e).try_put(ItemDressed);
        let mut beam = None;
        let (label, color) = match &gi.item {
            Some(item) => {
                let Some(r) = gd_sim::items::resolve(db, item) else {
                    continue;
                };
                beam = beam_record(db, &r, "Loop");
                styled_label(&styles, fonts.tags, db, &r)
            }
            None => {
                // The name tag is the `OneShot_Gold` record's `description` (`gd_game::loot::GOLD_RECORD`).
                let name_tag = rec.and_then(|r| r.str("description")).unwrap_or_default();
                let (label, color) =
                    gd_sim::items::naming::money_label(fonts.tags, name_tag, gi.gold);
                (
                    label,
                    color.map_or(gd_sim::items::Classification::Common.rgb(), |c| {
                        [c[0], c[1], c[2]]
                    }),
                )
            }
        };
        let scale = rec
            .and_then(|r| r.f32("scale"))
            .filter(|s| *s > 0.0)
            .unwrap_or(1.0);
        let body_tf = Transform::from_scale(Vec3::splat(scale));
        // Unscaled: `Item::CreateBeamLoop` attaches the beam without the mesh scale.
        let com = model.as_ref().map_or(Vec3::ZERO, |m| {
            gd_game_core::character::mesh_of(&a.msh, &a.asset(m).msh)
                .bounding_box
                .map_or(Vec3::ZERO, |(lo, hi)| {
                    (Vec3::from(lo) + Vec3::from(hi)) * 0.5
                })
        });
        commands.entity(e).try_put(CentreOfMass(com));
        if let Some(m) = &model {
            let msh = gd_game_core::character::mesh_of(&a.msh, &a.asset(m).msh);
            let bounds = match msh.bounding_box {
                Some((lo, hi)) => Some((Vec3::from(lo) * scale, Vec3::from(hi) * scale)),
                None if !msh.vertices.positions.is_empty() => {
                    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
                    for v in &msh.vertices.positions {
                        let q = body_tf.transform_point(Vec3::from(*v));
                        lo = lo.min(q);
                        hi = hi.max(q);
                    }
                    Some((lo, hi))
                }
                None => None,
            };
            if let Some((lo, hi)) = bounds {
                commands
                    .entity(e)
                    .try_put(ModelBounds(gd_sim::bounds::Aabb {
                        center: ((lo + hi) * 0.5).to_array(),
                        half: ((hi - lo) * 0.5).to_array(),
                    }));
            }
        }
        if let Some(record) = beam {
            commands.entity(e).try_put(PendingBeam(record));
        }
        if let Some(model) = model {
            let body = commands.spawn((body_tf, Visibility::default())).id();
            gd_render::model::try_add_child(&mut commands, e, body);
            a.spawn_model(&mut commands, body, &model);
            // The mesh's own `CreateEntity` effects (`Actor::CreateAttachmentsFromMesh`).
            gd_render::fx::spawn_mesh_attachments(&mut commands, &a.data, a.asset(&model), body);
        }
        let (root, backgrounds) = label_box(
            &mut commands,
            &mut seq,
            &mut a,
            &mut fonts,
            (
                ui_scale.factor(win.physical_size().x, win.physical_size().y),
                1.0 / win.scale_factor(),
            ),
            &label,
            Color::srgb(color[0], color[1], color[2]),
        );
        commands.entity(root).put(ItemLabel {
            owner: e,
            offsets: None,
            backgrounds,
            lit: false,
        });
    }
}

/// An item's label text and colour, restyled by the first matching item style (a port addition).
fn styled_label(
    styles: &gd_game::item_style::ItemStyles,
    tags: &gd_formats::text::TagTable,
    db: &gd_formats::vfs::Database,
    r: &gd_sim::items::ResolvedItem,
) -> (String, [f32; 3]) {
    use gd_sim::items::item_style::{Name, StyledItem};
    let mut name = gd_sim::items::naming::item_name(tags, r);
    let stock = || gd_ui::character::name_color(db, r.display_color_index());
    let styled = StyledItem::new(r, db.get(&r.item.base_name), Name::Shown(&name));
    let Some(style) = styles.style(&styled) else {
        return (name, stock());
    };
    let color = style.rgb().unwrap_or_else(stock);
    style.apply_tag(&mut name);
    (name, color)
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn restyle_labels(
    mut commands: Commands,
    styles: Res<gd_game::item_style::ItemStyles>,
    labels: Query<(Entity, &ItemLabel)>,
    items: Query<&GroundItem>,
    mut fonts: ResMut<gd_ui_kit::text::FontCache>,
    windows: Res<Window>,
    ui_scale: Res<gd_ui_kit::state::settings::UiScaleOption>,
    mut a: CharAssets,
    mut seq: ResMut<gd_ui_kit::UiSeqCounter>,
) {
    if !styles.is_changed() || labels.is_empty() {
        return;
    }
    let win = &*windows;
    let db = a.data.db;
    for (le, l) in &labels {
        let Some(r) = items
            .get(l.owner)
            .ok()
            .and_then(|g| g.item.as_ref())
            .and_then(|it| gd_sim::items::resolve(db, it))
        else {
            continue;
        };
        let (label, color) = styled_label(&styles, fonts.tags, db, &r);
        commands.entity(le).try_despawn();
        let (root, backgrounds) = label_box(
            &mut commands,
            &mut seq,
            &mut a,
            &mut fonts,
            (
                ui_scale.factor(win.physical_size().x, win.physical_size().y),
                1.0 / win.scale_factor(),
            ),
            &label,
            Color::srgb(color[0], color[1], color[2]),
        );
        commands.entity(root).put(ItemLabel {
            owner: l.owner,
            offsets: l.offsets,
            backgrounds,
            lit: false,
        });
    }
}

/// The label box (`UIWorldDescManager::Draw`): the rollover style's background ([`label_background`]) and
/// border bitmaps around the name, tinted with the rarity colour; text size + 6.
/// PORT: the border pieces lie inside the box as the tooltip's.
fn label_box(
    commands: &mut Commands,
    seq: &mut gd_ui_kit::UiSeqCounter,
    a: &mut CharAssets,
    fonts: &mut gd_ui_kit::text::FontCache,
    (s, inv): (f32, f32),
    text: &str,
    tint: Color,
) -> (Entity, [[f32; 4]; 2]) {
    let rec = a
        .data
        .db
        .get(LABEL_STYLE_HOLDER)
        .and_then(|r| r.str("uiGroundItemRolloverStyle"))
        .and_then(|p| a.data.db.get(p));
    let f = |k: &str, d: f32| rec.as_ref().and_then(|r| r.f32(k)).unwrap_or(d);
    let backgrounds = [
        [
            f("backgroundColorRed", 0.03),
            f("backgroundColorGreen", 0.03),
            f("backgroundColorBlue", 0.04),
            f("backgroundColorAlpha", 0.75),
        ],
        [
            f("backgroundHighlightColorRed", 0.4),
            f("backgroundHighlightColorGreen", 0.4),
            f("backgroundHighlightColorBlue", 0.5),
            f("backgroundHighlightColorAlpha", 0.7),
        ],
    ];
    let px = |v: f32| Val::Px(v * inv);
    let root = commands
        .spawn((
            Node {
                padding: UiRect::all(px(LABEL_PAD)),
                ..default()
            },
            UiSeq(seq.tick()),
            label_background(backgrounds[0]),
            Visibility::Hidden,
            GlobalZIndex(gd_ui_kit::Z_WORLD_TEXT),
        ))
        .id();
    let style_path = rec
        .and_then(|r| r.str("style"))
        .unwrap_or("records/ui/styles/text/style_textwhite_sizen_bold.dbr");
    let style = fonts.style(&a.data, style_path);
    let font = style.as_ref().and_then(|st| fonts.font(&a.data, st.font));
    let text_node = match (style, font) {
        (Some(style), Some(font)) => {
            let size = style.scaled_size(s);
            let v = fonts.loaded_mut(font).bitmap(size, style.flags, text);
            // The box hugs the visible pixels: the layout extent and the glyph quads both carry empty space
            // (the line's leading, the atlas cells' margins), which would leave the text low and right in the
            // padded box.
            // Vertically the ink is widened to the style's cap-to-descender band (the ink of "Hg", in layout
            // coordinates), so every label of one style is equally tall whatever its letters.
            let ink_y = |t: &gd_ui_kit::text::TextImage| {
                (
                    t.offset.y + t.ink[0].y as f32,
                    t.offset.y + t.ink[1].y as f32,
                )
            };
            let band = gd_ui_kit::text::rasterize(v.font(), v.atlas(), &style, size, "Hg")
                .map_or((f32::MAX, f32::MIN), |t| ink_y(&t));
            let ti = gd_ui_kit::text::rasterize(v.font(), v.atlas(), &style, size, text);
            // (box width, box height, image offset inside the box)
            let (w, h, at) = ti.as_ref().map_or((0.0, 0.0, Vec2::ZERO), |t| {
                let (y0, y1) = ink_y(t);
                let (top, bottom) = (band.0.min(y0), band.1.max(y1));
                (
                    (t.ink[1].x - t.ink[0].x) as f32,
                    (bottom - top).round(),
                    Vec2::new(-(t.ink[0].x as f32), (t.offset.y - top).round()),
                )
            });
            let n = commands
                .spawn((
                    Node {
                        left: px(0.0),
                        top: px(0.0),
                        width: px(w),
                        height: px(h),
                        ..default()
                    },
                    UiSeq(seq.tick()),
                ))
                .id();
            if let Some(ti) = ti {
                let img = a.images.add(ti.image);
                let g = commands
                    .spawn((
                        Node {
                            left: px(at.x),
                            top: px(at.y),
                            width: px(ti.size.x as f32),
                            height: px(ti.size.y as f32),
                            ..default()
                        },
                        UiSeq(seq.tick()),
                        ImageNode {
                            color: tint,
                            ..ImageNode::new(img)
                        },
                    ))
                    .id();
                commands.entity(n).add_child(g);
            }
            n
        }
        _ => {
            warn!(
                "loot label: style ",
                style_path, " or its font did not load"
            );
            commands.spawn((Node::default(), UiSeq(seq.tick()))).id()
        }
    };
    commands.entity(root).add_child(text_node);
    let mut tex = |key: &str| -> Option<(Handle<Image>, Vec2)> {
        let path = rec?.str(key)?;
        let h = a
            .textures
            .get(&a.data, gd_formats::sym::Sym::new(path), &mut a.images)?;
        let sz = a.images.get(&h)?.size().as_vec2() * s;
        Some((h, sz.round()))
    };
    let piece = |commands: &mut Commands,
                 seq: &mut gd_ui_kit::UiSeqCounter,
                 t: Option<(Handle<Image>, Vec2)>,
                 node: Node| {
        if let Some((h, _)) = t {
            let e = commands
                .spawn((Node { ..node }, UiSeq(seq.tick()), ImageNode::new(h)))
                .id();
            commands.entity(root).add_child(e);
        }
    };
    let (top, bottom, left, right) = (
        tex("topTexture"),
        tex("bottomTexture"),
        tex("leftTexture"),
        tex("rightTexture"),
    );
    let th = |t: &Option<(Handle<Image>, Vec2)>, w: bool| {
        t.as_ref().map_or(0.0, |t| if w { t.1.x } else { t.1.y })
    };
    let (bt, bb, bl, br) = (
        th(&top, false),
        th(&bottom, false),
        th(&left, true),
        th(&right, true),
    );
    piece(
        commands,
        seq,
        top,
        Node {
            left: px(bl),
            right: px(br),
            top: px(0.0),
            height: px(bt),
            ..default()
        },
    );
    piece(
        commands,
        seq,
        bottom,
        Node {
            left: px(bl),
            right: px(br),
            bottom: px(0.0),
            height: px(bb),
            ..default()
        },
    );
    piece(
        commands,
        seq,
        left,
        Node {
            top: px(bt),
            bottom: px(bb),
            left: px(0.0),
            width: px(bl),
            ..default()
        },
    );
    piece(
        commands,
        seq,
        right,
        Node {
            top: px(bt),
            bottom: px(bb),
            right: px(0.0),
            width: px(br),
            ..default()
        },
    );
    for (k, l, t) in [
        ("upperLeftTexture", true, true),
        ("upperRightTexture", false, true),
        ("lowerLeftTexture", true, false),
        ("lowerRightTexture", false, false),
    ] {
        let p = tex(k);
        let sz = p.as_ref().map_or(Vec2::ZERO, |p| p.1);
        let mut n = Node {
            width: px(sz.x),
            height: px(sz.y),
            ..default()
        };
        if l {
            n.left = px(0.0)
        } else {
            n.right = px(0.0)
        }
        if t {
            n.top = px(0.0)
        } else {
            n.bottom = px(0.0)
        }
        piece(commands, seq, p, n);
    }
    (root, backgrounds)
}

/// The label's background (`UIRolloverWidget::Draw`): a vertical gradient from the colour at the top to it plus
/// 0.2 per channel (at most 1) at the bottom, same alpha, scaled by `UIRolloverWidget.colorAlpha` (1 with
/// the mouse, 0.55 for an out-of-reach label with a gamepad).
fn label_background(c: [f32; 4]) -> BackgroundGradient {
    let top = Color::srgba(c[0], c[1], c[2], c[3]);
    let bottom = Color::srgba(
        (c[0] + 0.2).min(1.0),
        (c[1] + 0.2).min(1.0),
        (c[2] + 0.2).min(1.0),
        c[3],
    );
    BackgroundGradient { top, bottom }
}

fn drop_orphan_labels(
    mut commands: Commands,
    labels: Query<(Entity, &ItemLabel)>,
    items: Query<(), With<GroundItem>>,
) {
    for (e, l) in &labels {
        if !items.contains(l.owner) {
            commands.entity(e).try_despawn();
        }
    }
}

/// The point an item's label is projected from (`UIWorldDescManager::FindWorldPosition`).
fn label_anchor(gt: &GlobalTransform, com: Option<&CentreOfMass>) -> Vec3 {
    gt.transform_point(com.map_or(Vec3::ZERO, |c| c.0))
}

type LabelRect = [f32; 4];

fn overlaps(a: &LabelRect, b: &LabelRect) -> bool {
    b[0] + b[2] > a[0] && b[0] < a[0] + a[2] && b[1] + b[3] > a[1] && b[1] < a[1] + a[3]
}

/// `UIWorldDescManager::StackLabel`: a label overlapping an earlier one (`placed`) goes above it
/// (`y = other.y − 4 − h`), repeated; off the top of the screen it is `None`. Within 4 px it stays put.
fn stack_label(natural: LabelRect, placed: &[LabelRect]) -> Option<LabelRect> {
    let mut r = natural;
    while let Some(o) = placed.iter().find(|o| overlaps(&r, o)) {
        r[1] = o[1] - LABEL_GAP - r[3];
        if r[1] + r[3] < 0.0 {
            return None;
        }
    }
    if (r[1] - natural[1]).abs() <= LABEL_GAP {
        r = natural;
    }
    Some(r)
}

/// `UIWorldDescManager::Update`: per label id, last frame's offsets from the natural y (the
/// smoothed stacked offset `t`, the shown one `c`); the new stacked offset is approached by min(5·dt, 1) of the gap,
/// and the shown one moves towards that by min((d²·0.2 + 50)·dt, 400·dt, d). A new label shows at its natural y
/// with `t` = its stacked offset.
fn animate_offset(prev: Option<(f32, f32)>, stacked: f32, dt: f32) -> (f32, f32) {
    let (t, c) = match prev {
        Some((t, c)) => (t + (stacked - t) * (dt * 5.0).min(1.0), c),
        None => (stacked, 0.0),
    };
    let d = (t - c).abs();
    let step = ((d * d * 0.2 + 50.0) * dt).min(dt * 400.0).min(d);
    (t, if t <= c { c - step } else { c + step })
}

/// Places the labels in the engine's order (`UIWorldDescManager::SortLabels`; PORT: entity index, not object
/// id), stacked and animated; then selects the label under the cursor, else the world-hovered item's.
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // flat borrowed state and tuple queries
fn place_labels(
    windows: Res<Window>,
    (mut hovered, mut listed): (ResMut<HoveredLabel>, ResMut<ListedLabels>),
    cams: Query<(&Camera, &GlobalTransform), With<gd_game_core::camera::GameCamera>>,
    items: Query<
        (
            &GlobalTransform,
            Has<FilteredOut>,
            Option<&gd_game::loot::Tossed>,
            Option<&CentreOfMass>,
        ),
        With<GroundItem>,
    >,
    time: Res<Time>,
    mut labels: Query<(
        Entity,
        &mut ItemLabel,
        &mut Node,
        &mut Visibility,
        &ComputedNode,
        &mut BackgroundGradient,
    )>,
    (options, controller): (
        Res<gd_game_core::options::GameOptions>,
        Res<crate::controller_target::ControllerPick>,
    ),
    (models, buttons, capture): (
        Query<(&GlobalTransform, &ModelBounds), (With<GroundItem>, Without<Unpickable>)>,
        Res<ButtonInput<MouseButton>>,
        Res<gd_ui::state::inventory::UiCapture>,
    ),
    (mut commands, glow): (Commands, Query<Entity, With<LabelGlow>>),
    mut scratch: Local<LabelScratch>,
) {
    let LabelScratch {
        shown,
        shown_scratch,
        placed,
        drawn,
        want,
        cur,
    } = &mut *scratch;
    let Some((cam, cam_gt)) = cams.single() else {
        hovered.0 = None;
        listed.0.clear();
        listed.1 = None;
        sync_label_glow(&mut commands, &glow, &listed, want, cur);
        return;
    };
    let screen = cam.screen_projection(cam_gt);
    let sf = windows.scale_factor();
    shown.clear();
    for (le, mut l, _, mut vis, computed, _) in &mut labels {
        let p = items
            .get(l.owner)
            .ok()
            .and_then(|(gt, filtered, toss, com)| {
                let filtered = filtered || toss.is_some_and(|t| t.wait > 0.0);
                let near = cam_gt.translation().distance(gt.translation()) < 80.0;
                (!filtered && near)
                    .then(|| screen.world_to_viewport(label_anchor(gt, com)).ok())
                    .flatten()
            });
        match p {
            Some(p) => {
                let size = computed.size();
                let x = (p.x * sf - size.x * 0.5).floor();
                let y = (p.y * sf - size.y * 0.5 - LABEL_LIFT).floor();
                shown.push((l.owner, le, [x, y, size.x, size.y]));
            }
            None => {
                vis.set_if_neq(Visibility::Hidden);
                if l.offsets.is_some() {
                    l.offsets = None;
                }
            }
        }
    }
    // u32 index key, every frame.
    shown.radix_sort_by_key(shown_scratch, |(owner, _, _)| owner.index_u32());
    // Write only on change: an unconditional rewrite marks `ListedLabels` changed every frame and
    // re-triggers its readers (the hover outline).
    if listed.0.len() != shown.len() || listed.0.iter().zip(shown.iter()).any(|(a, s)| *a != s.0) {
        listed.0.clear();
        listed.0.extend(shown.iter().map(|s| s.0));
    }
    let dt = time.delta_secs();
    placed.clear();
    drawn.clear();
    for &(owner, le, natural) in shown.iter() {
        let Ok((_, mut l, mut node, mut vis, _, _)) = labels.get_mut(le) else {
            continue;
        };
        let Some(r) = stack_label(natural, placed) else {
            vis.set_if_neq(Visibility::Hidden);
            if l.offsets.is_some() {
                l.offsets = None;
            }
            continue;
        };
        placed.push(r);
        let (t, c) = animate_offset(l.offsets, r[1] - natural[1], dt);
        if l.offsets != Some((t, c)) {
            l.offsets = Some((t, c));
        }
        // A rewritten `Node` is laid out again: only a moved label is written.
        let (left, top) = (Val::Px(natural[0] / sf), Val::Px((natural[1] + c) / sf));
        if node.left != left {
            node.left = left;
        }
        if node.top != top {
            node.top = top;
        }
        vis.set_if_neq(Visibility::Visible);
        drawn.push((owner, [natural[0], natural[1] + c, natural[2], natural[3]]));
    }
    let cursor = gd_ui_kit::cursor_px(&windows).map(|p| p / windows.scale_factor());
    let ko_item = match controller.0 {
        gd_game_actors::controller_target::Pick::Item(e) if options.int(Opt::MovementType) == 2 => {
            Some(e)
        }
        _ => None,
    };
    let fresh = !buttons.any_pressed([MouseButton::Left, MouseButton::Right])
        || buttons.any_just_pressed([MouseButton::Left, MouseButton::Right]);
    let model = || {
        cursor
            .filter(|_| fresh && !capture.0)
            .and_then(|c| screen.viewport_to_world(c).ok())
            .and_then(|ray| model_under(ray, drawn, &models))
    };
    let world = ko_item
        .filter(|e| drawn.iter().any(|(o, _)| o == e))
        .or_else(model);
    let hover = cursor.and_then(|c| label_at(c * sf, drawn)).or(world);
    if hovered.0 != hover {
        hovered.0 = hover;
    }
    let selected = hover.filter(|_| fresh);
    if listed.1 != selected {
        listed.1 = selected;
    }
    for (_, mut l, _, _, _, mut bg) in &mut labels {
        let lit = hover == Some(l.owner);
        if l.lit != lit {
            l.lit = lit;
            *bg = label_background(l.backgrounds[lit as usize]);
        }
    }
    sync_label_glow(&mut commands, &glow, &listed, want, cur);
}

#[derive(Default)]
struct LabelScratch {
    shown: Vec<(Entity, Entity, LabelRect)>,
    /// `shown`'s sort scratch.
    shown_scratch: Vec<(Entity, Entity, LabelRect)>,
    placed: Vec<LabelRect>,
    drawn: Vec<(Entity, LabelRect)>,
    want: Vec<Entity>,
    cur: Vec<Entity>,
}

fn sync_label_glow(
    commands: &mut Commands,
    glow: &Query<Entity, With<LabelGlow>>,
    listed: &ListedLabels,
    want: &mut Vec<Entity>,
    cur: &mut Vec<Entity>,
) {
    want.clear();
    want.extend(listed.0.iter().chain(listed.1.iter()).copied());
    want.unstable_sort();
    want.dedup();
    cur.clear();
    cur.extend(glow.iter());
    cur.unstable_sort();
    for e in cur.iter().filter(|e| want.search(e).is_err()) {
        commands.entity(*e).try_strip::<LabelGlow>();
    }
    for e in want.iter().filter(|e| cur.search(e).is_err()) {
        commands.entity(*e).try_put(LabelGlow);
    }
}

/// The ground item whose label is under the cursor (physical px), `UIWorldDescManager::Update`: drawn rects
/// tested from the last placed to the first, half-open `[x, x + w) × [y, y + h)`.
fn label_at(cursor: Vec2, drawn: &[(Entity, LabelRect)]) -> Option<Entity> {
    drawn
        .iter()
        .rev()
        .find(|(_, r)| {
            cursor.x >= r[0] && cursor.x < r[0] + r[2] && cursor.y >= r[1] && cursor.y < r[1] + r[3]
        })
        .map(|(e, _)| *e)
}

/// Test hook: `GD_DROP_ITEMS=record;record` drops those items (and 25 iron) around the player, or
/// `GD_DROP_AFTER` seconds after it exists.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
#[cfg(feature = "dev")]
fn test_drops(
    hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    mut done: Local<bool>,
    mut since: Local<f32>,
    time: Res<Time>,
    players: Query<&Transform, With<Player>>,
    a: CharAssets,
) {
    if *done {
        return;
    }
    if players.is_empty() {
        return;
    }
    *since += time.delta_secs();
    if hooks.items.drop_after.is_some_and(|d| *since < d) {
        return;
    }
    let Some(v) = hooks.items.drop_items.as_deref() else {
        *done = true;
        return;
    };
    let Some(tf) = players.single() else { return };
    *done = true;
    let idb = a.data.db;
    let at = tf.translation + Vec3::new(2.5, 0.0, 0.0);
    let items: Vec<_> = v
        .split(';')
        .filter(|s| !s.is_empty())
        .map(|rec| gd_formats::save::item::Item {
            base_name: rec.into(),
            stack_count: 1,
            ..Default::default()
        })
        .collect();
    drop_loot(&mut commands, idb, at, items, &[25]);
}
