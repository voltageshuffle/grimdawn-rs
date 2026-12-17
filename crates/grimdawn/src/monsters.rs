//! Monsters from level proxies.
//!
//! A proxy runs once per session, when its level (and so its nav data) is streamed in. What it produced is kept
//! per proxy, so re-streaming a level brings back the same monsters, minus the dead ones.
use crate::prelude::*;
use anvil_platform::collections::HashMap;
use gd_formats::options::Opt;
pub use gd_game::monsters::{LevelProp, LevelProxies, SetPieceStates};
use gd_game_core::monsters::Monster;
use gd_render::character::CharAssets;
use gd_render::model::Ready;
use gd_render::render::material::GdMaterial;

pub struct MonstersPlugin;

impl Plugin for MonstersPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(crate::gibs::GibsPlugin)
            .add_systems(
                Update,
                death_and_gibs
                    .after(gd_game_core::combat::CombatSet)
                    .after(gd_game_core::afflictions::AfflictionStage::Tick),
            )
            .add_systems(
                Update,
                (
                    spawn_level_props.after(gd_game::monsters::MonsterStage::LevelObjects),
                    #[cfg(feature = "dev")]
                    spawn_test_monsters,
                ),
            )
            .add_systems(
                Update,
                (draw_ambush_dissolve, draw_corpses).after(gd_game_core::combat::CombatSet),
            );
    }
}

/// Spawns `GD_SPAWN_MONSTER` story-slot monsters (never culled), each once the nav mesh covers its spot, at the
/// player's level.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
#[cfg(feature = "dev")]
fn spawn_test_monsters(
    mut commands: Commands,
    mut pending: Local<Option<Vec<(String, f32, f32)>>>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    loaded: Option<Res<gd_game_core::session::LoadedCharacter>>,
    nav: Res<gd_game_actors::nav::Nav>,
    mut assets: CharAssets,
    rules: Option<Res<gd_game_core::rules::CombatRules>>,
    mut profiles: ResMut<gd_game_core::combat::Profiles>,
    factions: Option<Res<gd_game_core::factions::PlayerFactions>>,
    hooks: Res<gd_game_core::hooks::Hooks>,
) {
    let (Some(rules), Some(_)) = (rules, progress.as_ref()) else {
        return;
    };
    let level = gd_game::monsters::current_player_level(progress.as_deref(), loaded.as_deref());
    let list = pending.get_or_insert_with(|| hooks.gameplay.spawn_monster.clone());
    list.retain(|(rec, x, z)| {
        let Some(y) = nav.0.ground([*x, 100.0, *z]) else {
            return true;
        };
        let record = Sym::new(rec);
        let m = gd_game_core::monsters::MonsterState {
            record,
            class: gd_game::monsters::class_of(assets.data.db, record),
            level,
            position: Vec3::new(*x, y, *z),
            yaw: 0.0,
            variant: 0,
            alive: true,
            pending: false,
            scale: None,
            in_dungeon: false,
        };
        gd_game::monsters::spawn_state(
            &mut commands,
            &assets.data,
            &mut assets.bodies,
            &mut assets.msh,
            &rules,
            factions.as_deref(),
            &mut profiles,
            &m,
            (usize::MAX, 0, 9000),
            &[],
        );
        info!("test monster ", rec, " at ", x, ",", z);
        false
    });
}
/// A newly loaded level's shown-only props: static set-piece meshes (with their mesh `CreateEntity` effects) and
/// sound emitters. A level's props spawn together once none is still loading; meanwhile the level holds the models
/// already built (`waiting`) so the model cache cannot evict them.
fn spawn_level_props(
    mut commands: Commands,
    levels: Query<(Entity, &LevelProxies), With<gd_game::monsters::LevelObjectsSpawned>>,
    set_states: Res<SetPieceStates>,
    mut assets: CharAssets,
    mut waiting: Local<HashMap<Entity, Vec<Handle<gd_render::model::ModelAsset>>>>,
) {
    waiting.retain(|e, _| levels.contains(*e));
    for (root, lp) in &levels {
        let db = assets.data.db;
        let props = lp
            .set_pieces
            .iter()
            .filter_map(|(ei, ..)| set_states.0.get(&(lp.level, *ei)))
            .flatten()
            .filter(|o| {
                !matches!(
                    o.class,
                    "Proxy" | "ProxyAmbush" | "Monster" | "Destructible" | "FixedItemContainer"
                )
            });
        let (mut held, mut ready) = (Vec::new(), true);
        for mesh in props
            .clone()
            .filter_map(|o| db.get_sym(o.record)?.str("mesh"))
        {
            match assets.model_ready(mesh) {
                Ready::Done(m) => held.push(m),
                Ready::Loading => ready = false,
                Ready::Failed => {}
            }
        }
        if !ready {
            waiting.insert(root, held);
            continue;
        }
        waiting.remove(&root);
        commands.entity(root).try_strip::<LevelProxies>();
        for o in props {
            let tf = Transform::from_translation(o.position)
                .with_rotation(o.rot)
                .with_scale(Vec3::splat(o.scale));
            let rec = db.get_sym(o.record);
            let see_through = rec.and_then(gd_render::see_through::max_transparency);
            let Some(Ready::Done(model)) = rec
                .and_then(|r| r.str("mesh"))
                .map(|m| assets.model_ready(m))
            else {
                continue;
            };
            let e = commands
                .spawn((tf, Visibility::default(), LevelProp(lp.level)))
                .id();
            let parts = assets.spawn_model_with(&mut commands, e, &model, |_, d| d.clone());
            // `Actor::CreateAttachmentsFromMesh`.
            let asset = assets.asset(&model);
            gd_render::fx::spawn_mesh_attachments(&mut commands, &assets.data, asset, e);
            if let Some(st) = see_through.and_then(|max| {
                gd_render::see_through::SeeThrough::new(
                    max,
                    assets.msh.get(&asset.msh)?,
                    tf.compute_affine(),
                    &parts,
                    &asset.part_sections,
                )
            }) {
                commands.entity(e).put(st);
            }
        }
        for (rec, pos) in &lp.sounds {
            if let Some(e) =
                gd_audio::spawn_emitter(&mut commands, &assets.data, rec.as_str(), *pos)
            {
                commands.entity(e).put(LevelProp(lp.level));
            }
        }
    }
}

