//! The player's overhead health ("(6,519/6,519)" over a small green bar),
//! the world actor description (`records/ui/inworld/
//! worldactordescription.dbr`, loader `WorldActorDescription::Load`).
//!
//! Grim Dawn.exe:
//! - shown for the main player when the `playerHealth` option is
//!   on, which it is by default (`Options::Options`, Engine.dll); with
//!   `healthBarsPercent` (off by default) the text would be a
//!   percentage (`WorldActorDescription::AddEntry`);
//! - text `tagHUDHealth_Head` "({%t0}/{%t1})" with the current and maximum
//!   life as integers with thousands separators (`UI::FormatThousands`; the current life is
//!   `Character::GetCurrentLifeInt`, [`life_int`]: a living character never reads 0), in the
//!   `healthValuesBox` text box (`actor_head_health.dbr`: x −2, y −40,
//!   `style_special_enemyhealth`);
//! - anchor (`WorldActorDescription::ComputeAnchor` / `AddEntry`): the actor's position raised by
//!   the top of its mesh's bounding box (`GraphicsMesh` bounds: centre.y +
//!   half.y = msh chunk 10's max.y) plus the record's `worldDescOffset`,
//!   projected and rounded, then moved up by (`interactIconPosition` + 90) ×
//!   the zoom scale, 1.2 − 0.4 × (camera distance − min) / (max − min)
//!   (`WorldActorDescription::Update`: `WorldActorDescription.iconRaise` = 90, `WorldActorDescription.zoomScale`);
//! - draw (`WorldActorDescription::Draw`): the text box as wide as the text, centred on the
//!   anchor; the main player's bar `playerHealthBar`
//!   (`actor_head_healthbar_player.dbr`; `largePlayerHealthBar` with `playerBarsLarge`,
//!   113 x 15 px) centred on the anchor x with its top at the anchor y, filled to
//!   clamp(life / max, 0.02, 1) of the upper / lower display range
//!   (`GetUpper/LowerHealthDisplayPercentage`, 100 / 0 here).
//!
//! Options (`gd_game_core::options`): the main player's entry exists only with
//! `playerLocalBar` (`WorldActorDescription::ShouldShow`); then the text shows with
//! `playerHealth` and the bar with `playerBars`.
//!
//! PORT: the bar's empty bitmap is drawn under the fill (`renderBackground`
//! is not set on this record; the real bar shows a dark track).
//!
//! Other characters (Grim Dawn.exe, same widget): an entry per
//! character entering view (`WorldActorDescription::OnCharacterEnterView`) unless
//! `WorldActorDescription::ShouldShow` skips it:
//! one that is not alive, visible, targetable (`IsTargetable`) or anger-causing
//! (`CausesAnger`: the training dummy, a dormant host, totems),
//! NPCs, friends of the main player (`FactionManager::IsFriend`), a player's
//! pets without `petBars`, the main player without
//! `playerLocalBar`. PORT: `IsTargetable` is not tested. The entry (`WorldActorDescription::AddEntry`) keeps the
//! classification (`ResolveMonsterClassificationEnum`: Common 0 … SuperBoss
//! 5), the "(cur/max)" text (`tagHUDHealthPercent_Head` with `healthBarsPercent`), the
//! fill and whether the character was ever hit (`PlayStats::
//! GetHitsReceived`). Draw (`WorldActorDescription::Draw`) for a monster:
//! - undamaged (never hit and full life) without `monsterBarsUndamaged`,
//!   or `monsterBars` off: only the classification icon
//!   with `monsterIcons`, centred on the anchor: Hero `heroIcon`,
//!   Boss / SuperBoss `nemesisIcon`, Quest `bossIcon` (the loader's order:
//!   hero, boss, nemesis);
//! - else: the text with `monsterHealth`, as for the player; the
//!   bar `monsterHealthBar` (`largeMonsterHealthBar` with `monsterBarsLarge`,
//!   for Common / Champion, or `bossBarsLarge`, for Hero and
//!   above) centred on the anchor x and vertically on the small icon's centre
//!   line (`heroIconSmall` y offset + half its height − half the bar's); for
//!   Hero / Boss / Quest / SuperBoss the small icon on both sides, its left
//!   edge at anchor x − icon w / 2 ± (12 × UI scale + bar w / 2).
//!
//! PORT: "hit received" is life below its maximum; the anchor uses the
//! record's mesh top × the creature's `scale`; bars sit under the windows
//! (the engine draws the world widgets before the UI).
use super::Ui;
use crate::prelude::*;
use gd_formats::options::Opt;
use gd_formats::ui::{BarGraph, Rect as URect, TextBox, Widget};
use gd_game_core::data::GameData;
use gd_game_core::player::Player;

