//! Doors, presentation side: their models (posed by the door's animation, which `gd_game::doors` runs and which
//! also places the obstacles), locked feedback, and what a pending travel's teleport activity
//! (`gd_game::doors::run_teleport`) shows and streams ([`report_destination`], [`travel_screen`]). A click is the
//! player's interact order (`gd_game::player_orders`); the use itself, its range, `onInteract` hooks and the
//! travel destination are `gd_game::doors::use_door`.
//!
//! Open effects, `DungeonEntrance` (Game.dll; the Shattered Realm
//! hub portal's swirl, its floor runes and their lights): the record's
//! `openEffect` / `openEffect2` are created at load at `openEffect[2]AttachPoint`
//! (a mesh attach point, following its bone), not emitting; `Open`
//! (`DungeonEntrance::Open`) starts each after its `openEffect[2]Delay` ms (or at once
//! when 0), `Close` (`DungeonEntrance::Close`) stops both emitting; a door that is open
//! at load emits from its `InitialUpdate`. Here each start spawns the effect
//! and a stop lets it finish and go ([`open_effects`]).
//!
//! Landing: the game hands the destination (cast to integers) to
//! `GameEngine::InstallTeleportActivity`, whose activity puts
//! the player on the floor under it ([`gd_game_actors::nav::teleport_landing`], all
//! travels: riftgates, portals, the Shattered Realm's doors and gates).
#[cfg(feature = "dev")]
use crate::player::MovePath;
use crate::prelude::*;
use anvil_platform::collections::ArrayVec;
pub use gd_game::chests::LockedUse;
pub use gd_game::doors::Door;
#[cfg(feature = "dev")]
use gd_game_actors::nav::Nav;
pub use gd_game_actors::teleport::PendingTravel;
use gd_game_core::character::mesh_of;
use gd_render::character::CharAssets;
use gd_render::model::Animator;

pub struct DoorsPlugin;

impl Plugin for DoorsPlugin {
    fn build(&self, app: &mut App) {
        app.register_required_components::<Door, gd_game_core::world::DoorMarker>()
            .register_required_components::<Door, Visibility>()
            .add_systems(
                Update,
                (
                    #[cfg(feature = "dev")]
                    test_use
                        .after(gd_game_core::player::PlayerSet)
                        .before(gd_game::doors::DoorStage::Use),
                    report_destination.before(gd_game::doors::run_teleport),
                    travel_screen.after(gd_game::doors::run_teleport),
                ),
            )
            .add_systems(
                Update,
                (
                    locked_feedback,
                    dress_doors.after(gd_game::doors::DoorStage::Advance),
                    (open_effects, follow_door_fx)
                        .chain()
                        .after(gd_game::doors::DoorStage::Advance),
                ),
            );
    }
}

fn locked_feedback(
    mut commands: Commands,
    mut events: MessageReader<LockedUse>,
    data: Res<gd_game_core::data::GameData>,
    mut sounds: ResMut<gd_audio::Sounds>,
    mut notify: MessageWriter<gd_game_core::story::Notify>,
) {
    for ev in events.read() {
        let Some(rec) = data.db.get(&ev.record) else {
            continue;
        };
        info!("locked: ", ev.record.rsplit('/').next().unwrap_or(""));
        if let Some(snd) = rec.str("lockedSound").filter(|s| !s.is_empty()) {
            gd_audio::play_pak(&mut commands, &data, &mut sounds, snd, Some(ev.at));
        }
        if let Some(tag) = rec
            .str("lockedTag")
            .or(rec.str("lockedTextTag"))
            .filter(|s| !s.is_empty())
        {
            notify.write(gd_game_core::story::Notify(tag.to_owned()));
        }
    }
}

struct TravelCover;
anvil_ecs::components!(TravelCover);

