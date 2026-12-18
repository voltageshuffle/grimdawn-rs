//! Player control: hold the left mouse button to move to the point under the
//! cursor along a nav path. The body is assembled by `gd_render::character` from the
//! loaded save's equipment (or the record's starting gear for a new
//! character); movement speed comes from the run animation's root motion, as
//! in the engine.
//! The camera distance (the mouse-wheel zoom) comes back from the loaded character's `player.gdc` (block 14,
//! `UiSettings::camera_distance`, written by `gd_game::save`), clamped to the camera's range, when the player spawns.
use crate::prelude::*;
use gd_formats::options::Opt;
use gd_game_actors::nav::Nav;
use gd_game_core::camera::CameraFocus;
use gd_game_core::player_orders::PlayerOrder;
use gd_game_core::session::{LoadedCharacter, PlayerStart};
use gd_game_core::{
    combat::{Combatant, Dead},
    rules::CombatRules,
};
use gd_render::character::{self, CharAssets};

pub use gd_game_actors::movement::MovePath;
pub use gd_game_core::player::{Player, PlayerSet};

pub struct PlayerPlugin;

impl Plugin for PlayerPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<gd_game_actors::movement::MouseCommand>()
            .init_default::<GroundMemo>()
            .add_systems(
                Update,
                (
                    spawn_player,
                    move_input.in_set(gd_game_core::player_orders::PlayerInputSet),
                )
                    .chain()
                    .in_set(PlayerSet)
                    .before(gd_game_actors::movement::MovementStage::Follow),
            );
        #[cfg(feature = "dev")]
        app.add_systems(
            Update,
            walk_to_nearby
                .after(gd_game::player_orders::apply_orders)
                .after(spawn_player)
                .in_set(PlayerSet)
                .before(gd_game_actors::movement::MovementStage::Follow),
        );
    }
}

#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn spawn_player(
    mut profiles: ResMut<gd_game_core::combat::Profiles>,
    #[cfg(feature = "dev")] (hooks, mut scratch): (
        Res<gd_game_core::hooks::Hooks>,
        Local<gd_sim::nav::PathScratch>,
    ),
    mut commands: Commands,
    existing: Query<(), With<Player>>,
    start: Option<Res<PlayerStart>>,
    loaded: Option<Res<LoadedCharacter>>,
    nav: Res<Nav>,
    rules: Option<Res<CombatRules>>,
    mut cams: Query<&mut gd_game_core::camera::GameCamera>,
    mut assets: CharAssets,
    choice: Res<gd_game_core::session::Choice>,
    save_dir: Res<gd_game_core::session::SaveDir>,
) {
    if !existing.is_empty() {
        return;
    }
    let Some(rules) = rules else { return };
    let Some(sp) = start.map(|s| s.0) else { return };
    for mut c in &mut cams {
        c.target = sp;
    }
    let Some(y) = nav.0.nearest(sp.to_array(), 8.0).map(|c| nav.0.pos(c)[1]) else {
        return;
    };
    let gdc = loaded.as_ref().map(|ch| &ch.0);
    let Some(spawn) = gd_game_actors::player::spawn_data(
        &mut profiles,
        &assets.data,
        &rules.0,
        gdc,
        choice.female,
        |skills| {
            crate::consumables::apply_account_unlocks(&choice, &save_dir, assets.data.db, skills);
            #[cfg(feature = "dev")]
            crate::consumables::potion_select_hook(assets.data.db, skills, &hooks);
            #[cfg(feature = "dev")]
            for (rec, lv) in &hooks.gameplay.learn {
                let rec = gd_formats::sym::Sym::new(rec);
                skills.skills.retain(|(n, _)| *n != rec);
                skills.skills.push((rec, *lv));
            }
            #[cfg(feature = "dev")]
            skills.touched();
        },
    ) else {
        error!("could not build the player's combat profile");
        return;
    };
    let gd_game_core::player::SpawnData {
        female,
        equipment,
        bundle: player,
    } = spawn;
    let profile = &profiles[player.1.profile];
    #[cfg(feature = "dev")]
    let path = {
        let mut path = MovePath::default();
        if let Some(&Vec2 { x, y: z }) = hooks.gameplay.walk_to.first()
            && let Some(p) = nav
                .0
                .find_path(&mut scratch, [sp.x, y, sp.z], [x, y, z], 500_000)
        {
            path.points = p.into_iter().skip(1).map(Vec3::from).collect();
        }
        path
    };
    #[cfg(not(feature = "dev"))]
    let path = MovePath::default();
    let tf = Transform::from_xyz(sp.x, y, sp.z);
    let Some(root) = character::spawn_player(&mut commands, &mut assets, tf, female, &equipment)
    else {
        error!("could not assemble the player character");
        return;
    };
    info!(
        "player spawned at ",
        sp.x,
        ",",
        sp.z,
        " (ground ",
        y,
        "), ",
        equipment.len(),
        " equipped items; life ",
        profile.sheet.life,
        " OA ",
        profile.sheet.offensive_ability,
        " DA ",
        profile.sheet.defensive_ability,
        " damage ",
        profile.physical.0,
        "-",
        profile.physical.1
    );
    commands.entity(root).insert((player, CameraFocus, path));
    if let Some(d) = gdc.map(|g| g.ui.camera_distance).filter(|d| d.is_finite()) {
        for mut c in &mut cams {
            c.distance = d.clamp(c.distance_min, c.distance_max);
            c.zoom = None;
        }
    }
}