const HEALTH_TEXT: &str = "records/ui/inworld/actor_head_health.dbr";
const HEALTH_BAR: &str = "records/ui/inworld/actor_head_healthbar_player.dbr";
/// The player's bar with `playerBarsLarge`: 113 x 15 px instead of 75 x 5.
const HEALTH_BAR_LARGE: &str = "records/ui/inworld/actor_head_largehealthbar_player.dbr";
const PLAYER_RECORD: &str = "records/creatures/pc/malepc01.dbr";

pub struct OverheadPlugin;

impl Plugin for OverheadPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            (player_health, monster_bars)
                .after(anvil_scene::transform::TransformSystems::Propagate)
                .before(UiSystems::Layout)
                .in_set(gd_ui_kit::UiPlaySet),
        );
    }
}

struct OverheadRoot;
anvil_ecs::components!(OverheadRoot);

struct MonsterBar {
    owner: Entity,
    frame: u32,
}
anvil_ecs::components!(MonsterBar);

struct OverheadFill {
    w: f32,
    full: UVec2,
    inv: f32,
}
anvil_ecs::components!(OverheadFill);

impl OverheadFill {
    fn set(&self, node: &mut Mut<Node>, img: &mut Mut<ImageNode>, ratio: f32) {
        let w = Val::Px((self.w * ratio).round() * self.inv);
        if node.width != w {
            node.width = w;
        }
        super::set_image_src(
            img,
            URect::new(0.0, 0.0, self.full.x as f32 * ratio, self.full.y as f32),
        );
    }
}

fn place_root(node: &mut Mut<Node>, anchor: Vec2, inv: f32) {
    let (l, t) = (Val::Px(anchor.x * inv), Val::Px(anchor.y * inv));
    if node.left != l || node.top != t {
        node.left = l;
        node.top = t;
    }
}

fn spawn_widget_root(
    commands: &mut Commands,
    seq: &mut gd_ui_kit::UiSeqCounter,
    marker: impl Bundle,
    anchor: Vec2,
    inv: f32,
) -> Entity {
    commands
        .spawn((
            marker,
            Node {
                left: Val::Px(anchor.x * inv),
                top: Val::Px(anchor.y * inv),
                ..default()
            },
            UiSeq(seq.tick()),
            GlobalZIndex(gd_ui_kit::Z_WORLD_TEXT),
        ))
        .id()
}

fn health_text_at(ui: &mut Ui) -> Option<super::TextAt> {
    let rec = ui.record(HEALTH_TEXT)?;
    let tb = TextBox::from_record(rec);
    Some(super::TextAt::Line {
        style: rec.str("style")?,
        at: Vec2::new(ui.sc(tb.rect.x), ui.sc(tb.rect.y)),
        centre: true,
        tint: Color::srgba(1.0, 1.0, 1.0, 1.0),
    })
}

/// `Character::GetCurrentLifeInt`: the life shown as an integer: 0 at or below 0, 1 for any life up to 1 (a
/// living character never reads 0), else truncated.
pub fn life_int(life: f32) -> i64 {
    if life <= 1.0 {
        i64::from(life > 0.0)
    } else {
        life as i64
    }
}

