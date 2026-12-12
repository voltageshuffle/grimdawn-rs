//! The play session's start point: `map.dat`'s spawn, else (a save without one) the loaded character's
//! respawn point, a uid resolved through the map's instance groups as the engine does. The session
//! state itself (character choice, [`LoadedCharacter`]) is `gd_game::session`.
use crate::prelude::*;
pub use gd_game::session::*; // incl. `in_game`, which `AppState` mirrors
use gd_game_core::save::MapLayout;
pub use gd_game_core::session::*;
use gd_ui::state::session::AppState;
use gd_world::StreamedMap;

/// `AppState` follows the session resources (PreUpdate, so the transition applies the same frame).
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn sync_state(
    ready: Option<Res<SessionReady>>,
    progress: Option<Res<gd_game_core::progress::PlayerProgress>>,
    inventory: Option<Res<gd_game_core::inventory::Inventory>>,
    players: Query<(), With<gd_game_core::player::Player>>,
    state: Res<State<AppState>>,
    mut next: ResMut<NextState<AppState>>,
    world: Option<Res<StreamedMap>>,
    layout: Option<Res<MapLayout>>,
    levels: Option<Res<gd_game_core::levels::Levels>>,
    start: Option<Res<PlayerStart>>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut fast: ResMut<gd_render::model::LoadFast>,
) {
    let session = ready.is_some();
    let want = if in_game(ready, progress, inventory, players) {
        // Lift the cover only once the spawn area is fully streamed in, like a teleport; once playing,
        // stay playing. The test arena replaces the streamed levels, so it does not wait.
        let area_ready = || match (&world, &levels, &start, &layout) {
            (Some(w), Some(l), Some(sp), Some(m)) => w.area_ready(&m.0, l, sp.0),
            _ => true,
        };
        #[cfg(feature = "dev")]
        let area_ready = || hooks.session.testworld.is_some() || area_ready();
        if *state.get() == AppState::InGame || area_ready() {
            AppState::InGame
        } else {
            AppState::Loading
        }
    } else if session {
        AppState::Loading
    } else {
        AppState::Menu
    };
    if *state.get() != want {
        next.set(want);
    }
    // Not playing (the loading cover, the menu and its backdrop build): the streaming spawn and
    // background-load finishers may spend most of a frame — no gameplay needs the frame time.
    fast.0 = want != AppState::InGame;
}

pub struct SessionPlugin;

impl Plugin for SessionPlugin {
    fn build(&self, app: &mut App) {
        app.init_state::<AppState>()
            .init_default::<gd_render::model::LoadFast>()
            .add_systems(PreUpdate, sync_state)
            .add_systems(
                Update,
                (
                    resolve_start,
                    save_input.before(gd_game::save::SaveStage::Save),
                ),
            );
        // In the first frame, after the startup schedules: the session's baseline (`begin`) must hold what they
        // spawn (cameras, lights), or Exit to Main Menu despawns it as the session's.
        #[cfg(feature = "dev")]
        app.add_systems(First, load_save.run_if(run_once));
    }
}

#[allow(clippy::too_many_arguments)] // the engine system params
fn resolve_start(
    mut commands: Commands,
    layout: Option<Res<MapLayout>>,
    character: Option<Res<LoadedCharacter>>,
    start: Option<Res<PlayerStart>>,
    ready: Option<Res<SessionReady>>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    choice: Res<gd_game_core::session::Choice>,
    groups: Res<gd_game::unique::InstanceGroups>,
) {
    if start.is_some() || ready.is_none() {
        return;
    }
    let Some(layout) = layout else { return };
    #[cfg(feature = "dev")]
    let hooked = hooks
        .session
        .start
        .as_deref()
        .and_then(gd_game::save::start_hook);
    #[cfg(not(feature = "dev"))]
    let hooked = None;
    if let Some(p) = hooked.or_else(|| {
        gd_game::save::player_start(
            &layout.0,
            &groups.0,
            layout.spawn_point(),
            character.as_deref().map(|c| &c.0),
            &choice,
        )
    }) {
        commands.insert_resource(PlayerStart(p));
    }
}

/// F5 saves (PORT: the port's key, no engine binding found for it), and so does closing the window (the game saves
/// on quit).
fn save_input(
    keys: Res<ButtonInput<KeyCode>>,
    mut closing: MessageReader<anvil_scene::window::WindowCloseRequested>,
    mut out: MessageWriter<gd_game::save::SaveRequest>,
) {
    if keys.just_pressed(KeyCode::F5) || closing.read().count() > 0 {
        out.write(gd_game::save::SaveRequest);
    }
}