/// `GD_WALK_TO` (`gd_game_core::hooks`): the route's next point is walked to as soon as the player stands idle
/// within 60 m of it; a point within 3 m is passed. The route's last point is walked to once (e.g. teleported into
/// the Shattered Realm's treasure room, whose reward trigger is ~25 m from the portal's exit), the ones before it
/// every second until reached (a monster in the way stops a walk). Not while a teleport runs: the player is frozen
/// for the whole activity (`Character::IsTeleporting`) and `gd_game::doors::run_teleport` clears the path, so a walk
/// issued then would count as walked without happening.
#[cfg(feature = "dev")]
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn walk_to_nearby(
    hooks: Res<gd_game_core::hooks::Hooks>,
    mut fresh: gd_game_core::session::NewSession,
    mut scratch: Local<gd_sim::nav::PathScratch>,
    time: Res<Time>,
    // The route's next point, and the time of the last try (a point within 60 m can be in another, unconnected
    // area).
    mut state: Local<(usize, f32)>,
    nav: Res<Nav>,
    teleport: Res<gd_game_actors::teleport::TeleportActivity>,
    mut players: Query<(&Transform, &mut MovePath), With<Player>>,
) {
    if fresh.begun() {
        *state = (0, f32::MIN);
    }
    let Some(&Vec2 { x, y: z }) = hooks.gameplay.walk_to.get(state.0) else {
        return;
    };
    if teleport.active() {
        return;
    }
    let Some((tf, mut path)) = players.single_mut() else {
        return;
    };
    let p = tf.translation;
    let d = Vec2::new(p.x - x, p.z - z).length();
    if d < 3.0 {
        state.0 += 1;
        return;
    }
    let now = time.elapsed_secs();
    if now - state.1 < 1.0 || !path.points.is_empty() || d >= 60.0 {
        return;
    }
    state.1 = now;
    if let Some(found) = nav
        .0
        .find_path(&mut scratch, p.to_array(), [x, p.y, z], 100_000)
    {
        info!(
            "player: GD_WALK_TO walk to ",
            x, ",", z, " from ", p.x, ",", p.y, ",", p.z
        );
        if state.0 + 1 == hooks.gameplay.walk_to.len() {
            state.0 += 1;
        }
        path.points = found.into_iter().skip(1).map(Vec3::from).collect();
    }
}

