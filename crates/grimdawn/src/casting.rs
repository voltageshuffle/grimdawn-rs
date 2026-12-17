//! Skill casting, presentation side: player input becomes requests
//! (`CastRequest`, `UsePotion`, a channel's held key and aim), and
//! projectile models and effect decals get their meshes. The casting rules
//! are `gd_game_actors::casting`.
use crate::prelude::*;
use gd_formats::options::Opt;
use gd_formats::sym::Sym;
pub use gd_game_actors::casting::*;
use gd_game_actors::combat::MonsterAi;
use gd_game_actors::combat::side_ref_of;
use gd_game_actors::hotbar::{ArmedSlot, CursorOverWorld, UseArmedSlot};
pub use gd_game_core::casting::*;
use gd_game_core::combat::{Combatant, Dead};
use gd_game_core::player::Player;
use gd_game_core::visuals::DropDecal;
use gd_game_core::visuals::{PendingDecal, ProjectileMesh, ProjectileModelOf};
use gd_render::fx::{DecalOwner, GroundTilt};
use gd_ui::state::casting::{CastInputStage, ClickKeys};
use gd_ui::state::inventory::UiCapture;

pub struct CastingViewPlugin;

impl Plugin for CastingViewPlugin {
    fn build(&self, app: &mut App) {
        app.register_required_components::<ProjectileMesh, Visibility>()
            .register_required_components::<PendingDecal, Visibility>()
            .register_required_components::<Projectile, Visibility>()
            // Before `potions`: the R / E press is drunk the same frame.
            .add_systems(
                Update,
                potion_input
                    .after(gd_game_core::inventory::InventorySet)
                    .before(potions),
            );
        app.add_systems(
            PreUpdate,
            release_mouse_on_focus_loss.after(anvil_app::input::InputSystems),
        );
        #[cfg(feature = "dev")]
        app.add_systems(
            Update,
            move_key_hook.before(gd_game_core::player_orders::PlayerInputSet),
        );
        app.add_systems(
            Update,
            (
                hot_slot_keys,
                // After `click_to_move`, which updates the world command gate it reads.
                cast_input
                    .in_set(CastInputStage::Cast)
                    .after(gd_game_core::player_orders::PlayerInputSet),
                channel_input,
            )
                .chain()
                .after(gd_game_core::inventory::InventorySet)
                // The cursor record is taken before the requests that read it.
                .after(gd_game_actors::hotbar::HotbarCursorSet)
                // Before the gd-game hotbar chain, which reads the `HotSlotKey`s and `CastRequest`s these write.
                .before(gd_game_actors::hotbar::HotbarSet)
                .before(cast_requests)
                .before(channels),
        )
        // A pending pet order takes the click first (`InGameUI::HandleMouseEvent`).
        .add_systems(
            Update,
            armed_click
                .in_set(CastInputStage::Armed)
                .after(gd_game_core::inventory::InventorySet)
                .after(gd_ui::state::pets::PetInputSet)
                .before(gd_game_core::player::PlayerSet),
        )
        // The cursor record before the press that may use it (armed_click,
        // gd-game's hot slot keys and evade read it after PlayerSet).
        .add_systems(
            Update,
            world_cursor
                .in_set(CastInputStage::Cursor)
                .after(gd_game_core::inventory::InventorySet)
                .before(armed_click),
        )
        .configure_sets(
            Update,
            gd_game_actors::hotbar::HotbarCursorSet.after(world_cursor),
        )
        .init_default::<DropDecals>()
        .init_default::<DecalTextureLoads>()
        .init_default::<MoveKeyHeld>()
        .add_systems(Update, (decals_step, ring_alpha).chain())
        // After every Update spawner of a projectile model and the flight step, before propagation and bounds:
        // a model draws where its projectile is this frame.
        .add_systems(
            PostUpdate,
            projectile_meshes
                .before(anvil_scene::transform::TransformSystems::Propagate)
                .before(anvil_scene::visibility::VisibilitySystems::CalculateBounds)
                .in_set(gd_render::model::ModelSpawnSet),
        );
    }
}

/// Releases every mouse button when a window loses focus: the engine synthesizes key releases on focus loss but no
/// mouse ones, so a held button would stay `pressed`.
fn release_mouse_on_focus_loss(
    mut focus: MessageReader<anvil_scene::window::WindowFocused>,
    mut buttons: ResMut<ButtonInput<MouseButton>>,
) {
    if focus.read().any(|f| !f.focused) {
        buttons.release_all();
    }
}

/// Potion keys (scan codes 19/18 = actions 30/29): R health, E energy; not while the UI, the riftgate map, a
/// conversation or the altar menu takes the keys, nor while the hot slots are disabled (`gd_ui::hud::HotSlotsGate`).
fn potion_input(
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<gd_ui_kit::keys::KeyBindings>,
    capture: Res<UiCapture>,
    (rift_map, altar, dialog, gate): (
        Res<gd_game::riftgates::RiftgateMap>,
        Res<gd_ui::state::ascendant::AltarMenu>,
        Res<gd_game::conversation::Conversation>,
        gd_ui::hud::HotSlotsGate,
    ),
    mut out: MessageWriter<UsePotion>,
) {
    if capture.0 || rift_map.open || dialog.view.is_some() || altar.open || gate.disabled() {
        return;
    }
    if bindings.just_pressed(gd_ui_kit::keys::DRINK_HEALTH, &keys) {
        out.write(UsePotion::Health);
    } else if bindings.just_pressed(gd_ui_kit::keys::DRINK_ENERGY, &keys) {
        out.write(UsePotion::Energy);
    }
}