fn death_record<'a>(
    m: Option<&'a Monster>,
    pet: Option<&'a gd_game_actors::pets::Pet>,
) -> Option<&'a str> {
    m.map(|m| m.record.as_str())
        .or(pet.map(|p| p.record.as_str()))
}

fn death_and_gibs(
    a: (
        Commands,
        Res<gd_game_core::data::GameData>,
        Query<
            (
                Entity,
                &GlobalTransform,
                Option<&Monster>,
                Option<&gd_game_actors::pets::Pet>,
                Option<&gd_game_core::character::Character>,
            ),
            (
                Added<gd_game_core::combat::Dead>,
                Or<(With<Monster>, With<gd_game_actors::pets::Pet>)>,
            ),
        >,
    ),
    b: (
        Commands,
        gd_render::character::CharAssets,
        Res<gd_game_core::options::GameOptions>,
        Query<
            (
                Entity,
                &GlobalTransform,
                Option<&Monster>,
                Option<&gd_game_actors::pets::Pet>,
                Option<&gd_game_core::character::Character>,
            ),
            (
                Added<gd_game_actors::combat::Overkill>,
                Or<(With<Monster>, With<gd_game_actors::pets::Pet>)>,
            ),
        >,
    ),
) {
    death_effects(a.0, &b.1.msh, a.1, a.2);
    gib_deaths(b.0, b.1, b.2, b.3);
}

/// An overkilled monster or pet with a `gibEffect` bursts when `gore` is on (`DefaultDeathHandler::Execute`):
/// the effect's particles and its gib meshes from the `Target` point, `gibSound` at the point, and the body is
/// hidden (the `Dead` timer still removes the entity). A dismissed pet with `overkillOnDismiss` / past its
/// `gibThreshold` dies this way.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn gib_deaths(
    mut commands: Commands,
    mut assets: gd_render::character::CharAssets,
    options: Res<gd_game_core::options::GameOptions>,
    q: Query<
        (
            Entity,
            &GlobalTransform,
            Option<&Monster>,
            Option<&gd_game_actors::pets::Pet>,
            Option<&gd_game_core::character::Character>,
        ),
        (
            Added<gd_game_actors::combat::Overkill>,
            Or<(With<Monster>, With<gd_game_actors::pets::Pet>)>,
        ),
    >,
) {
    if !options.flag(Opt::Gore) {
        return;
    }
    for (e, gt, m, pet, ch) in &q {
        let db = assets.data.db;
        let Some(rec) = death_record(m, pet).and_then(|r| db.get(r)) else {
            continue;
        };
        let Some(gib) = rec
            .str("gibEffect")
            .filter(|g| !g.is_empty())
            .and_then(|g| db.get(g))
        else {
            continue;
        };
        let target = ch
            .and_then(|c| gd_game_core::casting::attach_point_bind(c.mesh(&assets.msh), "Target"));
        let at = target.map_or(gt.translation() + Vec3::Y, |l| gt.transform_point(l));
        static GIB_FX: gd_formats::arz::Side<Option<Sym>> = gd_formats::arz::Side::new();
        if let Some(pfx) = *GIB_FX.get_or_fresh(gib, || gib.str("effectFile").map(Sym::new)) {
            let mut spec = gd_game_core::visuals::EffectSpec::pfx(pfx);
            spec.despawn_when_complete = true;
            spec.no_loop = true;
            commands.spawn((spec, Transform::from_translation(at), Visibility::default()));
        }
        if let Some(pak) = rec.str("gibSound").filter(|s| !s.is_empty()) {
            commands.write_message(gd_game_core::visuals::PlaySound { pak, at: Some(at) });
        }
        commands.entity(e).try_put(gd_game_core::visuals::Hidden);
        crate::gibs::launch(&mut commands, &mut assets, gib, at);
    }
}