/// The ground point under the cursor (`InGameUI::PickGroundUnderCursor`): the first terrain or physics-mesh face
/// not marked Unwalkable the cursor ray meets ([`gd_game_actors::collision::WorldCollision::ray_hit`]); hit boxes and
/// Unwalkable faces (a wall, a fence) let the ray through to what lies behind. A move there goes to the nav cell
/// nearest it (`gd_game_actors::movement::move_request`). PORT: a ray that meets nothing takes the first point where it
/// passes below the walkable ground.
fn pick_ground(
    ray: Ray3d,
    coll: &gd_game_actors::collision::WorldCollision,
    nav: &gd_sim::nav::NavWorld,
) -> Option<Vec3> {
    coll.ray_hit(ray.origin, *ray.direction, 400.0)
        .or_else(|| below_nav(ray, nav))
}

/// The last [`pick_ground`]: its frame and ray, and the point. The frame is part of the key: the world under an
/// unmoved cursor changes as levels stream in.
#[derive(Default)]
pub struct GroundMemo {
    key: Option<(u32, Ray3d)>,
    point: Option<Vec3>,
}
anvil_ecs::resources!(GroundMemo);

anvil_ecs::system_param! {
/// The ground point under the cursor for the systems that act on it (the cursor record, the held move, the
/// casts, a channel's aim, a pet order): the cursor and the camera stay put through `Update`, so the first of them
/// to ask in a frame picks and the others get its point.
pub struct GroundPick<'w> {
    memo: ResMut<'w, GroundMemo>,
    frame: Res<'w, anvil_app::frame::FrameCount>,
    coll: Res<'w, gd_game_actors::collision::WorldCollision>,
    pub nav: Res<'w, Nav>,
}
}

impl GroundPick<'_> {
    pub fn at(&mut self, ray: Ray3d) -> Option<Vec3> {
        let key = Some((self.frame.0, ray));
        if self.memo.key != key {
            let point = pick_ground(ray, &self.coll, &self.nav.0);
            *self.memo = GroundMemo { key, point };
        }
        self.memo.point
    }
}

fn below_nav(ray: Ray3d, nav: &gd_sim::nav::NavWorld) -> Option<Vec3> {
    let mut prev = ray.origin;
    let mut t = 0.0;
    while t < 400.0 {
        t += 0.25;
        let p = ray.get_point(t);
        if let Some(g) = nav.ground(p.to_array())
            && p.y <= g
        {
            let (mut a, mut b) = (prev, p);
            for _ in 0..8 {
                let m = (a + b) * 0.5;
                if nav.ground(m.to_array()).is_some_and(|g| m.y <= g) {
                    b = m;
                } else {
                    a = m;
                }
            }
            return Some(b);
        }
        prev = p;
    }
    None
}

#[inline(never)]
fn move_input(
    mut orders: MessageWriter<PlayerOrder>,
    a: (
        Res<ButtonInput<MouseButton>>,
        Res<Window>,
        Query<(&Camera, &GlobalTransform), With<gd_game_core::camera::GameCamera>>,
        Res<Time>,
        GroundPick,
        Query<
            (
                &MovePath,
                &Combatant,
                Option<&gd_game_core::casting::Caster>,
            ),
            (With<Player>, Without<Dead>),
        >,
        Query<
            (
                Entity,
                &GlobalTransform,
                &Combatant,
                Option<&gd_game_core::world::Breakable>,
                gd_game_actors::combat::SideData,
            ),
            (
                Without<Player>,
                Without<Dead>,
                Without<gd_game_actors::combat::Invincible>,
            ),
        >,
        Query<
            (Entity, &GlobalTransform),
            (
                With<crate::loot::GroundItem>,
                Without<crate::loot::Unpickable>,
            ),
        >,
        Res<gd_ui::state::inventory::UiCapture>,
        gd_ui::state::casting::ClickKeys,
        Res<gd_game_core::options::GameOptions>,
        Res<gd_ui::state::loot::HoveredLabel>,
        (
            Res<crate::casting::MoveKeyHeld>,
            Res<gd_game_actors::hotbar::ArmedSlot>,
        ),
        (
            Res<gd_ui::state::hover::Hovered>,
            Query<&GlobalTransform>,
            ResMut<gd_game_actors::movement::MouseCommand>,
        ),
    ),
    b: (
        Res<gd_game_core::options::GameOptions>,
        Res<gd_ui_kit::keys::KeyBindings>,
        Res<ButtonInput<KeyCode>>,
        Res<ButtonInput<MouseButton>>,
        Res<gd_ui::state::inventory::UiCapture>,
        Query<&Transform, (With<gd_game_core::camera::GameCamera>, Without<Player>)>,
        Query<
            (
                &Transform,
                &gd_game_core::character::Character,
                &gd_game_core::player::ControllerDirection,
                Has<gd_game_core::casting::Channel>,
            ),
            (With<Player>, Without<Dead>),
        >,
    ),
) {
    click_to_move(
        a.0,
        a.1,
        a.2,
        a.3,
        a.4,
        a.5,
        &mut orders,
        a.6,
        a.7,
        a.8,
        a.9,
        a.10,
        a.11,
        a.12,
        a.13,
    );
    wasd_move(b.0, b.1, b.2, b.3, b.4, b.5, b.6, &mut orders);
}

