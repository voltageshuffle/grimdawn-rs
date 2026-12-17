//! Main-menu scene: the menu record's map drawn behind the main menu, seen from the record's fixed camera, with
//! the selected character standing in it ([`DollView::Menu`](crate::doll::DollView)).
//!
//! Grim Dawn.exe:
//! - the record (`MainMenu::LoadMenuRecord`): one of the menu's record list (`MainMenu::MainMenu`:
//!   `records/game/gameengine.dbr` `menuRecord`, then `menuRecordExpansion1..3` of each loaded expansion when set),
//!   picked by the `mainMenu` option (at most the list's last). Before the pick, once (`gdx3FirstRun`, with the
//!   third expansion enabled): the option is set to 3 and the options are saved. A record other than the loaded
//!   one unloads the scene and loads the new one; `OptionsWindow::Apply` calls it too.
//!   Its camera: eye `mmCameraPosition`, looking at `mmCameraTarget` with up +Y, `mmCameraFOV` (degrees,
//!   vertical), `mmCameraNearPlane` / `mmCameraFarPlane`; fixed. The character: `mmPlayerPosition`,
//!   `mmPlayerRotation` (degrees), `mmPlayerScale`; `mmTime`, `mmMusic`, `mmVignetteBitmap`, `mmLogo`.
//! - loading (`MainMenu::LoadScene`): `AmbianceManager::SetTime(mmTime)`, `SetTimeEnabled(false)`,
//!   `SetDepthFogClamp(0)`, the jukebox starts the ambience and the music, `World::Load(mmMap)`, region 0 loaded.
//! - the selected character (`MainMenu::SelectCharacter`): added at `mmPlayerPosition` with
//!   `Actor::SetScale(mmPlayerScale)` (replaces the record's `scale`), `Player::RemoveLight`;
//!   `MainMenu::SetCharacterRotation` sets R(X, x) · R(Y, y + turn) · R(Z, z) (row vectors; `turn` 0 here). Its
//!   controller state is `ControllerPlayerStateMenuIdle` → `MenuIdleAction`.
//! - an `AmbientShadow` with `fx/textures/ambientshadowmainmenu.tex` under it (`MainMenu::Render`
//!   `AddToScene(coords, 1.0, 1.0)` 0.25 m below `MainMenu.scenePoint`, unrotated; `AmbientShadow::RenderPass`:
//!   a horizontal quad 1 m to each side, white with alpha `scale` × 255, `ambientshadow.ssh` `emissiveStyle`,
//!   sort 6000, alpha blend, depth test LessEqual without depth write, depth bias −0.001).
//!
//! The scene is the map's levels without gameplay content (no proxies, chests, breakables, nav or collision); it
//! is despawned when the menu closes, before the session's world streams. The environment reads the menu map's
//! sector data, `mmTime` and a fog clamp of 0 while it exists. The scenery never fades in the menu (only
//! `GameCamera::UpdateTransparencyFrustum` marks it).
//!
//! PORT: the three expansions are always loaded, so the list is the four records; the first-run pick is not saved
//! under `GD_OPTIONS`; the menu idle is the doll's looped long idle; the menu ambience (`StartAmbient`) and the
//! scene's two breakable containers are not shown; the music plays at the area music's volume (0.6).
use crate::prelude::*;
use anvil_gfx::material::MeshMaterial3d;
use anvil_tasks::Job;
use gd_formats::map::MapFile;
use gd_formats::options::Opt;
use gd_formats::options::Value;
use gd_game_core::backdrop::{MenuBackdrop, MenuView};
use gd_game_core::camera::GameCamera;
use gd_game_core::data::GameData;
use gd_game_core::levels::Levels;
use gd_game_core::options::GameOptions;
use gd_world::LevelCpu;

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                open_scene
                    .run_if(resource_exists::<crate::menu::MainMenu>)
                    .run_if(
                        |scene: Option<Res<MenuScene>>, options: Option<Res<GameOptions>>| {
                            scene.is_none() || options.is_some_and(|o| o.is_changed())
                        },
                    ),
                finish_scene.run_if(resource_exists::<MenuScene>),
                close_scene
                    .run_if(resource_exists::<MenuScene>)
                    .run_if(resource_missing::<crate::menu::MainMenu>),
            )
                .chain(),
        )
        .add_systems(
            PostUpdate,
            menu_camera
                .after(gd_render::camera::CameraSet)
                .before(TransformSystems::Propagate)
                .run_if(resource_exists::<MenuBackdrop>),
        );
    }
}