/// `1234567` → "1,234,567" (`UI::FormatThousands`).
pub fn thousands(n: i64) -> String {
    let mut out = String::new();
    thousands_into(&mut out, n);
    out
}

/// [`thousands`] appended to `out`.
pub fn thousands_into(out: &mut String, n: i64) {
    let mut digits = [0u8; 20];
    let (mut v, mut len) = (n.unsigned_abs(), 0);
    loop {
        digits[len] = b'0' + (v % 10) as u8;
        len += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if n < 0 {
        out.push('-');
    }
    for i in (0..len).rev() {
        out.push(digits[i] as char);
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
    }
}

/// Top of the player's mesh bounds (msh chunk 10 max.y) and the record's
/// `worldDescOffset` / `interactIconPosition`.
#[derive(Default)]
struct PlayerMetrics {
    top: Option<f32>,
    desc_offset: f32,
    icon_offset: f32,
}

struct PlayerWidget {
    key: (UVec2, u32, u64, (bool, bool), bool),
    root: Entity,
    fill: Option<Entity>,
    text: Option<Entity>,
    numbers: (i64, i64),
}

fn player_text(fonts: &super::text::FontCache, (cur, max): (i64, i64)) -> String {
    let fmt = fonts.tag("tagHUDHealth_Head");
    if fmt == "tagHUDHealth_Head" {
        format!("(", thousands(cur), "/", thousands(max), ")")
    } else {
        fmt.replace("{%t0}", "%t0")
            .replace("{%t1}", "%t1")
            .replace("%t0", &thousands(cur))
            .replace("%t1", &thousands(max))
    }
}

#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
#[inline(never)]
fn player_health(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    (mut bodies, mut meshes): (
        ResMut<gd_game_core::creature::BodyCache>,
        ResMut<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    ),
    values: Res<super::HudVitals>,
    player: Query<&GlobalTransform, With<Player>>,
    cams: Query<(&Camera, &GlobalTransform, &gd_game_core::camera::GameCamera)>,
    roots: Query<(Entity, &super::RootFrame), With<OverheadRoot>>,
    frame: Res<anvil_app::frame::FrameCount>,
    (mut metrics, mut shown): (Local<Option<PlayerMetrics>>, Local<Option<PlayerWidget>>),
    options: Res<gd_game_core::options::GameOptions>,
    mut assets: gd_ui_kit::UiAssets,
    (mut nodes, mut fills, mut texts): (
        Query<&mut Node, (With<OverheadRoot>, Without<OverheadFill>)>,
        Query<(&OverheadFill, &mut Node, &mut ImageNode), Without<OverheadRoot>>,
        Query<&mut super::LiveText>,
    ),
) {
    if fresh.begun() {
        *metrics = Default::default();
        *shown = Default::default();
    }
    let (win, Some(ptf), Some((cam, cam_tf, gc))) = (&*window, player.single(), cams.single())
    else {
        return;
    };
    let size = win.physical_size();
    if size.x == 0 || size.y == 0 {
        return;
    }
    let m = metrics.get_or_insert_with(|| {
        let rec = data.db.get(PLAYER_RECORD);
        let top = rec
            .and_then(|r| r.str("mesh"))
            .and_then(|p| bodies.get(&mut meshes, &data, p))
            .and_then(|h| gd_game_core::character::mesh_of(&meshes, &h).bounding_box)
            .map(|(_, max)| max[1]);
        let f = |k: &str| rec.and_then(|r| r.i32(k)).unwrap_or(0) as f32;
        PlayerMetrics {
            top,
            desc_offset: f("worldDescOffset"),
            icon_offset: f("interactIconPosition"),
        }
    });
    let head = ptf.translation() + Vec3::Y * (m.top.unwrap_or(2.0) + m.desc_offset);
    let Ok(p) = cam.screen_projection(cam_tf).world_to_viewport(head) else {
        return;
    };
    let span = (gc.distance_max - gc.distance_min).max(1e-3);
    let zoom = 1.2 - (gc.distance - gc.distance_min) / span * 0.4;
    let p = (p * win.scale_factor()).round();
    let anchor = Vec2::new(p.x, p.y - (m.icon_offset + 90.0) * zoom);
    let numbers = (life_int(values.health), values.health_max.max(1.0) as i64);
    let ratio = (numbers.0 as f32 / numbers.1 as f32).clamp(0.02, 1.0);
    // `WorldActorDescription::ShouldShow`: the main player's entry exists only with `playerLocalBar`.
    let local = options.flag(Opt::PlayerLocalBar);
    let show = (
        local && options.flag(Opt::PlayerHealth),
        local && options.flag(Opt::PlayerBars),
    );
    let large = options.flag(Opt::PlayerBarsLarge);
    let key = (
        size,
        assets.scale(size).to_bits(),
        assets.fonts.generation,
        show,
        large,
    );
    let inv = 1.0 / win.scale_factor();
    let same = shown.as_ref().is_some_and(|w| w.key == key);
    super::retire_roots(
        &mut commands,
        || roots.iter().map(|(e, f)| (e, f.0)),
        frame.0,
        !same,
        show == (false, false),
    );
    if let Some(w) = shown.as_mut().filter(|_| same) {
        if let Ok(mut node) = nodes.get_mut(w.root) {
            place_root(&mut node, anchor, inv);
        }
        if let Some(Ok((f, mut node, mut img))) = w.fill.map(|e| fills.get_mut(e)) {
            f.set(&mut node, &mut img, ratio);
        }
        if w.numbers != numbers {
            w.numbers = numbers;
            if let Some(e) = w.text
                && let Ok(mut live) = texts.get_mut(e)
            {
                let text = player_text(&assets.fonts, numbers);
                live.set(e, &text, &mut commands, &data, &mut assets);
            }
        }
        return;
    }
    if show == (false, false) {
        *shown = None;
        return;
    }
    let root = spawn_widget_root(&mut commands, &mut assets.seq, OverheadRoot, anchor, inv);
    commands.entity(root).put(super::RootFrame(frame.0));
    let mut ui = assets.ui(
        &mut commands,
        &data,
        root,
        assets.scale(size),
        inv,
        Vec2::new(size.x as f32, size.y as f32),
    );
    let fill = if show.1
        && let Some(Widget::BarGraph(bar)) =
            ui.widget(if large { HEALTH_BAR_LARGE } else { HEALTH_BAR })
    {
        bar_at(&mut ui, &bar, Vec2::ZERO, ratio)
    } else {
        None
    };
    let text = if show.0
        && let Some(at) = health_text_at(&mut ui)
    {
        let text = player_text(ui.fonts, numbers);
        Some(ui.live_text(at, &text))
    } else {
        None
    };
    *shown = Some(PlayerWidget {
        key,
        root,
        fill,
        text,
        numbers,
    });
}

/// A creature record's anchor metrics, classification and foe flag, cached per record (keyed by its interned
/// `&'static str` address) for the session; the foe flag is recomputed when the factions' version changes.
#[derive(Clone)]
struct RecordFacts {
    /// `top_known` false while the mesh still loads (the bar uses 2 m meanwhile).
    top: Option<f32>,
    top_known: bool,
    scale: f32,
    desc_offset: f32,
    icon_offset: f32,
    classification: u8,
    foe: bool,
    foe_version: u64,
}

/// The top of `record`'s mesh box: `None` while the mesh is parsed in the background, `Some(None)`
/// without a mesh or box.
fn mesh_top(
    data: &GameData,
    bodies: &mut gd_game_core::creature::BodyCache,
    meshes: &anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
    record: &str,
) -> Option<Option<f32>> {
    let Some(p) = data.db.get(record).and_then(|r| r.str("mesh")) else {
        return Some(None);
    };
    if !bodies.ready(data, p) {
        return None;
    }
    Some(
        bodies
            .loaded(gd_formats::sym::Sym::new(p))
            .flatten()
            .and_then(|h| gd_game_core::character::mesh_of(meshes, &h).bounding_box)
            .map(|(_, max)| max[1]),
    )
}

fn record_facts(
    data: &GameData,
    bodies: &mut gd_game_core::creature::BodyCache,
    meshes: &anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
    factions: Option<&gd_game_core::factions::PlayerFactions>,
    record: &str,
) -> RecordFacts {
    let rec = data.db.get(record);
    let top = mesh_top(data, bodies, meshes, record);
    let f = |k: &str| rec.and_then(|r| r.i32(k)).unwrap_or(0) as f32;
    let classification = match rec
        .and_then(|r| r.str("monsterClassification"))
        .unwrap_or("Common")
    {
        "Champion" => 1,
        "Hero" => 2,
        "Boss" => 3,
        "Quest" => 4,
        "SuperBoss" => 5,
        _ => 0,
    };
    RecordFacts {
        top: top.flatten(),
        top_known: top.is_some(),
        scale: rec
            .and_then(|r| r.f32("scale"))
            .filter(|s| *s > 0.0)
            .unwrap_or(1.0),
        desc_offset: f("worldDescOffset"),
        icon_offset: f("interactIconPosition"),
        classification,
        foe: gd_game_core::monsters::is_foe(data.db, factions, record),
        foe_version: factions.map_or(0, |f| f.version),
    }
}

const DESC_WIDGET: &str = "records/ui/inworld/worldactordescription.dbr";

type BarSubjects<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static GlobalTransform,
        &'static gd_game_core::combat::Combatant,
        Option<&'static gd_game_core::monsters::Monster>,
        Option<&'static gd_game_actors::pets::Pet>,
        Option<&'static gd_game_actors::combat::MonsterAi>,
        Option<&'static InheritedVisibility>,
    ),
    (
        Without<gd_game_core::combat::Dead>,
        Without<Player>,
        Or<(
            With<gd_game_core::monsters::Monster>,
            With<gd_game_actors::pets::Pet>,
        )>,
    ),
