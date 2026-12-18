//! The paper doll's UI builders and state; the binary's `doll.rs` runs the systems that build the
//! bodies, turn the views and ride the cameras.
use crate::prelude::*;
use anvil_gfx::view::DollRig;
use anvil_platform::collections::HashMap;
use anvil_scene::image::TextureFormat;
use gd_formats::ui::Rect as URect;
use gd_game_core::player::WornLook;

pub use gd_game_core::character::{DollBody, DollView};

pub struct DollUiPlugin;

impl Plugin for DollUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<Dolls>();
    }
}

#[derive(Clone, PartialEq)]
pub struct SceneView {
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    pub target_point: Vec3,
    pub target_offset: Vec3,
    pub light_dir: Vec3,
    pub light_color: Vec3,
    pub sky: Vec3,
    pub ground: Vec3,
}

impl SceneView {
    pub fn from_record(r: &gd_formats::arz::Record) -> Self {
        let f = |k: &str| r.f32(k).unwrap_or(0.0);
        let v = |[x, y, z]: [&str; 3]| Vec3::new(f(x), f(y), f(z));
        Self {
            fov: f("cameraFov").to_radians(),
            near: f("cameraNearPlane"),
            far: f("cameraFarPlane"),
            target_point: v(["targetPoint.x", "targetPoint.y", "targetPoint.z"]),
            target_offset: v(["targetOffset.x", "targetOffset.y", "targetOffset.z"]),
            light_dir: v(["lightDirection.x", "lightDirection.y", "lightDirection.z"])
                .normalize_or_zero(),
            light_color: v(["lightColor.r", "lightColor.g", "lightColor.b"]),
            sky: v([
                "skyAmbientColor.r",
                "skyAmbientColor.g",
                "skyAmbientColor.b",
            ]),
            ground: v([
                "groundAmbientColor.r",
                "groundAmbientColor.g",
                "groundAmbientColor.b",
            ]),
        }
    }

    pub fn eye(&self, rot: f32) -> Vec3 {
        self.target_point + Quat::from_rotation_y(rot) * self.target_offset
    }

    /// The light turns with the camera, so its direction goes in view space.
    pub fn rig(&self) -> DollRig {
        let cam = Transform::from_translation(self.eye(0.0)).looking_at(self.target_point, Vec3::Y);
        DollRig {
            light: self.light_color.extend(0.0),
            sky: self.sky.extend(0.0),
            ground: self.ground.extend(0.0),
            dir: (cam.rotation.inverse() * self.light_dir).extend(0.0),
            on: 1.0,
            _pad: [0.0; 3],
        }
    }
}

#[derive(Default)]
pub struct Doll {
    pub target: Option<(UVec2, Handle<Image>)>,
    pub rect: Option<URect>,
    pub buttons: [Option<RotateButton>; 2],
    pub button_look: Option<((usize, bool), Entity)>,
    pub record: String,
    /// `record`'s scene view, read when `record` changes; `None`: no such record.
    pub view: Option<SceneView>,
    pub shown: bool,
    pub rotation: f32,
    pub hold: Option<(bool, f32)>,
    pub drag: Option<f32>,
    pub look: Option<(bool, Vec<WornLook>)>,
    pub preset: Option<(bool, Vec<WornLook>)>,
    pub body: Option<Entity>,
    pub camera: Option<Entity>,
}

#[derive(Default)]
pub struct Dolls(pub HashMap<DollView, Doll>);
anvil_ecs::resources!(Dolls);

impl Dolls {
    /// Despawned by the binary's `exit` module before the resource is reset: they may predate the session.
    pub fn entities(&self) -> Vec<Entity> {
        self.0
            .values()
            .flat_map(|d| [d.body, d.camera, d.button_look.map(|b| b.1)])
            .flatten()
            .collect()
    }
}