/// A dying character's `deathEffect` (`PlayEffectDeathHandler::Execute`): the effect with looping disabled,
/// attached as a self-deleting child at its `Target` point with `attachDeathEffect`, else placed at the point's
/// coords; no gore option check. PORT: monsters and pets, not the player.
fn death_effects(
    mut commands: Commands,
    meshes: &anvil_scene::assets::Assets<gd_formats::msh::Mesh>,
    data: Res<gd_game_core::data::GameData>,
    q: Query<
        (
            Entity,
            &GlobalTransform,
            Option<&Monster>,
            Option<&gd_game_actors::pets::Pet>,
            Option<&gd_game_core::character::Character>,
        ),
        (
            Added<gd_game_core::combat::Dead>,
            Or<(With<Monster>, With<gd_game_actors::pets::Pet>)>,
        ),
    >,
) {
    for (e, gt, m, pet, ch) in &q {
        let Some(rec) = death_record(m, pet).and_then(|r| data.db.get(r)) else {
            continue;
        };
        static DEATH_FX: gd_formats::arz::Side<Option<Sym>> = gd_formats::arz::Side::new();
        let Some(fx) = *DEATH_FX.get_or_fresh(rec, || rec.str("deathEffect").map(Sym::new)) else {
            continue;
        };
        let target =
            ch.and_then(|c| gd_game_core::casting::attach_point_bind(c.mesh(meshes), "Target"));
        let mut spec = gd_game_core::visuals::EffectSpec::record(fx);
        spec.despawn_when_complete = true;
        spec.no_loop = true;
        if rec.bool("attachDeathEffect") {
            let local = target.unwrap_or(Vec3::Y);
            let child = commands
                .spawn((
                    spec,
                    Transform::from_translation(local),
                    Visibility::default(),
                    gd_render::fx::WithDecal,
                ))
                .id();
            commands.entity(e).add_child(child);
        } else {
            let at = target.map_or(gt.translation() + Vec3::Y, |l| gt.transform_point(l));
            commands.spawn((
                spec,
                Transform::from_translation(at).with_rotation(gt.compute_transform().rotation),
                Visibility::default(),
                gd_render::fx::WithDecal,
            ));
        }
    }
}

struct DissolveParts(Vec<(Entity, Handle<GdMaterial>, Handle<GdMaterial>)>);
anvil_ecs::components!(DissolveParts);