>;

#[derive(Clone, Copy, PartialEq)]
struct Look {
    classification: u8,
    bar: Option<bool>,
    size: UVec2,
    scale: u32,
    generation: u64,
}

type Numbers = (i64, i64, bool, bool);

struct Seen {
    anchor: Vec2,
    look: Look,
    fill: u32,
    numbers: Numbers,
}

/// The index of `owner` in `v`, sorted by entity ([`Result::Err`]: where it would go).
fn find<T>(v: &[(Entity, T)], owner: Entity) -> Result<usize, usize> {
    v.binary_search_by_key(&owner.to_bits(), |(e, _)| e.to_bits())
}

struct Drawn {
    root: Entity,
    look: Look,
    fill: Option<Entity>,
    text: Option<Entity>,
    numbers: Numbers,
}

/// A monster's bar text: "(cur/max)" with thousands separators, the rounded percentage with
/// `healthBarsPercent`, nothing without `monsterHealth`.
fn monster_text(out: &mut String, (cur, max, health, percent): Numbers) {
    out.clear();
    if !health {
    } else if percent {
        let ratio = (cur as f32 / max as f32).clamp(0.02, 1.0);
        thousands_into(out, i64::from((ratio * 100.0 + 0.5) as i32));
        out.push('%');
    } else {
        out.push('(');
        thousands_into(out, cur);
        out.push('/');
        thousands_into(out, max);
        out.push(')');
    }
}