/// What a cursor press may aim at: foes, targetable breakables and one's own pets
/// (`InGameUIActorCapture::CollectCandidates`).
type Pickable<'w, 's> = (
    Query<
        'w,
        's,
        (
            Entity,
            &'static GlobalTransform,
            &'static Combatant,
            Option<&'static gd_game_core::world::Breakable>,
            gd_game_actors::combat::SideData,
        ),
        (
            Without<Dead>,
            Without<Player>,
            Without<gd_game_actors::combat::Invincible>,
        ),
    >,
    Query<
        'w,
        's,
        (
            Entity,
            &'static GlobalTransform,
            &'static Combatant,
            &'static gd_game_actors::pets::Pet,
            gd_game_actors::combat::SideData,
        ),
        (Without<Dead>, Without<Player>, Without<MonsterAi>),
    >,
);

/// The character a cursor press aims at (a foe, a targetable breakable or one of `owner`'s pets) and its position.
/// The foe is the hover pick ([`gd_ui::state::hover::Hovered`]): one pick feeds the hover and every attack
/// (`InGameUI::HandleMouseEvent`). Else one's own pet: the hovered one, or the one under the ray.
fn under_cursor(
    hovered: &gd_ui::state::hover::Hovered,
    ray: Ray3d,
    (monsters, pets): &Pickable,
    owner: Entity,
) -> Option<(Entity, Vec3)> {
    use gd_ui::state::hover::Kind;
    let foe = hovered
        .entity
        .filter(|_| matches!(hovered.kind, Kind::Character | Kind::Breakable))
        .and_then(|e| monsters.get(e).ok())
        .filter(|m| gd_game_actors::combat::player_target(m.3, &m.4))
        .map(|m| (m.0, m.1.translation()));
    if foe.is_some() {
        return foe;
    }
    // One's own pets, unless a monster's convert made one a foe (then it is a foe above).
    let mine = || {
        pets.iter().filter(|p| {
            p.3.owner == owner && !gd_game_actors::combat::Side::Player.foe(side_ref_of(&p.4))
        })
    };
    let e = hovered
        .entity
        .filter(|e| mine().any(|p| p.0 == *e))
        .or_else(|| crate::combat::pick_monster(ray, mine().map(|p| (p.0, p.1, p.2))))?;
    pets.get(e).ok().map(|p| (e, p.1.translation()))
}

/// The world mouse handler's per-frame part: with the cursor over the world, a `WorldMouse` per left / right
/// press and one for the frame, and the cursor record (`gd_game_actors::hotbar::WorldCursor`): [`CursorOverWorld`] with
/// the character under the cursor, else the ground point (the record stays when the ray hits no ground).
/// Keyboard Only leaves the record to the controller targeting (`InGameUI::HandleMouseEvent`).
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
#[inline(never)]
pub fn world_cursor(
    mut clicked: MessageReader<anvil_app::input::MouseButtonInput>,
    buttons: Res<ButtonInput<MouseButton>>,
    window: Res<Window>,
    cams: Query<(&Camera, &GlobalTransform), With<gd_game_core::camera::GameCamera>>,
    mut ground: crate::player::GroundPick,
    (capture, over_slot): (Res<UiCapture>, Res<gd_ui::hotbar_pick::OverHotSlot>),
    players: Query<Entity, (With<Player>, Without<Dead>)>,
    pickable: Pickable,
    (mut out, mut mouse): (
        MessageWriter<CursorOverWorld>,
        MessageWriter<gd_game_actors::hotbar::WorldMouse>,
    ),
    options: Res<gd_game_core::options::GameOptions>,
    (hovered, label, controller, armed): (
        Res<gd_ui::state::hover::Hovered>,
        Res<gd_ui::state::loot::HoveredLabel>,
        Res<crate::controller_target::ControllerPick>,
        Res<ArmedSlot>,
    ),
) {
    if capture.0 || over_slot.0 {
        clicked.clear();
        return;
    }
    let held = buttons.any_pressed([MouseButton::Left, MouseButton::Right]);
    let on_object = label.0.is_some()
        || if options.int(Opt::MovementType) == 2 {
            matches!(
                controller.0,
                gd_game_actors::controller_target::Pick::Npc(_)
            )
        } else {
            hovered.entity.is_some()
                && matches!(
                    hovered.kind,
                    gd_ui::state::hover::Kind::Object | gd_ui::state::hover::Kind::Npc
                )
        };
    let presses = clicked
        .read()
        .filter(|e| {
            e.state == anvil_app::input::ButtonState::Pressed
                && matches!(e.button, MouseButton::Left | MouseButton::Right)
        })
        .map(|e| e.button);
    for b in presses {
        mouse.write(gd_game_actors::hotbar::WorldMouse {
            press: true,
            held: true,
            object: b == MouseButton::Left && armed.0.is_none() && on_object,
        });
    }
    mouse.write(gd_game_actors::hotbar::WorldMouse {
        press: false,
        held,
        object: false,
    });
    if options.int(Opt::MovementType) == 2 {
        return;
    }
    let Some(me) = players.single() else { return };
    let (win, Some((cam, cam_gt))) = (&*window, cams.single()) else {
        return;
    };
    let Some(ray) = win
        .cursor_position()
        .and_then(|c| cam.screen_projection(cam_gt).viewport_to_world(c).ok())
    else {
        return;
    };
    let rec = match under_cursor(&hovered, ray, &pickable, me) {
        Some((e, at)) => Some(CursorOverWorld {
            target: Some(e),
            point: at,
        }),
        None => ground.at(ray).map(|point| CursorOverWorld {
            target: None,
            point,
        }),
    };
    if let Some(rec) = rec {
        out.write(rec);
    }
}