/// Draws a hidden monster's un-dissolve ([`gd_game_actors::combat::AmbushDissolve`], `ControllerMonsterStateHidden::OnUpdate`):
/// every lit mesh part under it swaps to a copy of its material drawn as the `standarddissolve*` override shader
/// ([`gd_render::render::material::FLAG_DISSOLVE`]: `fade.z` = the value, the record's `ambushDissolveTexture`, default
/// `System/Textures/Cloud.tex`, in the detail slot); the originals come back when the component goes.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn draw_ambush_dissolve(
    mut commands: Commands,
    data: Res<gd_game_core::data::GameData>,
    mut textures: ResMut<gd_render::textures::Textures>,
    mut images: ResMut<Assets<Image>>,
    dissolving: Query<
        (
            Entity,
            &gd_game_actors::combat::AmbushDissolve,
            &Monster,
            Option<&DissolveParts>,
        ),
        Changed<gd_game_actors::combat::AmbushDissolve>,
    >,
    held: Query<&DissolveParts, Without<gd_game_actors::combat::AmbushDissolve>>,
    mut ended: RemovedComponents<gd_game_actors::combat::AmbushDissolve>,
    children: Query<&Children>,
    mut parts: Query<&mut MeshMaterial3d<GdMaterial>>,
    mut materials: ResMut<Assets<GdMaterial>>,
) {
    use gd_render::render::material::*;
    for e in ended.read() {
        let Ok(d) = held.get(e) else { continue };
        for (part, orig, _) in &d.0 {
            if let Ok(mut m) = parts.get_mut(*part) {
                m.0 = orig.clone();
            }
        }
        commands.entity(e).try_strip::<DissolveParts>();
    }
    for (e, d, monster, swapped) in &dissolving {
        if let Some(swapped) = swapped {
            // Write only on change: `get_mut` marks the material modified.
            for (_, _, copy) in &swapped.0 {
                if materials
                    .get(copy)
                    .is_some_and(|m| m.params.fade.z != d.value)
                    && let Some(m) = materials.get_mut(copy)
                {
                    m.params.fade.z = d.value;
                }
            }
            continue;
        }
        let path = data
            .db
            .get_sym(monster.record)
            .and_then(|r| r.str("ambushDissolveTexture"))
            .unwrap_or("System/Textures/Cloud.tex");
        let Some(tex) = textures.get(&data, gd_formats::sym::Sym::new(path), &mut images) else {
            continue;
        };
        let mut list = Vec::new();
        children.for_each_in_tree(e, |part| {
            let Ok(mut mat) = parts.get_mut(part) else {
                return;
            };
            let Some(mut m) = materials.get(&mat.0).cloned() else {
                return;
            };
            if m.params.flags.x != KIND_LIT || m.params.outline.w > 0.0 {
                return;
            }
            m.params.flags.y &=
                !(FLAG_GLOW | FLAG_GLOW_SCROLL | FLAG_GLOW_SCROLL_ALPHA | FLAG_DETAIL);
            m.params.flags.y |= FLAG_DISSOLVE;
            m.params.fade.z = d.value;
            m.detail = tex.clone();
            let copy = materials.add(m);
            list.push((part, mat.0.clone(), copy.clone()));
            mat.0 = copy;
        });
        commands.entity(e).try_put(DissolveParts(list));
    }
}

/// A corpse's death-handler drawing: its lit parts' per-instance copies (part, copy, the material's diffuse
/// colour, an attachment flag), the dissolve's light and its radius.
struct CorpseLook {
    parts: Vec<(Entity, Handle<GdMaterial>, Vec4, bool)>,
    light: Option<Entity>,
    radius: f32,
}
anvil_ecs::components!(CorpseLook);