fn target_image(w: u32, h: u32) -> Image {
    // UNORM: the doll shades in gamma space and the UI pass samples the stored values raw.
    // No CPU data: the gfx offscreen pass renders into it (no per-frame zero re-upload).
    Image::target(w, h, TextureFormat::Rgba8Unorm)
}

pub fn panel(ui: &mut gd_ui_kit::Ui, view: DollView, record: &str, rect: URect) {
    let e = ui
        .commands
        .spawn((ui.node(rect), anvil_gfx::ui::UiSeq(ui.seq.tick())))
        .id();
    ui.commands.entity(ui.root).add_child(e);
    let record = record.to_owned();
    ui.commands.queue(move |world: &mut World| {
        let size = UVec2::new(
            rect.w.round().max(1.0) as u32,
            rect.h.round().max(1.0) as u32,
        );
        let stale = world
            .resource::<Dolls>()
            .0
            .get(&view)
            .and_then(|d| d.target.as_ref())
            .is_none_or(|t| t.0 != size);
        let scene_view = world
            .resource::<Dolls>()
            .0
            .get(&view)
            .is_none_or(|d| d.record != record)
            .then(|| {
                world
                    .resource::<gd_game_core::data::GameData>()
                    .db
                    .get(&record)
                    .map(SceneView::from_record)
            });
        let fresh = stale.then(|| {
            let image = world
                .resource_mut::<Assets<Image>>()
                .add(target_image(size.x, size.y));
            (size, image)
        });
        #[cfg(feature = "dev")]
        let rotation = world
            .resource::<gd_game_core::hooks::Hooks>()
            .render
            .doll_rot;
        #[cfg(not(feature = "dev"))]
        let rotation = 0.0;
        let mut dolls = world.resource_mut::<Dolls>();
        let d = dolls.0.entry(view).or_default();
        if !d.shown {
            // `InventoryWindow::OnHide` resets the rotation.
            d.rotation = rotation;
        }
        d.shown = true;
        d.rect = Some(rect);
        if let Some(scene_view) = scene_view {
            d.view = scene_view;
            d.record = record;
        }
        if fresh.is_some() {
            d.target = fresh;
        }
        let Some(m) = d.target.as_ref().map(|t| t.1.clone()) else {
            return;
        };
        if let Ok(mut em) = world.get_entity_mut(e) {
            em.insert(ImageNode::new(m));
        }
    });
}

pub fn menu_character(ui: &mut gd_ui_kit::Ui, preset: (bool, Vec<WornLook>)) {
    ui.commands.queue(move |world: &mut World| {
        let mut dolls = world.resource_mut::<Dolls>();
        let d = dolls.0.entry(DollView::Menu).or_default();
        d.shown = true;
        d.preset = Some(preset);
    });
}

#[derive(Clone)]
pub struct RotateButton {
    pub rect: URect,
    pub down: Option<Handle<Image>>,
    pub over: Option<Handle<Image>>,
}

pub fn rotate_button(
    ui: &mut gd_ui_kit::Ui,
    button: Option<gd_formats::ui::Widget>,
    o: Vec2,
) -> Option<RotateButton> {
    let Some(gd_formats::ui::Widget::Button {
        up: Some(up),
        down,
        over,
        x,
        y,
        ..
    }) = button
    else {
        return None;
    };
    let rect = ui.bitmap(&up, x, y, o)?.1;
    let down = down.and_then(|d| ui.image(&d)).map(|i| i.0);
    let over = over.and_then(|d| ui.image(&d)).map(|i| i.0);
    Some(RotateButton { rect, down, over })
}

pub fn rotate_buttons(ui: &mut gd_ui_kit::Ui, view: DollView, buttons: [Option<RotateButton>; 2]) {
    ui.commands.queue(move |world: &mut World| {
        if let Some(mut dolls) = world.get_resource_mut::<Dolls>() {
            dolls.0.entry(view).or_default().buttons = buttons;
        }
    });
}