/// With a hot slot armed (`gd_game_actors::hotbar::ArmedSlot`), the next world press, left or right, uses it at the
/// character under the cursor or the ground point ([`UseArmedSlot`], `InGameUI::HandleMouseEvent`); the press
/// is the armed slot's until the button is let go, except that the held Move key ([`MoveKeyHeld`], Classic
/// movement) walks meanwhile. PORT: the engine's one event without the walk is not kept.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
pub fn armed_click(
    buttons: Res<ButtonInput<MouseButton>>,
    window: Res<Window>,
    cams: Query<(&Camera, &GlobalTransform), With<gd_game_core::camera::GameCamera>>,
    mut ground: crate::player::GroundPick,
    mut capture: ResMut<UiCapture>,
    armed: Res<ArmedSlot>,
    players: Query<(Entity, &Transform, &Caster), (With<Player>, Without<Dead>)>,
    pickable: Pickable,
    mut out: MessageWriter<UseArmedSlot>,
    mut swallow: Local<bool>,
    (options, record, move_held, hovered): (
        Res<gd_game_core::options::GameOptions>,
        Res<gd_game_actors::hotbar::WorldCursor>,
        Res<MoveKeyHeld>,
        Res<gd_ui::state::hover::Hovered>,
    ),
) {
    let held = buttons.any_pressed([MouseButton::Left, MouseButton::Right]);
    if *swallow {
        match armed_hold(held, move_held.0 && options.int(Opt::MovementType) == 0) {
            ArmedHold::Capture => {
                capture.0 = true;
                return;
            }
            ArmedHold::Walk => return,
            ArmedHold::Done => *swallow = false,
        }
    }
    if capture.0
        || armed.0.is_none()
        || !buttons.any_just_pressed([MouseButton::Left, MouseButton::Right])
    {
        return;
    }
    let Some((me, tf, caster)) = players.single() else {
        return;
    };
    // An armed Move slot's request fails (`gd_game_actors::hotbar::MOVE_TO`) and `ActivateSuperSkill` does not take
    // the press, so it goes on as a press with the Move rule.
    let moving = armed
        .0
        .and_then(|s| caster.slots[s])
        .is_some_and(gd_game_actors::hotbar::is_move_to);
    let (win, Some((cam, cam_gt))) = (&*window, cams.single()) else {
        return;
    };
    let Some(ray) = win
        .cursor_position()
        .and_then(|c| cam.screen_projection(cam_gt).viewport_to_world(c).ok())
    else {
        return;
    };
    let (target, point) = match under_cursor(&hovered, ray, &pickable, me) {
        _ if options.int(Opt::MovementType) == 2 => {
            (record.target, record.point.unwrap_or(tf.translation))
        }
        Some((e, at)) => (Some(e), at),
        None => (None, ground.at(ray).unwrap_or(tf.translation)),
    };
    out.write(UseArmedSlot { target, point });
    if !moving {
        capture.0 = true;
        *swallow = true;
    }
}

#[derive(PartialEq, Eq)]
enum ArmedHold {
    Capture,
    Walk,
    Done,
}

fn armed_hold(held: bool, move_key: bool) -> ArmedHold {
    match (held, move_key) {
        (false, _) => ArmedHold::Done,
        (true, false) => ArmedHold::Capture,
        (true, true) => ArmedHold::Walk,
    }
}

/// The Move key (51, `tagMove`) or a hot slot key bound to the Move skill is held: the player walks to the cursor
/// (`InGameUI::HandleKeyEvent` sets `InGameUI.moveKeyHeld`). Every non-press mouse event is then a held Move
/// command, and in Classic movement `SelectPrimaryAction` skips every object and requests a plain move.
/// PORT: the held state is recomputed every frame (not while the UI takes the keys).
#[derive(Default)]
pub struct MoveKeyHeld(pub bool);
anvil_ecs::resources!(MoveKeyHeld);

/// `GD_MOVE_KEY=<secs>`: holds the Move key ([`MoveKeyHeld`]) for that many seconds of play; `GD_HOVER=x,y`
/// aims it.
#[cfg(feature = "dev")]
fn move_key_hook(
    hooks: Res<gd_game_core::hooks::Hooks>,
    time: Res<Time>,
    players: Query<(), With<Player>>,
    mut move_held: ResMut<MoveKeyHeld>,
    mut left: Local<Option<f32>>,
) {
    if players.is_empty() {
        return;
    }
    let t = left.get_or_insert(hooks.gameplay.move_key.unwrap_or(-1.0));
    if *t > 0.0 {
        *t -= time.delta_secs();
        move_held.0 = true;
    }
}