/// A corpse's dissolve or fade over the last `dissolveTime` s of its `Dead` countdown:
/// - `Dissolve` / `DissolveOnCallback` (`DissolveActorDeathHandler::StartDissolve` →
///   `GraphicsMeshInstance::BeginDissolve`): the dissolve value 0 → 1, drawn by the `standarddissolve*` override
///   shader with `dissolveTexture` and `dissolveColorR/G/B` / 255; worn items dissolve in 0.9 of the time
///   (`Character::DissolveAttachments`). Attaches `dissolveEffect` to the body and `dissolveLight` at the `Target`
///   point, red, radius 10 shrinking 5 m/s (`DissolveActorDeathHandler::Update`). Without a `dissolveTexture` the
///   body is hidden at once.
/// - `Fade` (`FadeActorDeathHandler::Update`): with k = 1 − elapsed / time the tint goes to black (diffuse × k)
///   and the blend alpha multiplier to 0 (`fade.x` = k), on the body and its attached meshes.
///
/// A hidden body's copies are not rewritten; they catch up the frame it shows.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn draw_corpses(
    mut commands: Commands,
    time: Res<Time>,
    meshes: Res<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    data: Res<gd_game_core::data::GameData>,
    mut textures: ResMut<gd_render::textures::Textures>,
    mut images: ResMut<Assets<Image>>,
    mut corpses: Query<(
        Entity,
        &gd_game_core::combat::Dead,
        &gd_game_actors::combat::Corpse,
        &gd_game_core::character::Character,
        &gd_game_core::character::CharPose,
        Option<&gd_render::character::Body>,
        Option<&mut CorpseLook>,
        Has<gd_game_core::visuals::Hidden>,
    )>,
    children: Query<&Children>,
    mut parts: Query<&mut MeshMaterial3d<GdMaterial>>,
    mut materials: ResMut<Assets<GdMaterial>>,
    mut lights: Query<&mut PointLight>,
) {
    use gd_render::render::material::*;
    let dt = time.delta_secs();
    for (e, dead, corpse, ch, cpose, body, look, hidden) in &mut corpses {
        use gd_game_actors::combat::DeleteBehavior as D;
        let dissolve = matches!(corpse.delete_behavior, D::Dissolve | D::DissolveOnCallback);
        if !(dissolve || corpse.delete_behavior == D::Fade)
            || corpse.dissolve_time <= 0.0
            || !dead.timer.is_finite()
            || dead.timer > corpse.dissolve_time
        {
            continue;
        }
        let p = (1.0 - dead.timer / corpse.dissolve_time).clamp(0.0, 1.0);
        let Some(mut look) = look else {
            let texture = if dissolve {
                let t = corpse
                    .dissolve_texture
                    .and_then(|t| textures.get(&data, gd_formats::sym::Sym::new(t), &mut images));
                if t.is_none() {
                    commands.entity(e).try_put(gd_game_core::visuals::Hidden);
                }
                t
            } else {
                None
            };
            let worn: Vec<Entity> = body.map_or(Vec::new(), |b| {
                b.armour
                    .iter()
                    .map(|a| a.0)
                    .chain(b.weapons.iter().flat_map(|w| w.parts.iter().copied()))
                    .collect()
            });
            let mut list = Vec::new();
            if !dissolve || texture.is_some() {
                let mut grab = |part: Entity| {
                    let Ok(mut mat) = parts.get_mut(part) else {
                        return;
                    };
                    let Some(mut m) = materials.get(&mat.0).cloned() else {
                        return;
                    };
                    if m.params.flags.x != KIND_LIT || m.params.outline.w > 0.0 {
                        return;
                    }
                    let own = m.params.diffuse;
                    if let Some(t) = &texture {
                        m.params.flags.y &=
                            !(FLAG_GLOW | FLAG_GLOW_SCROLL | FLAG_GLOW_SCROLL_ALPHA | FLAG_DETAIL);
                        m.params.flags.y |= FLAG_DISSOLVE;
                        m.params.fade.z = 0.0;
                        m.params.dissolve = (Vec3::from(corpse.dissolve_color) / 255.0).extend(0.0);
                        m.detail = t.clone();
                    }
                    let copy = materials.add(m);
                    mat.0 = copy.clone();
                    list.push((part, copy, own, worn.contains(&part)));
                };
                children.for_each_descendant(e, &mut grab);
                for part in body
                    .iter()
                    .flat_map(|b| b.weapons.iter().flat_map(|w| w.parts.iter().copied()))
                {
                    grab(part);
                }
            }
            let mut light = None;
            if dissolve {
                if let Some(fx) = corpse.dissolve_effect {
                    let child = commands
                        .spawn((
                            gd_game_core::visuals::EffectSpec::record(fx),
                            Transform::IDENTITY,
                            Visibility::default(),
                        ))
                        .id();
                    gd_render::model::try_add_child(&mut commands, e, child);
                }
                if let Some(rec) = corpse.dissolve_light.and_then(|l| data.db.get(l))
                    && let Some(mut l) = gd_render::render::lights::light_from_record(
                        rec,
                        cpose
                            .posed_point(ch.mesh(&meshes), "Target")
                            .unwrap_or(Vec3::Y),
                    )
                {
                    l.color = Vec3::new(1.0, 0.0, 0.0);
                    l.radius = 10.0;
                    let id = gd_render::render::lights::spawn_light(&mut commands, &l);
                    gd_render::model::try_add_child(&mut commands, e, id);
                    light = Some(id);
                }
            }
            commands.entity(e).try_put(CorpseLook {
                parts: list,
                light,
                radius: 10.0,
            });
            continue;
        };
        let look = &mut *look;
        let shown: &[_] = if hidden { &[] } else { &look.parts };
        for (_, copy, own, worn) in shown {
            let Some((fade, diffuse, flags)) = materials
                .get(copy)
                .map(|m| (m.params.fade, m.params.diffuse, m.params.flags.y))
            else {
                continue;
            };
            if dissolve {
                let v = if *worn { (p / 0.9).min(1.0) } else { p };
                if fade.z != v
                    && let Some(m) = materials.get_mut(copy)
                {
                    m.params.fade.z = v;
                }
            } else {
                let k = 1.0 - p;
                let tint = (own.truncate() * k).extend(own.w);
                let blended = flags & (FLAG_BLENDED_FADE | FLAG_VERTEX_ALPHA) != 0;
                if (diffuse != tint || (blended && fade.x != k))
                    && let Some(m) = materials.get_mut(copy)
                {
                    m.params.diffuse = tint;
                    if blended {
                        m.params.fade.x = k;
                    }
                }
            }
        }
        if let Some(l) = look.light {
            look.radius = (look.radius - dt * 5.0).max(0.0);
            if let Ok(mut pl) = lights.get_mut(l) {
                pl.range = look.radius;
                pl.intensity = 40_000.0 * look.radius;
            }
        }
    }
}