/// Tells the teleport activity that the pending travel's destination has streamed in
/// ([`gd_game::doors::DestinationReady`]: every level around it is in, [`gd_world::StreamedMap::area_ready`]).
fn report_destination(
    pending: Res<PendingTravel>,
    world: Option<Res<gd_world::StreamedMap>>,
    layout: Option<Res<gd_game_core::save::MapLayout>>,
    levels: Option<Res<gd_game_core::levels::Levels>>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut ready: MessageWriter<gd_game::doors::DestinationReady>,
) {
    let Some(dest) = pending.0 else { return };
    #[cfg(feature = "dev")]
    let arena = hooks.session.testworld.is_some();
    #[cfg(not(feature = "dev"))]
    let arena = false;
    let loaded = arena
        || match (&world, &levels, &layout) {
            (Some(w), Some(l), Some(m)) => w.area_ready(&m.0, l, dest),
            _ => true,
        };
    if loaded {
        ready.write(gd_game::doors::DestinationReady);
    }
}

/// What the teleport activity ([`gd_game_actors::teleport::TeleportActivity`]) shows and streams: the loading screen
/// (`ui::loading`) at the activity's opacity, and the destination's levels from the end of the fade-out to the
/// end ([`gd_world::TravelPreload`]).
fn travel_screen(
    mut commands: Commands,
    pending: Res<PendingTravel>,
    activity: Res<gd_game_actors::teleport::TeleportActivity>,
    mut preload: ResMut<gd_world::TravelPreload>,
    mut covers: Query<(Entity, &mut BackgroundColor, Option<&Children>), With<TravelCover>>,
    mut texts: Query<&mut ImageNode>,
    mut seq: ResMut<gd_ui_kit::UiSeqCounter>,
) {
    use gd_game_actors::teleport::TeleportPhase;
    let streaming = matches!(
        activity.phase,
        TeleportPhase::Loading | TeleportPhase::FadeIn
    );
    let want = pending.0.filter(|_| streaming);
    if preload.0 != want {
        preload.0 = want;
    }
    if !activity.active() {
        for (e, ..) in &covers {
            commands.entity(e).try_despawn();
        }
        return;
    }
    let a = activity.cover_alpha();
    if covers.is_empty() {
        let e = gd_ui::loading::spawn_cover(&mut commands, &mut seq);
        commands.entity(e).insert((
            TravelCover,
            DespawnOnExit(gd_ui::state::session::AppState::InGame),
        ));
        return;
    }
    for (_, mut bg, children) in &mut covers {
        bg.0.set_alpha(a);
        for c in children.into_iter().flatten() {
            if let Ok(mut t) = texts.get_mut(*c) {
                t.color.set_alpha(a);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
#[cfg(feature = "dev")]
fn test_use(
    hooks: Res<gd_game_core::hooks::Hooks>,
    time: Res<Time>,
    mut scratch: Local<gd_sim::nav::PathScratch>,
    mut done: Local<usize>,
    nav: Res<Nav>,
    doors: Query<(Entity, &GlobalTransform, &Door)>,
    chests: Query<(Entity, &GlobalTransform, &gd_game::chests::Chest)>,
    mut players: Query<
        (
            &Transform,
            &mut MovePath,
            &mut gd_game_core::player_orders::InteractTarget,
        ),
        With<gd_game_core::player::Player>,
    >,
) {
    let Some(list) = &hooks.gameplay.use_door else {
        return;
    };
    let Some(want) = list.split(',').nth(*done) else {
        return;
    };
    let (want, after) = match want.rsplit_once('@') {
        Some((w, s)) if s.parse::<f32>().is_ok() => (w, s.parse::<f32>().unwrap_or(0.0)),
        _ => (want, 0.0),
    };
    if time.elapsed_secs() < after {
        return;
    }
    let Some((tf, mut path, mut interact)) = players.single_mut() else {
        return;
    };
    if *done > 0
        && hooks.gameplay.open_chests
        && (interact.0.is_some_and(|e| chests.get(e).is_ok())
            || chests.iter().any(|(_, gt, c)| {
                !c.opened
                    && !c.locked
                    && gt.translation().distance(tf.translation) < hooks.gameplay.open_chests_range
            }))
    {
        return;
    }
    let Some((e, at, r)) = doors
        .iter()
        .filter(|(_, _, d)| want == "1" || d.record.as_str().contains(want))
        .filter(|(_, _, d)| *done == 0 || !d.locked)
        .map(|(e, gt, d)| (e, gt.translation(), d.radius))
        .filter(|d| d.1.distance(tf.translation) < if *done == 0 { 20.0 } else { 40.0 })
        .min_by(|a, b| {
            a.1.distance(tf.translation)
                .total_cmp(&b.1.distance(tf.translation))
        })
    else {
        return;
    };
    *done += 1;
    info!(
        "doors: test use of ",
        e,
        " at ",
        at.x,
        ",",
        at.y,
        ",",
        at.z,
        " from ",
        tf.translation.x,
        ",",
        tf.translation.y,
        ",",
        tf.translation.z
    );
    interact.0 = Some(e);
    if let Some(p) = gd_game::chests::path_near(&nav.0, &mut scratch, tf.translation, at, r) {
        path.points = p;
    }
}

/// New doors get their model (with the record's texture overrides,
/// `CharAssets::spawn_record_model`) once it is loaded (`CharAssets::record_ready`, in the background); a door's
/// animation (re)start is shown.
fn dress_doors(
    mut commands: Commands,
    new: Query<(Entity, &Door), Without<gd_render::character::RecordDressed>>,
    doors: Query<(Entity, &Door, Option<&ShownAnim>), Changed<Door>>,
    mut a: CharAssets,
) {
    for (e, door) in &new {
        let db = a.data.db;
        let rec = db.get_sym(door.record);
        if rec.is_some_and(|r| !a.record_ready(r)) {
            continue;
        }
        commands
            .entity(e)
            .try_put(gd_render::character::RecordDressed);
        if let Some(rec) = rec {
            a.spawn_record_model(&mut commands, e, rec);
        }
    }
    for (e, door, shown) in &doors {
        let Some(an) = &door.anim else { continue };
        if shown.is_some_and(|s| s.0 == an.generation) {
            continue;
        }
        commands.entity(e).insert((
            ShownAnim(an.generation),
            Animator {
                anim: an.anim.clone(),
                time: an.time,
                speed: an.speed,
                looped: false,
            },
        ));
    }
}

struct ShownAnim(u32);
anvil_ecs::components!(ShownAnim);

/// A door's `openEffect` / `openEffect2` (module doc): the effects running
/// and the starts still waiting for their delay.
#[derive(Default)]
struct OpenFx {
    open: bool,
    live: ArrayVec<Entity, { OPEN_FX.len() }>,
    pending: ArrayVec<(usize, f32), { OPEN_FX.len() }>,
}
anvil_ecs::components!(OpenFx);

struct NoOpenFx;
anvil_ecs::components!(NoOpenFx);

struct DoorFx {
    door: Entity,
    /// The bone whose pose (`JointPoses` of the door) the effect follows.
    joint: Option<usize>,
    local: Transform,
}
anvil_ecs::components!(DoorFx);

const OPEN_FX: [(&str, &str, &str); 2] = [
    ("openEffect", "openEffectAttachPoint", "openEffectDelay"),
    ("openEffect2", "openEffect2AttachPoint", "openEffect2Delay"),
];

#[inline(never)]
fn open_effects(
    mut commands: Commands,
    time: Res<Time>,
    meshes: Res<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    data: Res<gd_game_core::data::GameData>,
    mut doors: Query<
        (
            Entity,
            &Door,
            Option<&mut OpenFx>,
            Option<&anvil_scene::skin::JointPoses>,
        ),
        Without<NoOpenFx>,
    >,
    frames: Query<&GlobalTransform>,
) {
    for (e, door, state, poses) in &mut doors {
        let Some(mut state) = state else {
            // First sight: only doors with open effects are tracked; one
            // open at load starts them at once (`InitialUpdate`).
            let has_fx = data.db.get_sym(door.record).is_some_and(|rec| {
                OPEN_FX
                    .iter()
                    .any(|(k, _, _)| rec.str(k).is_some_and(|s| !s.is_empty()))
            });
            if !has_fx {
                commands.entity(e).try_put(NoOpenFx);
                continue;
            }
            commands.entity(e).try_put(OpenFx {
                open: door.open,
                live: ArrayVec::new(),
                pending: if door.open {
                    ArrayVec::from([(0, 0.0), (1, 0.0)].as_slice())
                } else {
                    ArrayVec::new()
                },
            });
            continue;
        };
        if door.open != state.open {
            state.open = door.open;
            state.pending.clear();
            if door.open {
                let Some(rec) = data.db.get_sym(door.record) else {
                    continue;
                };
                for (slot, (_, _, delay)) in OPEN_FX.iter().enumerate() {
                    let ms = rec.f32(delay).unwrap_or(0.0);
                    state.pending.push((slot, ms / 1000.0));
                }
            } else {
                for &fx in state.live.iter() {
                    commands
                        .entity(fx)
                        .try_put(gd_game_core::visuals::StopEmitting);
                }
                state.live.clear();
            }
        }
        if state.pending.is_empty() {
            continue;
        }
        let dt = time.delta_secs();
        let mut due = ArrayVec::<usize, { OPEN_FX.len() }>::new();
        state.pending.retain(|(slot, left)| {
            *left -= dt;
            if *left <= 0.0 {
                due.push(*slot);
                false
            } else {
                true
            }
        });
        let Some(rec) = data.db.get_sym(door.record) else {
            continue;
        };
        for slot in due {
            let (k, attach, _) = OPEN_FX[slot];
            let Some(record) = rec.str(k).filter(|r| !r.is_empty()) else {
                continue;
            };
            let ap = rec
                .str(attach)
                .and_then(|name| mesh_of(&meshes, &door.msh).attach_point(name));
            let (local, joint) = match &ap {
                Some(ap) => {
                    let c = &ap.coords;
                    let axes = Mat3::from_cols(
                        Vec3::from(c.x).normalize_or(Vec3::X),
                        Vec3::from(c.y).normalize_or(Vec3::Y),
                        Vec3::from(c.z).normalize_or(Vec3::Z),
                    );
                    // Attach frames can be mirrored (`FX_Floor` on the endless rift: y = -Y); a quaternion
                    // cannot hold a mirror, so keep the whole frame (negative scale).
                    let local = Transform::from_matrix(Mat4::from_mat3_translation(
                        axes,
                        Vec3::from(c.origin),
                    ));
                    let joint = ap.parent.as_deref().and_then(|b| {
                        let i = mesh_of(&meshes, &door.msh).bone_index(b)?;
                        poses?.0.get(i).map(|_| i)
                    });
                    (local, joint)
                }
                None => (Transform::IDENTITY, None),
            };
            let mut spec = gd_game_core::visuals::EffectSpec::record(Sym::new(record));
            spec.despawn_when_complete = true;
            let base = match (joint, poses) {
                (Some(i), Some(p)) => Some(GlobalTransform::from(p.0[i])),
                _ => frames.get(e).ok().copied(),
            };
            let at = base.map_or(local, |g| g.mul_transform(local).compute_transform());
            let fx = commands
                .spawn((
                    spec,
                    at,
                    Visibility::default(),
                    DoorFx {
                        door: e,
                        joint,
                        local,
                    },
                ))
                .id();
            state.live.push(fx);
        }
    }
}

/// Open effects follow their attach point (the bone's posed frame); a door
/// that goes takes them with it.
fn follow_door_fx(
    mut commands: Commands,
    mut fx: Query<(Entity, &DoorFx, &mut Transform)>,
    frames: Query<&GlobalTransform>,
    poses: Query<&anvil_scene::skin::JointPoses>,
) {
    for (e, f, mut tf) in &mut fx {
        let Ok(door) = frames.get(f.door) else {
            commands.entity(e).try_despawn();
            continue;
        };
        let base = f
            .joint
            .and_then(|i| poses.get(f.door).ok()?.0.get(i))
            .map_or(*door, |&a| GlobalTransform::from(a));
        *tf = base.mul_transform(f.local).compute_transform();
    }
}
