//! Grim Dawn reimplementation on the engine. Reads the user's installed game data.
//!
//! The game folder ([`game_root`]): `--game-dir <path>` (or `--game-dir=<path>`) when given, else (`dev`
//! builds only) `GD_ROOT`, else the folder of the executable, then the working folder. A folder is the install
//! when it holds `database/database.arz` ([`gd_game_core::data::find_install`]).
//!
//! The game is this library; `main.rs` is only the binary's entry point, panic handler and allocator.
// System parameter tuples are long by nature.
#![allow(clippy::type_complexity)]
#![no_std]
#![cfg_attr(
    test,
    no_main,
    feature(custom_test_frameworks),
    reexport_test_harness_main = "test_main"
)]
#![cfg_attr(test, test_runner(anvil_platform::test::runner))]

#[cfg(test)]
anvil_platform::test_entry!();

use anvil_platform::io::Stderr;
use gd_formats::options::Opt;

/// The ECS and app surface this crate uses, from the engine facade crates.
pub mod prelude {
    pub use anvil_app::input::{ButtonInput, KeyCode, MouseButton};
    pub use anvil_app::state::{
        AppExtStates, DespawnOnExit, NextState, OnEnter, OnExit, State, States, in_state,
    };
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_base::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_gfx::material::MeshMaterial3d;
    pub use anvil_gfx::ui::{
        BackgroundColor, BackgroundGradient, BorderColor, ComputedNode, Display, GlobalZIndex,
        ImageNode, Node, Overflow, UiRect, UiSeq, UiSystems, UiTransform, Val, ZIndex,
    };
    pub use anvil_platform::log::{debug, error, info, trace, warn};
    pub use anvil_platform::math::Float as _;
    pub use anvil_scene::assets::{Asset, AssetApp, AssetEvent, AssetId, Assets, Handle};
    pub use anvil_scene::color::{Color, LinearRgba, Srgba};
    pub use anvil_scene::math::prelude::*;
    pub use anvil_scene::prelude::*;
    pub use anvil_scene::transform::prelude::*;
    pub use anvil_scene::window::Window;
    pub use anvil_utils::prelude::*;
    pub use gd_formats::sym::Sym;
    pub use gd_formats::sym::{SymMap, SymSet};
    pub use gd_ui_kit::{RootTag, Roots};
}

use anvil_scene::window::PresentMode;
use gd_game::{consumables, data};
use gd_game_actors::{afflictions, collision, combat};
mod ascendant;
mod breakables;
mod camera_input;
mod casting;
mod chests;
mod controller_target;
mod crafting;
mod cursor;
mod death;
#[cfg(feature = "dev")]
mod dev;
mod devotion;
mod doll;
mod doors;
mod endless_shrine;
mod evade;
mod exit;
mod fade;
mod fps_limit;
mod gibs;
mod heap;
mod hover;
mod illusion;
mod inventory;
mod loot;
mod menu;
mod menu_scene;
mod monsters;
mod npc_marks;
mod pets;
mod physics_decoration;
mod player;
mod ragdoll;
mod record_facts;
mod render_devices;
mod reroll;
mod riftgates;
mod session;
mod settings;
mod story;
mod trade;
mod ui;
mod video;
mod weather;

use crate::prelude::*;