/// Hotbar keys 1–0 (of the row shown) become `gd_game_actors::hotbar::HotSlotKey` presses and releases; a release goes
/// to the slot its press used. Not while the UI has the input or `gd_ui::hud::HotSlotsGate` disables the slots.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn hot_slot_keys(
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<gd_ui_kit::keys::KeyBindings>,
    capture: Res<UiCapture>,
    rift_map: Res<gd_game::riftgates::RiftgateMap>,
    altar: Res<gd_ui::state::ascendant::AltarMenu>,
    dialog: Res<gd_game::conversation::Conversation>,
    mut pressed: Local<[Option<usize>; 10]>,
    mut out: MessageWriter<gd_game_actors::hotbar::HotSlotKey>,
    (mut move_held, casters, row, mut fresh, gate): (
        ResMut<MoveKeyHeld>,
        Query<&Caster, With<Player>>,
        Res<gd_ui::hud::HotbarRow>,
        gd_game_core::session::NewSession,
        gd_ui::hud::HotSlotsGate,
    ),
) {
    if fresh.begun() {
        *pressed = [None; 10];
    }
    for (i, p) in pressed.iter_mut().enumerate() {
        if let Some(slot) = *p
            && !bindings.pressed(gd_ui_kit::keys::HOT_SLOT_FIRST + i as u32, &keys)
        {
            *p = None;
            out.write(gd_game_actors::hotbar::HotSlotKey { slot, down: false });
        }
    }
    let blocked = capture.0 || rift_map.open || dialog.view.is_some() || altar.open;
    let held = !blocked
        && (bindings.pressed(gd_ui_kit::keys::MOVE, &keys)
            || casters.single().is_some_and(|c| {
                pressed
                    .iter()
                    .flatten()
                    .any(|&s| c.slots[s].is_some_and(gd_game_actors::hotbar::is_move_to))
            }));
    if move_held.0 != held {
        move_held.0 = held;
    }
    if blocked || gate.disabled() {
        return;
    }
    let row2 = row.0 == 1;
    for i in 0..10 {
        if bindings.just_pressed(gd_ui_kit::keys::HOT_SLOT_FIRST + i as u32, &keys) {
            let slot = if row2 { SLOT_ROW2 + i } else { i };
            if let Some(old) = pressed[i].replace(slot) {
                out.write(gd_game_actors::hotbar::HotSlotKey {
                    slot: old,
                    down: false,
                });
            }
            out.write(gd_game_actors::hotbar::HotSlotKey { slot, down: true });
        }
    }
}

/// The mouse buttons become [`CastRequest`]s at the character under the cursor, else the ground point. While a
/// slot is armed the mouse buttons are its ([`armed_click`]).
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // flat borrowed state and tuple queries
#[inline(never)]
pub fn cast_input(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    keys: ClickKeys,
    buttons: Res<ButtonInput<MouseButton>>,
    window: Res<Window>,
    cams: Query<(&Camera, &GlobalTransform), With<gd_game_core::camera::GameCamera>>,
    mut ground: crate::player::GroundPick,
    capture: Res<UiCapture>,
    players: Query<
        (Entity, &Transform, &Caster),
        (
            With<Player>,
            Without<Dead>,
            Without<gd_game_actors::movement::Stunned>,
        ),
    >,
    pickable: Pickable,
    rift_map: Res<gd_game::riftgates::RiftgateMap>,
    altar: Res<gd_ui::state::ascendant::AltarMenu>,
    dialog: Res<gd_game::conversation::Conversation>,
    armed: Res<ArmedSlot>,
    mut out: MessageWriter<CastRequest>,
    #[cfg(feature = "dev")] mut script: Local<
        Option<(anvil_platform::time::Instant, Vec<(f32, usize)>)>,
    >,
    (options, record, move_held, gate, hovered): (
        Res<gd_game_core::options::GameOptions>,
        Res<gd_game_actors::hotbar::WorldCursor>,
        Res<MoveKeyHeld>,
        Res<gd_game_actors::movement::MouseCommand>,
        Res<gd_ui::state::hover::Hovered>,
    ),
) {
    if capture.0 || rift_map.open || dialog.view.is_some() || altar.open {
        return;
    }
    // A held Move key owns the held buttons (only a press acts as one: [`MoveKeyHeld`]), in Classic movement.
    if move_held.0
        && options.int(Opt::MovementType) == 0
        && !buttons.any_just_pressed([MouseButton::Left, MouseButton::Right])
    {
        return;
    }
    let mut slot = None;
    let mouse = armed.0.is_none() && gate.open();
    if mouse && buttons.pressed(MouseButton::Right) {
        slot = Some(SLOT_RIGHT);
    }
    let force = mouse
        && (keys.stationary() || options.int(Opt::MovementType) > 0)
        && buttons.pressed(MouseButton::Left);
    if slot.is_none() && force {
        slot = Some(SLOT_LEFT);
    }
    let Some((me, tf, caster)) = players.single() else {
        return;
    };
    let tested = cfg!(feature = "dev") && slot.is_none();
    #[cfg(feature = "dev")]
    let slot = slot.or_else(|| test_cast(&mut script, &hooks));
    let Some(slot) = slot else {
        return;
    };
    // The Move skill on the right button only walks (`gd_game_actors::hotbar::move_slot_keeps_target`).
    if caster.slots[slot]
        .is_none_or(|s| slot == SLOT_RIGHT && gd_game_actors::hotbar::is_move_to(s))
    {
        return;
    }
    let (win, Some((cam, cam_gt))) = (&*window, cams.single()) else {
        return;
    };
    let cursor = win
        .cursor_position()
        .unwrap_or(Vec2::new(win.width() * 0.5, win.height() * 0.4));
    let Ok(ray) = cam.screen_projection(cam_gt).viewport_to_world(cursor) else {
        return;
    };
    let mut hit = under_cursor(&hovered, ray, &pickable, me).filter(|_| !keys.force_move());
    if tested {
        hit = pickable
            .0
            .iter()
            .filter(|m| m.3.is_none_or(|b| b.targetable))
            .map(|m| (m.0, m.1.translation()))
            .filter(|(_, at)| at.distance(tf.translation) < 20.0)
            .min_by(|a, b| {
                a.1.distance(tf.translation)
                    .total_cmp(&b.1.distance(tf.translation))
            })
            .or(hit);
    }
    let mut target = hit.map(|h| h.0);
    let mut point = match hit {
        Some((_, at)) => at,
        None => ground
            .at(ray)
            .unwrap_or(tf.translation + gd_game_core::character::facing(tf) * 5.0),
    };
    // The Move skill on the left button: only a breakable stays the target, with `breakingMoveTo`
    // (`gd_game_actors::hotbar::move_slot_keeps_target`).
    if !tested
        && slot == SLOT_LEFT
        && caster.slots[slot].is_some_and(gd_game_actors::hotbar::is_move_to)
        && !gd_game_actors::hotbar::move_slot_keeps(
            false,
            target.is_some_and(|t| matches!(pickable.0.get(t), Ok((_, _, _, Some(_), _)))),
            options.flag(Opt::BreakingMoveTo),
        )
    {
        target = None;
    }
    // Keyboard Only (`movementType` 2): the press uses the controller's cursor record
    // (`InGameUI::HandleMouseEvent` reads `GetMouseRepeatData` back).
    if !tested && options.int(Opt::MovementType) == 2 {
        target = record.target;
        point = record.point.unwrap_or(tf.translation);
    }
    #[cfg(feature = "dev")]
    if tested && let Some(Vec2 { x, y: z }) = hooks.gameplay.cast_at {
        target = None;
        point = Vec3::new(
            x,
            ground
                .nav
                .0
                .ground([x, tf.translation.y + 2.0, z])
                .unwrap_or(tf.translation.y),
            z,
        );
    }
    out.write(CastRequest {
        slot,
        target,
        point,
        force,
        scripted: tested,
    });
}

