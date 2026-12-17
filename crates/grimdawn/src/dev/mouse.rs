//! `GD_MOUSE`: the real mouse without one. Each event, at its time after the player spawned (real time),
//! moves the window's cursor or writes a `MouseButtonInput` before the input systems (`First`), so every system
//! sees it as the OS pointer. At most one event fires a frame, so a press, the moves and the release land in
//! separate frames even when frames are slow. Each event logs the player's position (`GD_MOUSE: <event> ...`).
use crate::prelude::*;
use anvil_app::input::{ButtonState, MouseButtonInput};
use gd_game_core::hooks::Hooks;

pub fn plugin(app: &mut App) {
    if !app.world().resource::<Hooks>().ui.mouse.is_empty() {
        app.add_systems(First, scripted_mouse);
    }
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
pub(super) fn scripted_mouse(
    hooks: Res<Hooks>,
    time: Res<RealTime>,
    mut win: ResMut<Window>,
    players: Query<&Transform, With<gd_game_core::player::Player>>,
    labels: Query<(
        &crate::loot::ItemLabel,
        &anvil_gfx::ui::ComputedNode,
        &Visibility,
    )>,
    items: Query<(&crate::loot::GroundItem, &GlobalTransform)>,
    mut buttons: MessageWriter<MouseButtonInput>,
    mut state: Local<(Option<f32>, usize)>,
) {
    let Some(tf) = players.single() else { return };
    let now = time.elapsed_secs();
    let start = *state.0.get_or_insert(now);
    if let Some((at, event)) = hooks.ui.mouse.get(state.1)
        && now - start >= *at
    {
        state.1 += 1;
        let button = match event.as_str() {
            "down" => Some((MouseButton::Left, ButtonState::Pressed)),
            "up" => Some((MouseButton::Left, ButtonState::Released)),
            "rdown" => Some((MouseButton::Right, ButtonState::Pressed)),
            "rup" => Some((MouseButton::Right, ButtonState::Released)),
            _ => None,
        };
        if let Some((button, state)) = button {
            buttons.write(MouseButtonInput { button, state });
        }
        match event.as_str() {
            "down" | "up" | "rdown" | "rup" | "log" => {}
            "item" => {
                let label = labels
                    .iter()
                    .filter(|(_, _, v)| **v != Visibility::Hidden)
                    .filter_map(|(l, gt, _)| {
                        let (gi, at) = items.get(l.owner).ok()?;
                        gi.item.as_ref()?;
                        Some((at.translation().distance(tf.translation), gt.rect.center()))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                match label {
                    Some((_, p)) => win.set_physical_cursor_position(Some(p.as_dvec2())),
                    None => warn!("GD_MOUSE: no item label shown"),
                }
            }
            xy => match xy
                .split_once(',')
                .and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)))
            {
                Some((x, y)) => {
                    win.set_physical_cursor_position(Some(anvil_scene::math::DVec2::new(x, y)))
                }
                None => warn!("GD_MOUSE: unknown event ", xy),
            },
        }
        info!(
            "GD_MOUSE: ",
            event,
            " at ",
            Fixed(now - start, 1),
            "s; cursor ",
            match win.physical_cursor_position() {
                Some(p) => format!(p.x, ",", p.y),
                None => "-".into(),
            },
            ", player at (",
            Fixed(tf.translation.x, 2),
            ", ",
            Fixed(tf.translation.y, 2),
            ", ",
            Fixed(tf.translation.z, 2),
            ")"
        );
    }
}