/// Hold the left button: walk to the cursor, attack the foe / breakable clicked, pick up the label clicked. With the
/// Move skill on a mouse button's slot (`gd_game_actors::hotbar::move_slot_keeps_target`) that button only walks (a right
/// one too), to the object under the cursor or the ground point, and a left press keeps a breakable as its target
/// (the weapon attack breaks it) only with `breakingMoveTo`. A press with an armed Move slot follows the same rule,
/// and while the Move key is held (`crate::casting::MoveKeyHeld`, Classic movement) the player walks to the cursor.
/// A left press on an object the player interacts with (NPC, fixed item, item label) sends one
/// [`PlayerOrder::Interact`] (the object's entity), never a walk to the ground behind it, and the held button then
/// issues nothing more ([`gd_game_actors::movement::MouseCommand`]); gd-game routes it by component and walks beside it.
/// Every ground move follows [`gd_game_actors::movement::request_move`]. What the click means is sent as
/// [`PlayerOrder`]s, which `gd_game::player_orders` applies.
/// The foe / breakable clicked is the hover pick ([`gd_ui::state::hover::Hovered`], `combat::pick_enemy` — one pick
/// feeds the hover and the attack). A press attacks it once ([`gd_game_core::player_orders::PrimaryUse`]); while the
/// button is held, every repeat takes that pick again and re-issues the attack (`InGameUI::HandleMouseEvent`: the
/// pick runs on every mouse event while held; its wider held frustum is the stickiness), so the attacks chain, and a
/// skill key pressed meanwhile goes between two of them: a different pick switches the attack, and a target's death
/// re-acquires the cursor pick instead of falling through to a ground move.
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn click_to_move(
    buttons: Res<ButtonInput<MouseButton>>,
    window: Res<Window>,
    cams: Query<(&Camera, &GlobalTransform), With<gd_game_core::camera::GameCamera>>,
    time: Res<Time>,
    mut ground: GroundPick,
    players: Query<
        (
            &MovePath,
            &Combatant,
            Option<&gd_game_core::casting::Caster>,
        ),
        (With<Player>, Without<Dead>),
    >,
    orders: &mut MessageWriter<PlayerOrder>,
    monsters: Query<
        (
            Entity,
            &GlobalTransform,
            &Combatant,
            Option<&gd_game_core::world::Breakable>,
            gd_game_actors::combat::SideData,
        ),
        (
            Without<Player>,
            Without<Dead>,
            Without<gd_game_actors::combat::Invincible>,
        ),
    >,
    items: Query<
        (Entity, &GlobalTransform),
        (
            With<crate::loot::GroundItem>,
            Without<crate::loot::Unpickable>,
        ),
    >,
    capture: Res<gd_ui::state::inventory::UiCapture>,
    keys: gd_ui::state::casting::ClickKeys,
    options: Res<gd_game_core::options::GameOptions>,
    hovered_label: Res<gd_ui::state::loot::HoveredLabel>,
    (move_held, armed): (
        Res<crate::casting::MoveKeyHeld>,
        Res<gd_game_actors::hotbar::ArmedSlot>,
    ),
    (hovered, objects, mut gate): (
        Res<gd_ui::state::hover::Hovered>,
        Query<&GlobalTransform>,
        ResMut<gd_game_actors::movement::MouseCommand>,
    ),
) {
    use gd_game_actors::hotbar::{is_move_to, move_slot_keeps};
    // The frame's mouse event opens or closes the world command gate (`gd_game_actors::movement::MouseCommand`,
    // `InGameUI::HandleMouseEvent`), for this system and the world clicks after it (`casting::cast_input`): a press
    // the UI took (`UiCapture`) leaves the held buttons without commands until they are released, also once the
    // cursor leaves the window or the window closed.
    let pressed_now = buttons.any_just_pressed([MouseButton::Left, MouseButton::Right]);
    gate.event(
        buttons.any_pressed([MouseButton::Left, MouseButton::Right]),
        pressed_now,
        capture.0,
    );
    if capture.0 {
        return;
    }
    if keys.stationary() {
        return;
    }
    // Force Move held: the press skips the pick of whatever is under the cursor and walks to the ground point
    // (`casting::ClickKeys`, `InGameUI::HandleMouseEvent`).
    let force = keys.force_move();
    let Some((path, cb, caster)) = players.single() else {
        return;
    };
    let move_slot = |slot: usize| caster.is_some_and(|c| c.slots[slot].is_some_and(is_move_to));
    let armed_move = armed.0.is_some_and(move_slot);
    let right = !buttons.pressed(MouseButton::Left)
        && buttons.pressed(MouseButton::Right)
        && (move_slot(gd_game_core::casting::SLOT_RIGHT)
            || (armed_move && buttons.just_pressed(MouseButton::Right)));
    let (button, moving) = if right {
        (MouseButton::Right, true)
    } else {
        (
            MouseButton::Left,
            move_slot(gd_game_core::casting::SLOT_LEFT)
                || (armed_move && buttons.just_pressed(MouseButton::Left)),
        )
    };
    // The held button's repeat timer runs (applied as `PlayerOrder::Elapse`; read here as it will be).
    let dt = time.delta_secs();
    orders.write(PlayerOrder::Elapse(dt));
    let repath = path.repath - dt;
    let move_key = move_held.0 && !pressed_now && options.int(Opt::MovementType) == 0;
    // The object a left press interacts with (`SelectPrimaryAction`): an NPC, a fixed item or an item's label. The
    // press is the whole command, so no ground move replaces the walk; a right press with Move is a plain walk to it.
    let interactable = hovered
        .entity
        .filter(|_| !force)
        .filter(|_| {
            matches!(
                hovered.kind,
                gd_ui::state::hover::Kind::Npc | gd_ui::state::hover::Kind::Object
            )
        })
        .and_then(|e| objects.get(e).ok().map(|gt| (e, gt.translation())));
    let label = hovered_label.0.filter(|e| !force && items.contains(*e));
    let pressed = buttons.just_pressed(button);
    let interaction = pressed && !right && (label.is_some() || interactable.is_some());
    if interaction {
        gate.interaction();
    }
    if !move_key && !interaction && (!buttons.pressed(button) || !gate.open()) {
        return;
    }
    if !move_key && repath > 0.0 && !pressed {
        return;
    }
    if move_key && repath > 0.0 {
        return;
    }
    let (win, Some((cam, cam_tf))) = (&*window, cams.single()) else {
        return;
    };
    let Some(cursor) = win.cursor_position() else {
        return;
    };
    let Ok(ray) = cam.screen_projection(cam_tf).viewport_to_world(cursor) else {
        return;
    };
    if move_key {
        orders.write(PlayerOrder::Clear);
    }
    let moving = moving || move_key;
    // The enemy the hover pick chose (`hover::pick` → `combat::pick_enemy`): a character / targetable
    // breakable the player's side may attack (`gd_game_actors::combat::player_target`). Force Move skips it (the
    // press acts on the ground point). Else the attack's own cursor pick (`InGameUIActorCapture::
    // PickObjectUnderCursor`, validated by `GameEngine::IsAttackableClass`): a breakable under the ray even
    // without `targetable` — plain furniture is smashed though it is never hovered, named or outlined.
    let hovered_enemy = || {
        let hover = hovered.entity.filter(|_| !force);
        hover
            .filter(|_| {
                matches!(
                    hovered.kind,
                    gd_ui::state::hover::Kind::Character | gd_ui::state::hover::Kind::Breakable
                )
            })
            .filter(|e| {
                monsters
                    .get(*e)
                    .ok()
                    .is_some_and(|m| gd_game_actors::combat::player_target(m.3, &m.4))
            })
            .or_else(|| {
                // Nothing hovered and no Force Move: the breakable pick. A hovered ally / decoration stays a
                // walk, and Force Move walks wherever it is held.
                (!force && hover.is_none()).then(|| {
                    gd_game_actors::combat::pick_monster(
                        ray,
                        monsters
                            .iter()
                            .filter(|m| m.3.is_some())
                            .map(|m| (m.0, m.1, m.2)),
                    )
                })?
            })
    };
    let mut walk_to = None;
    if interaction && label.is_none() {
        // The walk to the object (`MoveToNpc` / `MoveToFixedItem`): one interact order, routed by component in
        // gd-game (`player_orders`), which walks beside it and uses it once in reach.
        if let Some((e, _)) = interactable {
            orders.write(PlayerOrder::Interact(e));
        }
        return;
    }
    if pressed {
        // Clicking an item's label walks over and picks it up (the interact order routes to `loot::pick_up`);
        // a right press with Move drops the object. The pick mode (`crate::loot::PickMode`,
        // `InGameUI::GetPickFilterMode`, with `lockItemPickup`): `items`.
        if !right && let Some(item) = label {
            orders.write(PlayerOrder::Interact(item));
            return;
        }
        orders.write(PlayerOrder::Clear);
        let mut target = hovered_enemy();
        if right && target.is_none() {
            walk_to = interactable.map(|o| o.1);
        }
        if moving && let Some(e) = target {
            // SAFETY: `hovered_enemy` picks from `monsters`.
            let (_, gt, _, breakable, _) = unsafe { monsters.get(e).unwrap_unchecked() };
            if !move_slot_keeps(
                right,
                breakable.is_some(),
                options.flag(Opt::BreakingMoveTo),
            ) {
                target = None;
                walk_to = Some(gt.translation());
            }
        }
        if let Some(e) = target {
            orders.write(PlayerOrder::Attack(e));
            return;
        }
    } else if !move_key {
        let mut target = hovered_enemy();
        if moving && let Some(e) = target {
            // SAFETY: `hovered_enemy` picks from `monsters`.
            let (_, gt, _, breakable, _) = unsafe { monsters.get(e).unwrap_unchecked() };
            if !move_slot_keeps(
                right,
                breakable.is_some(),
                options.flag(Opt::BreakingMoveTo),
            ) {
                target = None;
                walk_to = Some(gt.translation());
            }
        }
        match target {
            Some(e) => {
                orders.write(PlayerOrder::Attack(e));
                return;
            }
            None => {
                if cb.target.is_some() {
                    orders.write(PlayerOrder::Clear);
                }
            }
        }
    } else if moving {
        walk_to = hovered_enemy()
            .and_then(|e| monsters.get(e).ok())
            .map(|m| m.1.translation());
    }
    // `SelectPrimaryAction`: with `movementType` above 0 (Keyboard / Keyboard Only) a left click never
    // walks to the cursor.
    if options.int(Opt::MovementType) > 0 {
        return;
    }
    // The plain move (`gd_game::player_orders`): to the object's coordinates (`InGameUI::HandleMouseEvent`,
    // `InGameUI.cursorObjectCoords`; a breakable on its own nav obstacle gets the straight move point there), else
    // the ground point under the cursor.
    orders.write(PlayerOrder::Move {
        to: walk_to,
        ground: ground.at(ray),
        camera: cam_tf.translation(),
    });
}