fn channel_input(
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<gd_ui_kit::keys::KeyBindings>,
    buttons: Res<ButtonInput<MouseButton>>,
    window: Res<Window>,
    cams: Query<(&Camera, &GlobalTransform), With<gd_game_core::camera::GameCamera>>,
    mut ground: crate::player::GroundPick,
    mut players: Query<&mut Channel, With<Player>>,
) {
    let Some(mut ch) = players.single_mut() else {
        return;
    };
    if ch.scripted {
        return;
    }
    ch.input_held = match ch.slot {
        SLOT_LEFT => buttons.pressed(MouseButton::Left),
        SLOT_RIGHT => buttons.pressed(MouseButton::Right),
        s => {
            let i = if s >= SLOT_ROW2 { s - SLOT_ROW2 } else { s };
            i < 10 && bindings.pressed(gd_ui_kit::keys::HOT_SLOT_FIRST + i as u32, &keys)
        }
    };
    let (win, Some((cam, cgt))) = (&*window, cams.single()) else {
        ch.input_aim = None;
        return;
    };
    ch.input_aim = win
        .cursor_position()
        .and_then(|c| cam.screen_projection(cgt).viewport_to_world(c).ok())
        .and_then(|ray| ground.at(ray));
}

/// Dresses a projectile's model (`ProjectileMesh`, its record's `glowTexture` replacing the mesh's glow) and keeps
/// it on its projectile; the model goes with it.
fn projectile_meshes(
    mut commands: Commands,
    mut models: Query<
        (
            Entity,
            &mut Transform,
            &ProjectileModelOf,
            Option<&ProjectileMesh>,
        ),
        Without<Projectile>,
    >,
    projectiles: Query<&Transform, With<Projectile>>,
    mut assets: gd_render::character::CharAssets,
) {
    for (e, mut tf, of, new) in &mut models {
        let Ok(p) = projectiles.get(of.0) else {
            commands.entity(e).try_despawn();
            continue;
        };
        tf.translation = p.translation;
        tf.rotation = p.rotation;
        let Some(m) = new else { continue };
        let model = match assets.model_ready_sym(m.0) {
            gd_render::model::Ready::Loading => continue,
            gd_render::model::Ready::Failed => {
                commands.entity(e).try_strip::<ProjectileMesh>();
                continue;
            }
            gd_render::model::Ready::Done(model) => model,
        };
        let glow = m.2;
        if let Some(glow) = glow {
            let data = *assets.data;
            if !assets.textures.ready(&data, glow) {
                continue;
            }
        }
        commands.entity(e).try_strip::<ProjectileMesh>();
        match glow {
            Some(glow) => {
                gd_render::model::spawn_model_with(
                    &mut commands,
                    e,
                    &assets.models,
                    &model,
                    |_, def| {
                        assets.mats.reglow(
                            &assets.data,
                            def,
                            glow,
                            &mut assets.textures,
                            &mut assets.images,
                        )
                    },
                );
            }
            None => assets.spawn_model(&mut commands, e, &model),
        }
        tf.scale = Vec3::splat(m.1);
    }
}

