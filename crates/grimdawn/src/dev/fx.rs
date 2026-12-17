//! Effect checks: `GD_FX` places effects (`FxPak` records: sound, shake, mesh, particles) in a row next to the
//! spawn point; `GD_FX_GRID=n` repeats each as an n×n grid. With `GD_FPS` the effect counters are logged every
//! second.
use crate::prelude::*;
use gd_game_core::data::GameData;
use gd_game_core::hooks::Hooks;
use gd_render::fx::{Effect, EffectSpec, FxStats, FxView, simulated, spawn_effect_record};

pub fn plugin(app: &mut App) {
    app.add_systems(PostStartup, scene)
        .add_systems(Last, log_stats.run_if(|hooks: Res<Hooks>| hooks.render.fps));
}

fn scene(
    hooks: Res<Hooks>,
    mut commands: Commands,
    world: Option<Res<gd_game_core::save::MapLayout>>,
    data: Res<GameData>,
) {
    let Some(list) = &hooks.render.fx else {
        return;
    };
    let grid = hooks.render.fx_grid;
    let base = world.and_then(|w| w.spawn_point()).unwrap_or(Vec3::ZERO);
    for (i, p) in list.split(';').filter(|s| !s.is_empty()).enumerate() {
        // A dev hook: the names live for the process.
        let sym = gd_formats::sym::Sym::new(p);
        let p = sym.as_str();
        for gx in 0..grid {
            for gz in 0..grid {
                let off = Vec3::new(
                    i as f32 * 4.0 - 4.0 + gx as f32 * 3.0,
                    0.0,
                    3.0 + gz as f32 * 3.0,
                );
                let t = Transform::from_translation(base + off);
                if data.db.get(p).is_some_and(|r| r.class == "FxPak") {
                    gd_game_core::visuals::spawn_fx(&mut commands, &data, sym, t);
                } else if p.ends_with(".dbr") {
                    spawn_effect_record(&mut commands, p, t);
                } else {
                    commands.spawn((EffectSpec::pfx(sym), t, Visibility::default()));
                }
            }
        }
    }
}

fn log_stats(
    time: Res<Time>,
    stats: Res<FxStats>,
    mut acc: Local<(f32, f32, u32)>,
    fx: Query<(
        &Effect,
        &GlobalTransform,
        Option<&InheritedVisibility>,
        Has<FxView>,
    )>,
    cams: Query<&gd_game_core::camera::GameCamera>,
) {
    acc.0 += time.delta_secs();
    acc.1 += stats.update_ms;
    acc.2 += 1;
    if acc.0 < 1.0 {
        return;
    }
    let focus = cams.iter().next().map(|c| c.target);
    let (mut active, mut particles) = (0, 0);
    for (effect, g, inherited, other_view) in &fx {
        if simulated(g.translation(), inherited, other_view, focus) {
            active += 1;
        }
        particles += effect
            .emitters
            .iter()
            .map(|em| em.state.particles.len())
            .sum::<usize>();
    }
    info!(
        "fx: ",
        fx.iter().len(),
        " effects, ",
        active,
        " simulated, ",
        particles,
        " particles, update ",
        Fixed(acc.1 / acc.2 as f32, 2),
        " ms/frame"
    );
    *acc = (0.0, 0.0, 0);
}
