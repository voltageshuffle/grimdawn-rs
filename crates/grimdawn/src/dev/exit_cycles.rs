//! `GD_EXIT_CYCLES` plays `n + 1` sessions in a row, each
//! `GD_EXIT_SECS` seconds in game, exiting to the menu ([`crate::exit`]) and starting the same character again
//! in between; logs the resident memory and the entity count at each stop (`exit-cycle:`), and with the `audit`
//! feature, at each menu stop the biggest archetypes (component names need the `audit` feature). Quits at the end of the
//! last session.
use crate::prelude::*;
use gd_game_core::hooks::Hooks;
use gd_ui::state::exit::ExitToMenu;
use gd_ui::state::session::AppState;

/// Set by `exit_cycles`: the session after the menu starts from the hooks.
struct Restart;
anvil_ecs::resources!(Restart);

pub(super) fn plugin(app: &mut App) {
    if app.world().resource::<Hooks>().audit.exit_cycles.is_none() {
        return;
    }
    app.add_systems(
        Update,
        (
            exit_cycles,
            (gd_game::session::load_save, |mut commands: Commands| {
                commands.remove_resource::<Restart>()
            })
                .chain()
                .run_if(|restart: Option<Res<Restart>>| restart.is_some()),
        )
            .chain(),
    );
}

/// What the entities are, by archetype (the biggest groups, with their components).
#[cfg(feature = "audit")]
fn dump_archetypes(world: &mut World) {
    let mut groups: Vec<(usize, String)> = world
        .archetypes()
        .iter()
        .filter(|a| !a.is_empty())
        .map(|a| {
            let names: Vec<String> = a
                .components()
                .iter()
                .filter_map(|c| world.components().get_name(*c))
                .map(|n| n.rsplit("::").next().unwrap_or("").to_owned())
                .collect();
            (a.len() as usize, names.join(","))
        })
        .collect();
    groups.sort_by_key(|g| core::cmp::Reverse(g.0));
    for (n, names) in groups.iter().take(12) {
        info!("exit-cycle:   ", Right(n, 6), " ", names);
    }
}

#[derive(Default)]
struct Cycle {
    done: u32,
    since: Option<f32>,
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn exit_cycles(
    hooks: Res<Hooks>,
    state: Res<State<AppState>>,
    time: Res<RealTime>,
    mut local: Local<Cycle>,
    mut exit: MessageWriter<ExitToMenu>,
    mut quit: MessageWriter<AppExit>,
    mut commands: Commands,
    entities: Query<Entity>,
) {
    let Some(n) = hooks.audit.exit_cycles else {
        return;
    };
    let secs = hooks.audit.exit_secs;
    let now = time.elapsed_secs();
    let stop = |what: &str, done: u32| {
        let rss_mb = anvil_platform::fs::read_to_string("/proc/self/statm")
            .ok()
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<f32>().ok())
            .map_or(0.0, |pages| pages * 4096.0 / 1.0e6);
        info!(
            "exit-cycle: ",
            what,
            " after ",
            done,
            " exits: rss ",
            Fixed(rss_mb, 0),
            " MB, ",
            entities.iter().count(),
            " entities"
        )
    };
    match state.get() {
        AppState::InGame => {
            let since = *local.since.get_or_insert(now);
            if now - since < secs {
                return;
            }
            local.since = None;
            if local.done >= n {
                stop("last session", local.done);
                quit.write(AppExit::Success);
            } else {
                stop("exiting", local.done);
                local.done += 1;
                exit.write(ExitToMenu);
            }
        }
        AppState::Menu if local.done > 0 => {
            let since = *local.since.get_or_insert(now);
            if now - since > 2.0 {
                local.since = None;
                stop("menu", local.done);
                #[cfg(feature = "audit")]
                commands.queue(dump_archetypes);
                // Leave the menu as `menu::start` does: without it `menu_scene::close_scene` never runs.
                commands.remove_resource::<crate::menu::MainMenu>();
                commands.insert_resource(Restart);
            }
        }
        _ => {}
    }
}