#[inline(never)]
fn decals_step(
    mut assets: gd_render::character::CharAssets,
    mut decal_mats: gd_render::decal::DecalMats,
    a: (
        Commands,
        Res<crate::collision::WorldCollision>,
        Res<gd_render::decal::DecalReceivers>,
        Query<(Entity, &PendingDecal, &Transform, Option<&DecalOwner>)>,
        Query<(Entity, &ColdDecal)>,
        ResMut<DecalTextureLoads>,
        Res<gd_game_core::options::GameOptions>,
        Local<
            anvil_platform::collections::HashMap<
                (usize, bool, bool),
                Option<gd_render::decal::DecalRecord>,
            >,
        >,
        MessageReader<gd_game_core::data::ModChanged>,
    ),
    b: (
        Commands,
        Res<gd_game_actors::nav::Nav>,
        Res<crate::collision::WorldCollision>,
        Query<(
            Entity,
            &DropDecal,
            &Transform,
            Option<&gd_render::decal::GrowIn>,
            Has<GroundTilt>,
        )>,
        Res<gd_game_core::options::GameOptions>,
        ResMut<DropDecals>,
        Local<anvil_platform::collections::IdMap<usize, Option<gd_render::decal::DecalRecord>>>,
        MessageReader<gd_game_core::data::ModChanged>,
        (
            Res<gd_game_core::levels::Levels>,
            Option<Res<gd_game_core::save::MapLayout>>,
            Query<()>,
        ),
    ),
    #[cfg(feature = "dev")] dev: (Res<gd_game_core::hooks::Hooks>,),
) {
    fx_decals(
        a.0,
        a.1,
        a.2,
        a.3,
        a.4,
        &mut assets,
        &mut decal_mats,
        a.5,
        a.6,
        a.7,
        a.8,
    );
    #[cfg(feature = "dev")]
    drop_decals(
        dev.0,
        b.0,
        b.1,
        b.2,
        b.3,
        b.4,
        b.5,
        &mut assets,
        &mut decal_mats,
        b.6,
        b.7,
        b.8,
    );
    #[cfg(not(feature = "dev"))]
    drop_decals(
        b.0,
        b.1,
        b.2,
        b.3,
        b.4,
        b.5,
        &mut assets,
        &mut decal_mats,
        b.6,
        b.7,
        b.8,
    );
}

/// Places effect decals on the terrain under the effect and, unless `terrainOnly`, the static meshes in its box.
/// `Decal::Load` / `UpdateSelf`: `life` (s, missing reads 0) ≤ 0 never removes the decal; an owned decal goes
/// with its effect. PORT: a one-shot effect's decal without a `life` gets 3 s (the engine keeps it forever).
/// PORT: a decal whose textures are not loaded yet waits ([`ColdDecal`]) and is placed on a later frame.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn fx_decals(
    mut commands: Commands,
    coll: Res<crate::collision::WorldCollision>,
    recv: Res<gd_render::decal::DecalReceivers>,
    new: Query<(Entity, &PendingDecal, &Transform, Option<&DecalOwner>)>,
    cold: Query<(Entity, &ColdDecal)>,
    assets: &mut gd_render::character::CharAssets,
    decal_mats: &mut gd_render::decal::DecalMats,
    mut loads: ResMut<DecalTextureLoads>,
    options: Res<gd_game_core::options::GameOptions>,
    mut records: Local<
        anvil_platform::collections::HashMap<
            (usize, bool, bool),
            Option<gd_render::decal::DecalRecord>,
        >,
    >,
    mut mod_changed: MessageReader<gd_game_core::data::ModChanged>,
) {
    if mod_changed.read().next().is_some() {
        records.clear();
    }
    let a = &mut *assets;
    loads.0.retain_mut(|(key, t)| match t.poll() {
        Some(img) => {
            a.textures.put(*key, img, &mut a.images);
            false
        }
        None => true,
    });
    for (e, d) in &cold {
        if !decal_textures_ready(&d.dec, assets, &mut loads) {
            continue;
        }
        commands.entity(e).try_despawn();
        place_fx_decal(
            &mut commands,
            &coll,
            &recv,
            assets,
            decal_mats,
            &d.dec,
            d.at,
            d.rot,
            d.owner,
        );
    }
    for (e, d, tf, owner) in &new {
        commands.entity(e).try_despawn();
        if !options.flag(Opt::DetailObjects) {
            continue;
        }
        let owner = owner.map(|o| o.0);
        let db = &assets.data.db;
        let Some(fx) = db.get(d.0) else {
            continue;
        };
        // A `Decal` record itself (a `Lightning2` strike decal); else `EffectEntity::Load`: `decalChance` %, one
        // of the `decal` list.
        let strike = fx.class == "Decal";
        let (rec, decal_rotate) = if strike {
            (fx, false)
        } else {
            let chance = fx.i32("decalChance").filter(|&c| c != 0).unwrap_or(100);
            let list = fx.strs("decal");
            if list.is_empty() || gd_game_core::rng::i32(0..=100) > chance {
                continue;
            }
            let Some(rec) = db.get(list[gd_game_core::rng::usize(..list.len())]) else {
                continue;
            };
            (rec, fx.i32("decalRotate").unwrap_or(0) != 0)
        };
        // Keyed by the interned record name's address and the adjustments below.
        let key = (rec.name.as_ptr() as usize, strike, owner.is_some());
        let pick = rec.name;
        let Some(dec) = &*records.entry(key).or_insert_with(|| {
            let mut dec = gd_render::decal::DecalRecord::from_record(rec)?;
            // `Lightning2::Generate` sets the strike decal's `Decal.minNormalAngle` to −π/2: every mesh face.
            if strike {
                dec.min_normal_y = (-core::f32::consts::FRAC_PI_2).sin();
            }
            if dec.timing.life_ms <= 0 && owner.is_none() {
                dec.timing.life_ms = 3000;
            }
            Some(dec)
        }) else {
            continue;
        };
        let rot = if decal_rotate {
            Quat::from_rotation_y(gd_game_core::rng::f32() * core::f32::consts::TAU)
        } else {
            tf.rotation
        };
        let c = tf.translation;
        debug!(
            "fx decal ",
            pick,
            " at ",
            c.x,
            ",",
            c.y,
            ",",
            c.z,
            " (terrain ",
            coll.terrain_ground(c).unwrap_or(f32::NAN),
            ")"
        );
        if !decal_textures_ready(dec, assets, &mut loads) {
            commands.spawn(ColdDecal {
                dec: dec.clone(),
                at: c,
                rot,
                owner,
            });
            continue;
        }
        place_fx_decal(
            &mut commands,
            &coll,
            &recv,
            assets,
            decal_mats,
            dec,
            c,
            rot,
            owner,
        );
    }
}