pub fn menu_view(data: &GameData, option: i32) -> Option<(MenuView, f32)> {
    let eng = data.db.get("records/game/gameengine.dbr")?;
    let records: Vec<&str> = [
        "menuRecord",
        "menuRecordExpansion1",
        "menuRecordExpansion2",
        "menuRecordExpansion3",
    ]
    .iter()
    .filter_map(|k| eng.str(k).filter(|r| !r.is_empty()))
    .collect();
    let index = (option.max(0) as usize).min(records.len().checked_sub(1)?);
    let rec = data.db.get(records[index])?;
    let name = |k: &str| rec.str(k).filter(|m| !m.is_empty()).map(str::to_owned);
    let v = |p: &str| {
        Vec3::new(
            rec.f32(&text!(p, ".X")).unwrap_or(0.0),
            rec.f32(&text!(p, ".Y")).unwrap_or(0.0),
            rec.f32(&text!(p, ".Z")).unwrap_or(0.0),
        )
    };
    let angles = v("mmPlayerRotation");
    let radians = |angle: f32| (angle % 360.0).to_radians();
    let r = Vec3::new(radians(angles.x), radians(angles.y), radians(angles.z));
    // Row-vector R(X)·R(Y)·R(Z) = column-vector R(Z)·R(Y)·R(X).
    let rot = Quat::from_euler(EulerRot::ZYX, r.z, r.y, r.x);
    let time = rec.f32("mmTime").unwrap_or(12.0);
    Some((
        MenuView {
            index,
            map: rec.str("mmMap")?.to_owned(),
            eye: v("mmCameraPosition"),
            target: v("mmCameraTarget"),
            fov: rec.f32("mmCameraFOV").unwrap_or(30.0).to_radians(),
            near: rec.f32("mmCameraNearPlane").unwrap_or(1.0),
            far: rec.f32("mmCameraFarPlane").unwrap_or(300.0),
            player: Transform::from_translation(v("mmPlayerPosition"))
                .with_rotation(rot)
                .with_scale(Vec3::splat(rec.f32("mmPlayerScale").unwrap_or(1.0))),
            music: name("mmMusic"),
            vignette: name("mmVignetteBitmap"),
            logo: name("mmLogo"),
        },
        time,
    ))
}

type Built = anvil_platform::error::Result<(
    MapFile,
    Vec<(usize, LevelCpu)>,
    gd_render::render::terrain::LayerBag,
)>;

pub struct MenuScene {
    task: Option<Job<Built>>,
    music: Option<Entity>,
}
anvil_ecs::resources!(MenuScene);

struct MenuSceneEntity;
anvil_ecs::components!(MenuSceneEntity);

impl MenuScene {
    pub fn music(&self) -> Option<Entity> {
        self.music
    }
}