#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
#[inline(never)]
fn monster_bars(
    profiles: Res<gd_game_core::combat::Profiles>,
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    (mut bodies, meshes): (
        ResMut<gd_game_core::creature::BodyCache>,
        Res<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    ),
    subjects: BarSubjects,
    cams: Query<(&Camera, &GlobalTransform, &gd_game_core::camera::GameCamera)>,
    mut bars: Query<(Entity, &MonsterBar, &mut Node), Without<OverheadFill>>,
    frame: Res<anvil_app::frame::FrameCount>,
    options: Res<gd_game_core::options::GameOptions>,
    factions: Option<Res<gd_game_core::factions::PlayerFactions>>,
    mut facts: Local<anvil_platform::collections::IdMap<usize, RecordFacts>>,
    (mut shown, mut live, mut text_buf): (
        Local<Vec<(Entity, Drawn)>>,
        Local<Vec<(Entity, Seen)>>,
        Local<String>,
    ),
    mut assets: gd_ui_kit::UiAssets,
    (mut fills, mut texts): (
        Query<(&OverheadFill, &mut Node, &mut ImageNode), Without<MonsterBar>>,
        Query<&mut super::LiveText>,
    ),
) {
    if fresh.begun() {
        shown.clear();
        facts.clear();
    }
    let (win, Some((cam, cam_tf, gc))) = (&*window, cams.single()) else {
        return;
    };
    let size = win.physical_size();
    if size.x == 0 || size.y == 0 {
        return;
    }
    let screen = cam.screen_projection(cam_tf);
    let inv = 1.0 / win.scale_factor();
    let span = (gc.distance_max - gc.distance_min).max(1e-3);
    let zoom = 1.2 - (gc.distance - gc.distance_min) / span * 0.4;
    let o = |k: Opt| options.flag(k);
    let (bars_on, undamaged, health, icons, large, boss_large, percent, pets) = (
        o(Opt::MonsterBars),
        o(Opt::MonsterBarsUndamaged),
        o(Opt::MonsterHealth),
        o(Opt::MonsterIcons),
        o(Opt::MonsterBarsLarge),
        o(Opt::BossBarsLarge),
        o(Opt::HealthBarsPercent),
        o(Opt::PetBars),
    );
    let faction_version = factions.as_deref().map_or(0, |f| f.version);
    live.clear();
    let (scale, generation) = (assets.scale(size).to_bits(), assets.fonts.generation);
    for (e, gt, c, monster, pet, ai, vis) in &subjects {
        if vis.is_some_and(|v| !v.get()) || c.life <= 0.0 {
            continue;
        }
        // `Character::CausesAnger` false (`WorldActorDescription::ShouldShow`): no widget at all.
        let causes_anger = match (ai, pet) {
            (Some(ai), _) => ai.as_target.causes_anger,
            (None, Some(p)) => p.causes_anger,
            (None, None) => true,
        };
        if !causes_anger {
            continue;
        }
        let (record, is_monster) = match (monster, pet) {
            (Some(m), None) => (m.record.as_str(), true),
            (_, Some(_)) if pets => (monster.map_or("", |m| m.record.as_str()), false),
            _ => continue,
        };
        let f = facts.entry(record.as_ptr() as usize).or_insert_with(|| {
            record_facts(&data, &mut bodies, &meshes, factions.as_deref(), record)
        });
        if !f.top_known
            && let Some(top) = mesh_top(&data, &mut bodies, &meshes, record)
        {
            (f.top, f.top_known) = (top, true);
        }
        if f.foe_version != faction_version {
            f.foe = gd_game_core::monsters::is_foe(data.db, factions.as_deref(), record);
            f.foe_version = faction_version;
        }
        if is_monster && !f.foe {
            continue;
        }
        let head = gt.translation() + Vec3::Y * (f.top.unwrap_or(2.0) * f.scale + f.desc_offset);
        let Ok(p) = screen.world_to_viewport(head) else {
            continue;
        };
        let p = (p * win.scale_factor()).round();
        let anchor = Vec2::new(p.x, p.y - (f.icon_offset + 90.0) * zoom);
        if anchor.x < -200.0
            || anchor.y < -200.0
            || anchor.x > size.x as f32 + 200.0
            || anchor.y > size.y as f32 + 200.0
        {
            continue;
        }
        let max = profiles[c.profile].sheet.life.max(1.0).trunc();
        let cur = life_int(c.life) as f32;
        let ratio = (cur / max).clamp(0.02, 1.0);
        let bar_mode = bars_on && (undamaged || cur < max || pet.is_some());
        let look = if bar_mode {
            Look {
                classification: f.classification,
                bar: Some(if f.classification >= 2 {
                    boss_large
                } else {
                    large
                }),
                size,
                scale,
                generation,
            }
        } else if icons && f.classification >= 2 {
            Look {
                classification: f.classification,
                bar: None,
                size,
                scale,
                generation,
            }
        } else {
            continue;
        };
        live.push((
            e,
            Seen {
                anchor,
                look,
                fill: (ratio * 1000.0) as u32,
                numbers: (cur as i64, max as i64, health, percent),
            },
        ));
    }
    live.sort_unstable_by_key(|(e, _)| e.to_bits());
    for (e, b, _) in &bars {
        let alive = find(&live, b.owner).is_ok();
        let current = alive && find(&shown, b.owner).is_ok_and(|i| shown[i].1.root == e);
        if !current && (b.frame < frame.0 || !alive) {
            commands.entity(e).try_despawn();
        }
    }
    shown.retain(|(o, _)| find(&live, *o).is_ok());
    let s = assets.scale(size);
    for (owner, seen) in live.iter() {
        let owner = *owner;
        let at = find(&shown, owner);
        if let Ok(i) = at
            && shown[i].1.look == seen.look
        {
            let d = &mut shown[i].1;
            if let Ok((_, _, mut node)) = bars.get_mut(d.root) {
                place_root(&mut node, seen.anchor, inv);
            }
            if let Some(Ok((f, mut node, mut img))) = d.fill.map(|e| fills.get_mut(e)) {
                f.set(&mut node, &mut img, seen.fill as f32 / 1000.0);
            }
            if d.numbers != seen.numbers {
                d.numbers = seen.numbers;
                if let Some(e) = d.text
                    && let Ok(mut lt) = texts.get_mut(e)
                {
                    monster_text(&mut text_buf, seen.numbers);
                    lt.set(e, &text_buf, &mut commands, &data, &mut assets);
                }
            }
            continue;
        }
        let bar = MonsterBar {
            owner,
            frame: frame.0,
        };
        let root = spawn_widget_root(&mut commands, &mut assets.seq, bar, seen.anchor, inv);
        let mut ui = assets.ui(
            &mut commands,
            &data,
            root,
            s,
            inv,
            Vec2::new(size.x as f32, size.y as f32),
        );
        let (fill, text) = draw_monster(&mut ui, seen, &mut text_buf);
        let drawn = Drawn {
            root,
            look: seen.look,
            fill,
            text,
            numbers: seen.numbers,
        };
        match at {
            Ok(i) => shown[i].1 = drawn,
            Err(i) => shown.insert(i, (owner, drawn)),
        }
    }
}