struct ColdDecal {
    dec: gd_render::decal::DecalRecord,
    at: Vec3,
    rot: Quat,
    owner: Option<Entity>,
}
anvil_ecs::components!(ColdDecal);

#[derive(Default)]
struct DecalTextureLoads(Vec<(Sym, anvil_tasks::Job<Option<(Image, u8)>>)>);
anvil_ecs::resources!(DecalTextureLoads);

/// Whether the textures `decal::spawn` takes for `dec` (texture, bump, glow; UNORM) are loaded (or failed); the
/// ones that are not start decoding in the background.
fn decal_textures_ready(
    dec: &gd_render::decal::DecalRecord,
    assets: &mut gd_render::character::CharAssets,
    loads: &mut DecalTextureLoads,
) -> bool {
    let mut ready = true;
    for t in core::iter::once(dec.texture)
        .chain(dec.bump)
        .chain(dec.glow)
    {
        let key = t;
        if assets.textures.cached(key) {
            continue;
        }
        ready = false;
        if loads.0.iter().any(|(k, _)| *k == key) {
            continue;
        }
        let data = *assets.data;
        let task = anvil_tasks::Job::spawn(move || {
            let name = key.as_str();
            gd_render::textures::decode(&data, name)
                .inspect_err(|e| warn!("texture ", name, ": ", e))
                .ok()
        });
        loads.0.push((key, task));
    }
    ready
}

/// Places the effect decal `dec` at `c` with local Z `rot * Z` ([`ground_patch`]), fading with `owner`.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn place_fx_decal(
    commands: &mut Commands,
    coll: &crate::collision::WorldCollision,
    recv: &gd_render::decal::DecalReceivers,
    assets: &mut gd_render::character::CharAssets,
    decal_mats: &mut gd_render::decal::DecalMats,
    dec: &gd_render::decal::DecalRecord,
    c: Vec3,
    rot: Quat,
    owner: Option<Entity>,
) {
    let Some(mesh) = ground_patch(coll, recv, dec, c, rot, true) else {
        return;
    };
    let mesh = assets.meshes.add(mesh);
    let a = assets;
    gd_render::decal::spawn(
        commands,
        dec,
        mesh,
        &a.data,
        &mut a.textures,
        &mut a.images,
        decal_mats,
        Some(owner),
    );
}

/// The decal mesh of `dec` centred at `c` with local Z `rot * Z`: the terrain under it and (unless
/// `terrainOnly`) the static meshes in its box (`dynamic`: the 0.7 box of a `Decal.dynamic` decal).
fn ground_patch(
    coll: &crate::collision::WorldCollision,
    recv: &gd_render::decal::DecalReceivers,
    dec: &gd_render::decal::DecalRecord,
    c: Vec3,
    rot: Quat,
    dynamic: bool,
) -> Option<Mesh> {
    let (w, h) = (dec.width, dec.height);
    let ext = gd_render::decal::extent(w, h, dynamic);
    let mut patch = gd_render::decal::DecalPatch::default();
    if let Some((origin, tw, th, heights)) = coll.terrain_at(c) {
        let height = |x: i32, z: i32| {
            (x >= 0 && z >= 0 && (x as u32) < tw && (z as u32) < th)
                .then(|| heights[(z as u32 * tw + x as u32) as usize])
        };
        patch.gather_terrain(origin, height, c, ext);
    }
    if !dec.terrain_only {
        recv.gather(&mut patch, c, ext, dec, dynamic);
    }
    patch.build(c, rot * Vec3::Z, w, h)
}

/// The placed particle decals, oldest first (layers, the record's opacity), whether a decal came in since the
/// ring's alphas were set, and the shared quad mesh per decal size (`f32::to_bits` of width, height).
#[derive(Default)]
pub(crate) struct DropDecals(
    anvil_platform::collections::Deque<(Vec<Entity>, f32)>,
    bool,
    anvil_platform::collections::HashMap<(u32, u32), Handle<Mesh>>,
);
anvil_ecs::resources!(DropDecals);