/// Opens the picked record's scene, in place of another record's (`MainMenu::LoadMenuRecord`).
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn open_scene(
    mut commands: Commands,
    data: Res<GameData>,
    mut sounds: ResMut<gd_audio::Sounds>,
    mut layers: ResMut<gd_render::render::terrain::TerrainLayers>,
    grass: Res<gd_render::render::grass::GrassQuality>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut options: Option<ResMut<GameOptions>>,
    (scene, backdrop): (Option<Res<MenuScene>>, Option<Res<MenuBackdrop>>),
    owned: Query<Entity, With<MenuSceneEntity>>,
) {
    // No options file: the engine's defaults, whose first run picks the third expansion's.
    let mut option = 3;
    if let Some(o) = options.as_mut() {
        if !o.flag(Opt::Gdx3FirstRun) {
            o.set(Opt::MainMenu, Value::Int(3));
            o.set(Opt::Gdx3FirstRun, Value::Bool(true));
            gd_ui_kit::state::settings::store(o);
        }
        option = o.int(Opt::MainMenu);
    }
    let Some((view, time)) = menu_view(&data, option) else {
        warn!("main menu: no menu record");
        return;
    };
    #[cfg(feature = "dev")]
    let time = hooks.render.time.unwrap_or(time);
    if scene.is_some() {
        if backdrop.is_some_and(|b| b.view.index == view.index) {
            return;
        }
        for e in &owned {
            commands.entity(e).try_despawn();
        }
    }
    info!(
        "main-menu scene ",
        view.map,
        ": eye ",
        view.eye,
        " target ",
        view.target,
        " fov ",
        Fixed(view.fov.to_degrees(), 0),
        "°"
    );
    let (d, res) = (*data, view.map.clone());
    let high = grass.0;
    let mut bag = layers.lend(&[], 0);
    let task = Job::spawn(move || {
        let map = MapFile::open_resource(d.vfs, &res)?;
        let mut levels = Vec::new();
        for (i, r) in map.regions.iter().enumerate() {
            if r.level_size > 0 {
                let level = map.level(i)?;
                levels.push((
                    i,
                    gd_world::build_level(level, r, &d, Some(&mut bag), high)?,
                ));
            }
        }
        Ok((map, levels, bag))
    });
    let music = view
        .music
        .as_deref()
        .and_then(|m| sounds.file(&data, m))
        .map(|f| {
            use gd_audio::{ENGINE_HZ, SoundClass};
            let speed = f.speed(ENGINE_HZ);
            let e = gd_audio::spawn_2d(&mut commands, SoundClass::Music, 0.6, speed, f, true);
            commands.entity(e).insert(MenuSceneEntity);
            e
        });
    commands.insert_resource(MenuScene {
        task: Some(task),
        music,
    });
    commands.insert_resource(MenuBackdrop {
        view,
        map: None,
        levels: Levels::new(Vec::new()),
        time,
    });
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
#[inline(never)]
fn finish_scene(
    mut scene: ResMut<MenuScene>,
    mut commands: Commands,
    mut a: gd_render::character::CharAssets,
    mut terrain_mats: ResMut<Assets<gd_world::TerrainMaterial>>,
    mut decal_mats: gd_render::decal::DecalMats,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut backdrop: ResMut<MenuBackdrop>,
    mut layers: ResMut<gd_render::render::terrain::TerrainLayers>,
    options: Option<Res<GameOptions>>,
) {
    let Some(task) = scene.task.as_mut() else {
        return;
    };
    let Some(r) = task.poll() else {
        return;
    };
    scene.task = None;
    let (map, levels, bag) = match r {
        Ok(v) => v,
        Err(e) => {
            warn!("main-menu scene: ", e);
            return;
        }
    };
    let mut coll = crate::collision::WorldCollision::default();
    let mut receivers = gd_render::decal::DecalReceivers::default();
    let opts = gd_world::LevelOpts::new(
        options.is_some_and(|o| gd_render::render::terrain::is_ultra(&o)),
        #[cfg(feature = "dev")]
        &hooks.render,
    );
    for (i, mut cpu) in levels {
        let (origin, sectors) = (cpu.origin(), cpu.take_sectors());
        let root = gd_world::spawn_level(
            cpu,
            false,
            &mut commands,
            &mut a,
            &mut terrain_mats,
            &mut decal_mats,
            &mut coll,
            &mut receivers,
            opts,
        );
        commands.entity(root).insert(MenuSceneEntity);
        backdrop.levels.add(i, root, origin, sectors);
    }
    if let Some(e) = ambient_shadow(
        &mut commands,
        &a.data,
        &backdrop.view,
        &mut a.meshes,
        &mut a.mats,
        &mut a.images,
        &mut a.textures,
    ) {
        commands.entity(e).put(MenuSceneEntity);
    }
    backdrop.map = Some(map);
    layers.restore(bag);
}

/// The character's `AmbientShadow` quad. PORT: 2 cm above `mmPlayerPosition` (the source of the engine's point
/// was not traced); no depth bias.
fn ambient_shadow(
    commands: &mut Commands,
    data: &GameData,
    view: &MenuView,
    meshes: &mut Assets<Mesh>,
    materials: &mut gd_render::render::material::MaterialAssets,
    images: &mut Assets<Image>,
    textures: &mut gd_render::textures::Textures,
) -> Option<Entity> {
    let tex = textures.get(
        data,
        gd_formats::sym::Sym::new("fx/textures/ambientshadowmainmenu.tex"),
        images,
    )?;
    use gd_render::render::material::{FLAG_UNLIT, GdMaterial, GdParams, PassStates};
    let defaults = &materials.defaults;
    let mat = GdMaterial {
        params: GdParams {
            flags: anvil_scene::math::UVec4::new(0, FLAG_UNLIT, 0, 0),
            ..default()
        },
        base: tex,
        bump: defaults.flat_normal.clone(),
        glow: defaults.black.clone(),
        detail: defaults.white.clone(),
        snow_base: defaults.white.clone(),
        snow_normal: defaults.flat_normal.clone(),
        grass: defaults.grass.clone(),
        states: PassStates {
            blend: Some((6, 8)),
            cull: 0,
            depth_write: false,
            alpha_test: false,
            ..default()
        },
    };
    let mat = materials.gd.add(mat);
    let mesh = meshes.add(Mesh::plane(2.0, 2.0));
    let at = view.player.translation + Vec3::Y * 0.02;
    Some(
        commands
            .spawn((
                Mesh3d(mesh),
                MeshMaterial3d(mat),
                Transform::from_translation(at),
                anvil_scene::light::NotShadowCaster,
            ))
            .id(),
    )
}

fn close_scene(
    mut commands: Commands,
    owned: Query<Entity, With<MenuSceneEntity>>,
    mut cams: Query<&mut Projection, With<GameCamera>>,
) {
    for e in &owned {
        commands.entity(e).try_despawn();
    }
    for mut p in &mut cams {
        *p = gd_render::camera::world_projection();
    }
    commands.remove_resource::<MenuScene>();
    commands.remove_resource::<MenuBackdrop>();
}

fn menu_camera(
    backdrop: Res<MenuBackdrop>,
    mut cams: Query<(&mut GameCamera, &mut Transform, &mut Projection)>,
) {
    let v = &backdrop.view;
    for (mut c, mut t, mut p) in &mut cams {
        c.target = v.target;
        *t = Transform::from_translation(v.eye).looking_at(v.target, Vec3::Y);
        if (p.fov, p.near, p.far) != (v.fov, v.near, v.far) {
            (p.fov, p.near, p.far) = (v.fov, v.near, v.far);
        }
    }
}
