//! Session audit: `GD_CENSUS` writes, `GD_CENSUS_SECS` (default 25) seconds after the session began, what the
//! session added to the world since then: resources created, resources that existed before and were mutated,
//! and the entity kinds spawned (archetype census). Only with the `audit` feature (`cargo dev-build --features
//! audit`), which turns on the engine's `debug` feature: the world walk and the component and resource names.
use crate::prelude::*;
use anvil_ecs::component::ComponentId;
use anvil_platform::collections::HashSet;
use gd_ui::state::session::AppState;

pub struct AuditPlugin;

impl Plugin for AuditPlugin {
    fn build(&self, app: &mut App) {
        if app
            .world()
            .resource::<gd_game_core::hooks::Hooks>()
            .audit
            .census
            .is_some()
        {
            app.add_systems(
                First,
                baseline.run_if(resource_added::<gd_game_core::session::SessionReady>),
            )
            .add_systems(Update, report.run_if(in_state(AppState::InGame)));
        }
    }
}

struct Baseline {
    resources: HashSet<ComponentId>,
    entities: HashSet<Entity>,
    tick: anvil_ecs::change_detection::Tick,
    at: anvil_platform::time::Instant,
    reported: bool,
}
anvil_ecs::resources!(Baseline);

fn baseline(world: &mut World) {
    let resources = world.iter_resources().map(|(id, ..)| id).collect();
    let entities = world.iter_entities().map(|e| e.id()).collect();
    let tick = world.read_change_tick();
    world.insert_resource(Baseline {
        resources,
        entities,
        tick,
        at: anvil_platform::time::Instant::now(),
        reported: false,
    });
}

fn report(world: &mut World) {
    let census_secs = world
        .resource::<gd_game_core::hooks::Hooks>()
        .audit
        .census_secs;
    let Some(b) = world.get_resource::<Baseline>() else {
        return;
    };
    if b.reported || b.at.elapsed().as_secs_f32() < census_secs {
        return;
    }
    world.resource_mut::<Baseline>().reported = true;
    let b = world.resource::<Baseline>();
    let now = world.read_change_tick();
    let mut out = String::new();
    let mut created = Vec::new();
    let mut mutated = Vec::new();
    for (id, info, ticks) in world.iter_resources() {
        let name = info.name().to_string();
        if !b.resources.contains(&id) {
            created.push(name);
        } else if ticks.changed.is_newer_than(b.tick, now) {
            mutated.push(name);
        }
    }
    created.sort();
    mutated.sort();
    out += &format!(
        "== resources created in the session (",
        created.len(),
        ")\n",
        created.join("\n"),
        "\n\n== resources that existed before and were mutated (",
        mutated.len(),
        ")\n",
        mutated.join("\n"),
        "\n\n"
    );
    let mut kinds: Vec<(String, usize)> = Vec::new();
    let mut total = 0;
    for e in world.iter_entities() {
        if b.entities.contains(&e.id()) {
            continue;
        }
        total += 1;
        let mut names: Vec<String> = e
            .archetype()
            .components()
            .iter()
            .copied()
            .filter_map(|c| world.components().get_info(c).map(|i| i.name().to_string()))
            .filter(|n| {
                !n.contains("Visibility")
                    && !n.contains("anvil_scene::transform")
                    && !n.contains("ViewVisibility")
            })
            .collect();
        names.sort();
        let set = names.join(", ");
        match kinds.iter_mut().find(|k| k.0 == set) {
            Some(k) => k.1 += 1,
            None => kinds.push((set, 1)),
        }
    }
    kinds.sort_by(|a, b| a.0.cmp(&b.0));
    kinds.sort_by_key(|k| core::cmp::Reverse(k.1));
    out += &format!(
        "== entities spawned in the session (",
        total, "), by component set\n"
    );
    for (k, n) in kinds {
        out += &format!(n, "\t", k, "\n");
    }
    if let Some(path) = &world.resource::<gd_game_core::hooks::Hooks>().audit.census {
        anvil_platform::fs::write(path, out.as_bytes()).unwrap_or_default();
    }
}