/// Runs the game; the process exit code.
pub fn run() -> i32 {
    #[cfg(feature = "dev")]
    anvil_platform::log::init(anvil_platform::env::var(c"RUST_LOG").as_deref());
    let root = match game_root() {
        Ok(root) => root,
        Err(e) => {
            let mut err = Stderr;
            fmtln!(err, "error: ", e);
            return 1;
        }
    };
    // Before the plugins are built: plugin builds read the hooks.
    #[cfg(feature = "dev")]
    let hooks = gd_game_core::hooks::Hooks::from_env();
    // The `device` option (int 7) picks the launch adapter. PORT: applied at the next launch only; an
    // out-of-range index keeps the default adapter.
    let options_file = gd_ui_kit::state::settings::path();
    #[cfg(feature = "dev")]
    let options_file = hooks.session.options_file.clone().unwrap_or(options_file);
    let device = anvil_platform::fs::read_to_string(&options_file)
        .map(|text| gd_game_core::options::GameOptions::parse(&text).int(Opt::Device))
        .unwrap_or(0);
    let adapters = render_devices::enumerate();
    let adapter = usize::try_from(device)
        .ok()
        .and_then(|i| adapters.get(i))
        .map(|a| a.name.clone());
    let resolution: (u32, u32) = (1600, 900);
    #[cfg(feature = "dev")]
    let resolution = hooks.render.res.unwrap_or(resolution);
    let mut app = App::new();
    #[cfg(feature = "dev")]
    if let Some(d) = &hooks.session.save_dir {
        app.insert_resource(gd_game_core::session::SaveDir(d.into()));
    }
    #[cfg(feature = "dev")]
    if hooks.render.sys_times {
        anvil_ecs::schedule::systime::enable();
    }
    #[cfg(feature = "dev")]
    app.insert_resource(hooks);
    let plugins = (
        anvil_appcore::TaskPoolPlugin,
        anvil_app::frame::FrameCountPlugin,
        anvil_app::time::TimePlugin,
        anvil_scene::transform::TransformPlugin,
        anvil_app::input::InputPlugin,
        anvil_app::shell::ShellPlugin {
            title: "Grim Dawn (Rust port)",
            app_id: "grimdawn",
            size: UVec2::new(resolution.0, resolution.1),
            present_mode: PresentMode::AutoVsync,
        },
        anvil_scene::ScenePlugin,
    );
    #[cfg(feature = "dev")]
    match &adapter {
        Some(name) => info!("render adapter: ", name, " (Vulkan)"),
        None => info!("render adapter: default (Vulkan)"),
    }
    app.insert_resource(render_devices::RenderAdapters { entries: adapters })
        .add_plugins(plugins)
        .add_plugins(gd_render::gfx::GfxPlugin {
            adapter_name: adapter,
        });
    app.add_systems(Last, cursor::follow_game_cursor);
    app.add_plugins((
        data::DataPlugin { root },
        gd_game::GameLogicPlugin,
        gd_render::camera::CameraPlugin,
        camera_input::CameraInputPlugin,
        gd_render::textures::TexturePlugin,
        gd_render::model::ModelPlugin,
    ))
    .add_plugins((
        gd_render::character::CharacterPlugin,
        gd_render::render::GdRenderPlugin,
        menu_scene::MenuPlugin,
    ))
    .add_plugins(gd_render::fx::FxPlugin)
    .add_plugins((gd_ui::UiPlugin, ui::UiPlugin))
    .add_plugins(story::StoryPlugin)
    .add_plugins(heap::HeapPlugin)
    .add_plugins((
        exit::ExitPlugin,
        gd_world::WorldPlugin,
        player::PlayerPlugin,
        gd_audio::GameAudioPlugin,
        session::SessionPlugin,
        gd_render::water::WaterPlugin,
        weather::WeatherPlugin,
        monsters::MonstersPlugin,
        casting::CastingViewPlugin,
        loot::LootPlugin,
        inventory::InventoryPlugin,
        gd_ui::tooltip::TooltipPlugin,
    ))
    .add_plugins((
        chests::ChestsPlugin,
        doors::DoorsPlugin,
        breakables::BreakablesPlugin,
        (
            physics_decoration::PhysicsDecorationViewPlugin,
            ragdoll::RagdollViewPlugin,
        ),
        riftgates::RiftgatesPlugin,
        death::DeathPlugin,
        trade::TradePlugin,
        npc_marks::NpcMarksViewPlugin,
        gd_render::trails::TrailsPlugin,
        gd_render::beams::BeamsPlugin,
        gd_render::lightning::LightningPlugin,
        devotion::DevotionViewPlugin,
        menu::MenuPlugin,
    ))
    .add_plugins((
        endless_shrine::EndlessShrineViewPlugin,
        gd_render::see_through::SeeThroughPlugin,
        gd_world::decoration_anim::DecorationAnimPlugin,
        hover::HoverPlugin,
        gd_render::icy::IcyPlugin,
        controller_target::ControllerTargetPlugin,
        record_facts::RecordFactsPlugin,
        doll::DollPlugin,
        gd_render::chaos_beam::ChaosBeamPlugin,
        video::VideoPlugin,
    ))
    .add_plugins((
        evade::EvadeInputPlugin,
        pets::PetInputPlugin,
        ascendant::AscendantPlugin,
        settings::SettingsPlugin,
        fps_limit::FpsLimitPlugin,
    ))
    .add_systems(Startup, setup_lighting)
    .add_systems(PostStartup, place_camera)
    .add_systems(Update, follow_focus)
    .add_systems(
        OnEnter(gd_ui::state::session::AppState::InGame),
        save_pipeline_cache,
    )
    .add_systems(
        OnExit(gd_ui::state::session::AppState::InGame),
        save_pipeline_cache,
    );
    #[cfg(feature = "dev")]
    app.add_systems(Update, magenta_clear);
    #[cfg(feature = "dev")]
    app.add_plugins(dev::DevPlugin);
    app.run();
    0
}