/// Keyboard movement (`movementType` 1 Keyboard, 2 Keyboard Only; `InGameUI::Update`):
/// the key actions 63 / 64 forward / back and 65 / 66 left / right (opposite keys cancel) give a direction relative
/// to the camera (its horizontal forward and right), normalised; while one is held a destination 1.25 m ahead is
/// issued every frame, so the player runs on. With a world mouse button held (and no running skill) Keyboard does
/// nothing, and with a skill running (a cast; a running channel refuses the turn) the keys only turn the player
/// (aiming). Every frame the direction and its length (1, or 1.414 for a diagonal; 0 and no direction with no key
/// held) become the controller direction, and in Keyboard Only a held direction is also the aim direction
/// ([`gd_game_core::player::ControllerDirection`]). Sent as [`PlayerOrder`]s (`gd_game::player_orders`).
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
fn wasd_move(
    options: Res<gd_game_core::options::GameOptions>,
    bindings: Res<gd_ui_kit::keys::KeyBindings>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    capture: Res<gd_ui::state::inventory::UiCapture>,
    cams: Query<&Transform, (With<gd_game_core::camera::GameCamera>, Without<Player>)>,
    players: Query<
        (
            &Transform,
            &gd_game_core::character::Character,
            &gd_game_core::player::ControllerDirection,
            Has<gd_game_core::casting::Channel>,
        ),
        (With<Player>, Without<Dead>),
    >,
    orders: &mut MessageWriter<PlayerOrder>,
) {
    let Some((tf, ch, controller, channelling)) = players.single() else {
        return;
    };
    let mode = options.int(Opt::MovementType);
    let held = |a: u32| bindings.pressed(a, &keys);
    let fwd =
        held(gd_ui_kit::keys::MOVE_FORWARD) as i32 - held(gd_ui_kit::keys::MOVE_BACKWARD) as i32;
    let side = held(gd_ui_kit::keys::MOVE_RIGHT) as i32 - held(gd_ui_kit::keys::MOVE_LEFT) as i32;
    let flat = |v: Vec3| Vec2::new(v.x, v.z).try_normalize().unwrap_or(Vec2::ZERO);
    let dir = cams
        .single()
        .filter(|_| mode > 0 && (fwd, side) != (0, 0))
        .and_then(|cam| {
            let (f, r) = (flat(*cam.forward()), flat(*cam.right()));
            (f * fwd as f32 + r * side as f32).try_normalize()
        });
    let Some(dir) = dir else {
        if controller.dir != Vec3::ZERO || controller.length != 0.0 {
            orders.write(PlayerOrder::Controller {
                dir: Vec3::ZERO,
                length: 0.0,
                aim: None,
            });
        }
        return;
    };
    let mouse =
        !capture.0 && (buttons.pressed(MouseButton::Left) || buttons.pressed(MouseButton::Right));
    let running = channelling || matches!(ch.state, gd_game_core::character::CharState::Cast);
    // Keyboard: a held mouse button owns the player unless a skill runs (the controller direction is left as it
    // was); in both modes a held button or a running skill makes the keys only turn.
    if mode == 1 && mouse && !running {
        return;
    }
    let dir3 = Vec3::new(dir.x, 0.0, dir.y);
    orders.write(PlayerOrder::Controller {
        dir: dir3,
        length: ((fwd * fwd + side * side) as f32).sqrt(),
        aim: (mode == 2).then_some(dir3),
    });
    let rotate_only = mouse || running;
    if rotate_only {
        // A running channel refuses the turn (`ControllerPlayerStateUseSkill::RequestRotateAction`,
        // a `SkillChanneled` that `IsRunning`); Keyboard Only steers it by the controller direction
        // (`gd_game_actors::casting::channels`).
        // `RotateAction` (`RequestRotateAction`): a look-at point one step along the keys (`gd_game_actors::turning`).
        if !channelling && dir3 != Vec3::ZERO {
            orders.write(PlayerOrder::Turn(tf.translation + dir3));
        }
        return;
    }
    orders.write(PlayerOrder::Hop(tf.translation + dir3 * 1.25));
}
