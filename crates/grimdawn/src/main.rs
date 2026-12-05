//! Grim Dawn reimplementation on the engine. Reads the user's installed game data.
//!
//! The game folder ([`game_root`]): `--game-dir <path>` (or `--game-dir=<path>`) when given, else (`dev`
//! builds only) `GD_ROOT`, else the folder of the executable, then the working folder. A folder is the install
//! when it holds `database/database.arz` ([`data::find_install`]).
// the engine system parameters are long by nature; allowed for them here.
#![allow(clippy::type_complexity)]
// The shipped binary links no std: its own entry point, panic handler and allocator (below). Unit tests are an
// ordinary std crate.
#![cfg_attr(not(test), no_std, no_main)]
extern crate alloc;
#[cfg(test)]
extern crate std;

use anvil_platform::io::Stderr;
#[cfg(not(test))]
use core::ffi::{c_char, c_int};
use core::fmt::Write as _;

/// The ECS and app surface this crate uses, from the engine facade crates.
pub mod prelude {
    pub use anvil_app::input::{ButtonInput, KeyCode, MouseButton};
    pub use anvil_app::state::{
        AppExtStates, DespawnOnExit, NextState, OnEnter, OnExit, State, States, in_state,
    };
    pub use anvil_app::time::{RealTime, Time};
    pub use anvil_app::{AddMsg, EntityPut, InitDefault};
    pub use anvil_appcore::prelude::*;
    pub use anvil_base::prelude::*;
    pub use anvil_ecs::prelude::*;
    pub use anvil_gfx::material::MeshMaterial3d;
    pub use anvil_gfx::ui::{
        BackgroundColor, BackgroundGradient, BorderColor, ComputedNode, Display, GlobalZIndex,
        ImageNode, Node, Overflow, PositionType, UiRect, UiSeq, UiSystems, UiTransform, Val,
        ZIndex,
    };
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
    pub use log::{debug, error, info, trace, warn};
}

use anvil_scene::window::PresentMode;
use gd_game::{afflictions, collision, combat, consumables, data};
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

/// glibc's dynamic mmap threshold grows toward 32 MB as big blocks free, so a level unload's mesh /
/// texture / nav buffers go back to the OS with `munmap`/`madvise` — and the *next* travel's first
/// allocations fault every page back in on the frame thread (travel spikes). Pin the threshold and
/// keep a top pad so those blocks recycle through the heap instead. Linux/gnu only; other allocators
/// ignore this.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn tune_allocator() {
    // SAFETY: mallopt only tunes this process's allocator parameters; no pointers, no threads yet.
    unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, 64 * 1024) };
    // SAFETY: as above.
    unsafe { libc::mallopt(libc::M_TRIM_THRESHOLD, 64 * 1024 * 1024) };
    // SAFETY: as above.
    unsafe { libc::mallopt(libc::M_TOP_PAD, 16 * 1024 * 1024) };
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn tune_allocator() {}

#[cfg(not(test))]
#[global_allocator]
static ALLOC: anvil_platform::heap::Malloc = anvil_platform::heap::Malloc;

#[cfg(not(test))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    writeln!(Stderr, "panic: {info}").unwrap_or_default();
    anvil_platform::process::abort()
}

// The precompiled `alloc` was built with unwinding, so it names the unwinder. Every profile is `panic = "abort"`
// and nothing unwinds: these two symbols only satisfy the linker (Linux; the MSVC CRT supplies its own).
#[cfg(all(not(test), target_os = "linux"))]
#[unsafe(no_mangle)]
extern "C" fn rust_eh_personality() {}

#[cfg(all(not(test), target_os = "linux"))]
#[unsafe(no_mangle)]
extern "C" fn _Unwind_Resume() -> ! {
    anvil_platform::process::abort()
}

/// The C entry point (glibc's `__libc_start_main`, the MSVC CRT's `mainCRTStartup`).
#[cfg(not(test))]
#[unsafe(no_mangle)]
pub extern "C" fn main(_argc: c_int, _argv: *const *const c_char) -> c_int {
    run()
}

#[cfg_attr(test, allow(dead_code))]
fn run() -> i32 {
    tune_allocator();
    // Ctrl-C ends the session like closing the window (the shell polls the flag).
    anvil_platform::signal::install_interrupt();
    // A release build compiles every log macro out and installs no logger.
    #[cfg(feature = "dev")]
    anvil_app::shell::logger::init();
    let root = match game_root() {
        Ok(root) => root,
        Err(e) => {
            writeln!(Stderr, "error: {e}").unwrap_or_default();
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
        .map(|text| gd_game_core::options::GameOptions::parse(&text).int("device"))
        .unwrap_or(0);
    let adapters = render_devices::enumerate();
    let adapter = usize::try_from(device)
        .ok()
        .and_then(|i| adapters.get(i))
        .map(|a| a.name.clone());
    // The gfx renderer (gd_render::gfx::GfxPlugin) picks this adapter; Vulkan is the port's single
    // backend (Linux and Windows), pinned inside GfxDevice.
    let resolution: (u32, u32) = (1600, 900);
    #[cfg(feature = "dev")]
    let resolution = hooks.render.res.unwrap_or(resolution);
    // A hidden window gets no frame callbacks from the compositor: no vsync for `GD_SHOT`.
    let present_mode = PresentMode::AutoVsync;
    #[cfg(feature = "dev")]
    let present_mode = if hooks.shot.path.is_some() {
        PresentMode::AutoNoVsync
    } else {
        present_mode
    };
    let mut app = App::new();
    #[cfg(feature = "dev")]
    if let Some(d) = &hooks.session.save_dir {
        app.insert_resource(gd_game_core::session::SaveDir(d.into()));
    }
    #[cfg(feature = "dev")]
    app.insert_resource(hooks);
    // Only the platform / data stack; audio and rendering are the port's own (`GfxPlugin` takes the main
    // window's raw handles and owns the device/surface).
    let plugins = (
        anvil_appcore::TaskPoolPlugin::default(),
        anvil_app::frame::FrameCountPlugin,
        anvil_app::time::TimePlugin,
        anvil_scene::transform::TransformPlugin,
        anvil_app::input::InputPlugin,
        anvil_app::shell::ShellPlugin {
            title: "Grim Dawn (Rust port)",
            app_id: "grimdawn",
            size: UVec2::new(resolution.0, resolution.1),
            present_mode,
        },
        anvil_scene::ScenePlugin,
    );
    app.insert_resource(render_devices::RenderAdapters { entries: adapters })
        .add_plugins(plugins)
        .add_plugins(gd_render::gfx::GfxPlugin {
            adapter_name: adapter.clone(),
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
    .add_systems(Update, follow_focus);
    #[cfg(feature = "dev")]
    app.add_systems(Update, magenta_clear);
    #[cfg(feature = "dev")]
    match &adapter {
        Some(name) => info!("render adapter: {name} (Vulkan)"),
        None => info!("render adapter: default (Vulkan)"),
    }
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
            "no Grim Dawn install found (no {} in: {}); start with --game-dir <the Grim Dawn folder>",
            gd_game_core::data::INSTALL_MARKER,
            tried.join(", ")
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

/// Start the camera at the player spawn point (world mode).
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

fn place_camera(
    world: Option<Res<gd_world::StreamedMap>>,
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
    if let (Ok(c), Some(mut f)) = (cams.single(), focus) {
        f.set_if_neq(gd_game_core::levels::StreamFocus(c.target));
    }
}