/// The Grim Dawn install the session mounts (module doc). The error names the folders tried and the option.
/// PORT: the real game reads the install it runs from; the port also takes the folder as an argument.
fn game_root() -> Result<String, String> {
    let mut given = None;
    let mut args = anvil_platform::env::args().into_iter().skip(1);
    while let Some(a) = args.next() {
        if a == "--game-dir" {
            given = Some(args.next().ok_or("--game-dir needs the Grim Dawn folder")?);
        } else if let Some(p) = a.strip_prefix("--game-dir=") {
            given = Some(p.to_owned());
        }
    }
    let candidates: Vec<String> = match given {
        Some(dir) => vec![dir],
        None => {
            let mut c = Vec::new();
            #[cfg(feature = "dev")]
            c.extend(anvil_platform::env::var(c"GD_ROOT"));
            c.extend(
                anvil_platform::env::current_exe()
                    .and_then(|e| anvil_platform::path::parent(&e).map(str::to_owned)),
            );
            c.extend(anvil_platform::env::current_dir());
            c
        }
    };
    gd_game_core::data::find_install(candidates).map_err(|tried| {
        format!(
            "no Grim Dawn install found (no ",
            gd_game_core::data::INSTALL_MARKER,
            " in: ",
            tried.join(", "),
            "); start with --game-dir <the Grim Dawn folder>"
        )
    })
}

fn setup_lighting(mut commands: Commands) {
    commands.spawn((
        DirectionalLight {
            illuminance: 9000.0,
            ..default()
        },
        Transform::from_xyz(-4.0, 10.0, 3.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

/// `GD_CLEAR`: the game camera clears to magenta, to show what the frame leaves undrawn.
#[cfg(feature = "dev")]
fn magenta_clear(
    hooks: Res<gd_game_core::hooks::Hooks>,
    mut cams: Query<&mut Camera, Added<gd_game_core::camera::GameCamera>>,
) {
    if hooks.render.clear {
        for mut c in &mut cams {
            c.clear_color = Color::srgb(1.0, 0.0, 1.0);
        }
    }
}

/// Writes the Vulkan pipeline cache at session start and end, so a crash keeps the pipelines a load or a session
/// built (Anvil skips the write when nothing was added; the device also saves on exit).
fn save_pipeline_cache(renderer: Option<Res<gd_render::gfx::driver::GfxRenderer>>) {
    if let Some(r) = renderer {
        r.gfx.save_pipeline_cache();
    }
}

/// Start the camera at the player spawn point (world mode).
fn place_camera(
    world: Option<Res<gd_game_core::save::MapLayout>>,
    #[cfg(feature = "dev")] scene: Option<Res<dev::SceneCamera>>,
    mut cams: Query<&mut gd_game_core::camera::GameCamera>,
) {
    #[cfg(feature = "dev")]
    if scene.is_some() {
        return;
    }
    let Some(p) = world.and_then(|w| w.spawn_point()) else {
        return;
    };
    for mut c in &mut cams {
        c.target = p;
    }
}

fn follow_focus(
    cams: Query<&gd_game_core::camera::GameCamera>,
    focus: Option<ResMut<gd_game_core::levels::StreamFocus>>,
) {
    if let (Some(c), Some(mut f)) = (cams.single(), focus) {
        f.set_if_neq(gd_game_core::levels::StreamFocus(c.target));
    }
}