/// `World::PlaceDecalOnGround` → `PutOnFloor` → `World::PlaceDecal` (only with `detailObjects`) →
/// `DecalSet::AddDecal`: 256 decals in a ring (the next one replaces the oldest), no life. The decal is a flat
/// quad at the floor point (`DecalSet::RenderPass`), not projected onto the ground; each decal's alpha is its
/// rank in the ring ([`ring_alpha`]), and a body's contact decal grows in. Particles' decals tilt to the
/// terrain normal ([`GroundTilt`]), a body's contact decal to the contact normal. PORT: one ring for the whole
/// world instead of one per region; `Emitter::UpdateParticles` also drops the decal where
/// `Terrain::IsPointVisible` fails (not ported).
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn drop_decals(
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
    mut commands: Commands,
    nav: Res<gd_game_actors::nav::Nav>,
    coll: Res<crate::collision::WorldCollision>,
    new: Query<(
        Entity,
        &DropDecal,
        &Transform,
        Option<&gd_render::decal::GrowIn>,
        Has<GroundTilt>,
    )>,
    options: Res<gd_game_core::options::GameOptions>,
    mut placed: ResMut<DropDecals>,
    assets: &mut gd_render::character::CharAssets,
    decal_mats: &mut gd_render::decal::DecalMats,
    mut records: Local<
        anvil_platform::collections::IdMap<usize, Option<gd_render::decal::DecalRecord>>,
    >,
    mut mod_changed: MessageReader<gd_game_core::data::ModChanged>,
    (levels, layout, live): (
        Res<gd_game_core::levels::Levels>,
        Option<Res<gd_game_core::save::MapLayout>>,
        Query<()>,
    ),
) {
    const RING: usize = 256;
    if mod_changed.read().next().is_some() {
        records.clear();
    }
    if !new.is_empty() {
        placed.0.retain(|d| d.0.iter().any(|e| live.contains(*e)));
    }
    for (e, d, tf, grow, tilt) in &new {
        commands.entity(e).try_despawn();
        if !options.flag(Opt::DetailObjects) {
            continue;
        }
        #[cfg(feature = "dev")]
        if hooks.render.no_decals {
            continue;
        }
        let Some(rec) = assets.data.db.get_sym(d.0) else {
            continue;
        };
        let Some(dec) = &*records
            .entry(rec.name.as_ptr() as usize)
            .or_insert_with(|| gd_render::decal::DecalRecord::from_record(rec))
        else {
            continue;
        };
        let mut c = tf.translation;
        let floor = nav
            .0
            .ground((c + Vec3::Y).to_array())
            .into_iter()
            .chain(coll.terrain_ground(c))
            .fold(None::<f32>, |a, y| {
                Some(a.map_or(y, |a| {
                    if (y - c.y).abs() < (a - c.y).abs() {
                        y
                    } else {
                        a
                    }
                }))
            });
        let Some(y) = floor else { continue };
        c.y = y;
        let mesh = placed
            .2
            .entry((dec.width.to_bits(), dec.height.to_bits()))
            .or_insert_with(|| {
                assets.meshes.add(gd_render::decal::quad(
                    Vec3::ZERO,
                    Quat::IDENTITY,
                    dec.width,
                    dec.height,
                    0.01,
                ))
            })
            .clone();
        let rot = if tilt {
            Quat::from_rotation_arc(Vec3::Y, coll.terrain_normal(c).unwrap_or(Vec3::Y))
                * tf.rotation
        } else {
            tf.rotation
        };
        let at = Transform::from_translation(c)
            .with_rotation(rot)
            .with_scale(Vec3::splat(grow.map_or(1.0, |g| g.0)));
        let a = &mut *assets;
        let layers = gd_render::decal::spawn(
            &mut commands,
            dec,
            mesh,
            &a.data,
            &mut a.textures,
            &mut a.images,
            decal_mats,
            None,
        );
        let level = layout.as_ref().and_then(|m| levels.level_at(&m.0, c));
        for l in &layers {
            let mut ec = commands.entity(*l);
            ec.insert(at);
            if let Some(g) = grow {
                ec.insert(*g);
            }
            if let Some(level) = level {
                ec.insert(gd_game::monsters::LevelProp(level));
            }
        }
        debug!(
            "particle decal ",
            d.0,
            " at ",
            c,
            " (",
            dec.width,
            " x ",
            dec.height,
            ", grow ",
            grow.is_some(),
            ")"
        );
        placed.0.push_back((layers, dec.timing.opacity(0)));
        placed.1 = true;
        while placed.0.len() > RING {
            for l in placed.0.pop_front().map(|d| d.0).unwrap_or_default() {
                if let Ok(mut ec) = commands.get_entity(l) {
                    ec.despawn();
                }
            }
        }
    }
}

/// `DecalSet::Update`'s per-decal alpha after decals came in × the record's opacity, into the layers'
/// `MeshTag`s (the materials are shared).
fn ring_alpha(mut placed: ResMut<DropDecals>, mut tags: Query<&mut anvil_scene::mesh::MeshTag>) {
    if !placed.1 {
        return;
    }
    placed.1 = false;
    let n = placed.0.len();
    for (k, (decal, o)) in placed.0.iter().enumerate() {
        let tag = gd_render::decal::alpha_tag(o * gd_render::decal::ring_alpha(n, k));
        for e in decal {
            if let Ok(mut t) = tags.get_mut(*e) {
                t.set_if_neq(tag);
            }
        }
    }
}