fn draw_monster(
    ui: &mut Ui,
    seen: &Seen,
    text_buf: &mut String,
) -> (Option<Entity>, Option<Entity>) {
    let classification = seen.look.classification;
    let Some(desc) = ui.record(DESC_WIDGET) else {
        return (None, None);
    };
    let field = |k: &str| desc.str(k).unwrap_or_default();
    let (icon_key, small_key) = match classification {
        2 => (Some("heroIcon"), Some("heroIconSmall")),
        3 | 5 => (Some("nemesisIcon"), Some("nemesisIconSmall")),
        4 => (Some("bossIcon"), Some("bossIconSmall")),
        _ => (None, None),
    };
    let anchor = Vec2::ZERO;
    let Some(large) = seen.look.bar else {
        if let Some(k) = icon_key
            && let Some(Widget::Bitmap { bitmap, x, y }) = ui.widget(field(k))
            && let Some((h, sz)) = ui.image(&bitmap)
        {
            let (w, hh) = (ui.sc(sz.x as f32), ui.sc(sz.y as f32));
            let r = URect::new(
                (-w * 0.5).trunc() + ui.sc(x),
                (-hh * 0.5).trunc() + ui.sc(y),
                w,
                hh,
            );
            ui.quad(h, r, None, Color::WHITE);
        }
        return (None, None);
    };
    monster_text(text_buf, seen.numbers);
    let text = health_text_at(ui).map(|at| ui.live_text(at, text_buf));
    let Some(Widget::BarGraph(bar)) = ui.widget(field(if large {
        "largeMonsterHealthBar"
    } else {
        "monsterHealthBar"
    })) else {
        return (None, text);
    };
    let small = |ui: &mut Ui, k: &str| match ui.widget(field(k)) {
        Some(Widget::Bitmap { bitmap, x, y }) => ui.image(&bitmap).map(|(h, sz)| (h, x, y, sz)),
        _ => None,
    };
    let (iy, ih) = small(ui, "heroIconSmall")
        .map_or((0.0, 0.0), |(_, _, y, sz)| (ui.sc(y), ui.sc(sz.y as f32)));
    let empty = bar.empty.as_deref().and_then(|p| ui.image(p));
    let full_size = bar.full.as_deref().and_then(|p| ui.image(p)).map(|f| f.1);
    let (bw, bh) = bar.base_size(
        empty.as_ref().map(|e| (e.1.x, e.1.y)),
        full_size.map(|f| (f.x, f.y)),
    );
    let (w, h) = (ui.sc(bw), ui.sc(bh));
    let top = (anchor.y + iy + ih * 0.5 - h * 0.5).round();
    if let Some(k) = small_key
        && let Some((hdl, x, y, sz)) = small(ui, k)
    {
        let iw = ui.sc(sz.x as f32);
        let left = anchor.x - iw * 0.5;
        let d = ui.sc(12.0) + w * 0.5;
        for ix in [left + d, left - d] {
            let r = URect::new(
                ix.round() + ui.sc(x),
                (anchor.y + ui.sc(y)).round(),
                iw,
                ui.sc(sz.y as f32),
            );
            ui.quad(hdl.clone(), r, None, Color::WHITE);
        }
    }
    let ratio = seen.fill as f32 / 1000.0;
    (bar_at(ui, &bar, Vec2::new(anchor.x, top), ratio), text)
}

fn bar_at(ui: &mut Ui, bar: &BarGraph, anchor: Vec2, ratio: f32) -> Option<Entity> {
    let empty = bar.empty.as_deref().and_then(|p| ui.image(p));
    let (full, fs) = bar.full.as_deref().and_then(|p| ui.image(p))?;
    let (bw, bh) = bar.base_size(empty.as_ref().map(|e| (e.1.x, e.1.y)), Some((fs.x, fs.y)));
    let (w, h) = (ui.sc(bw), ui.sc(bh));
    let r = URect::new((anchor.x - (w * 0.5).trunc()).round(), anchor.y, w, h);
    if let Some((e, _)) = empty {
        ui.quad(e, r, None, Color::WHITE);
    }
    let fill = URect::new(r.x, r.y, (r.w * ratio).round(), r.h);
    let e = ui.quad(
        full,
        fill,
        Some(URect::new(0.0, 0.0, fs.x as f32 * ratio, fs.y as f32)),
        Color::WHITE,
    );
    ui.commands.entity(e).put(OverheadFill {
        w: r.w,
        full: fs,
        inv: ui.inv,
    });
    Some(e)
}
