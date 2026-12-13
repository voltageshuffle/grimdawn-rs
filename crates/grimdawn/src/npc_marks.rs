//! Presentation of the marks over NPCs (`gd_game::npc_marks::NpcMark`): the mark's FX record is a
//! `Punctuation` object, a plain mesh (`fx/meshfx/ui_*.msh`) spawned like any record model.
//! * `Entity::AttachPunctuation`: the object is attached to the NPC's `Head` attach point; a new mark replaces
//!   the old one. A mesh without a `Head` point attaches at the actor's origin (`GraphicsMesh::GetAttachedCoords`
//!   returns the identity for an unknown name; `Actor::GetAttachedCoordsInRegion` scales it by the actor's scale).
//! * `Npc::BillboardPunctuation` (every update): the attach offset becomes a turn about Y by the signed angle
//!   from the NPC's forward (its frame's z axis, flattened) to the flattened direction from the NPC's origin to
//!   the camera, with origin (0, 3, 0). The offset is applied in the posed `Head` point's frame, so the mark
//!   rides the head's animation and stands 3 units along the head frame's Y (scaled with the NPC); with the head
//!   frame level it faces the camera. `Monster::BillboardPunctuation` makes the same turn with origin (0, 0, 0):
//!   a mark on a monster sits on the head point. `Npc` is every `Npc*` record class.
//! * No distance fade or fog rule.
//! * PORT: a mark whose NPC is well outside every camera's view keeps its last placement, so the NPC's pose is
//!   not rebuilt for it (the gate `gd_render::character::pose_bodies` uses).
//! * `albedo.ssh` meshes draw unlit (`render::material::FLAG_UNLIT`).
use crate::prelude::*;
use anvil_scene::math::Affine3A;
use gd_game::npc_marks::NpcMark;
use gd_game_core::camera::GameCamera;
use gd_game_core::character::{CharPose, Character};
use gd_render::character::CharAssets;
use gd_render::model::BodyPoint;

pub struct NpcMarksViewPlugin;

impl Plugin for NpcMarksViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, dress_marks)
            .add_systems(PostUpdate, place_marks.after(TransformSystems::Propagate));
    }
}

#[derive(Component)]
#[relationship(relationship_target = MarkObjects)]
struct MarkOf(Entity);

/// Where a mark hangs: its NPC's `Head` point and the billboard's lift along that point's Y (3 for an `Npc*`
/// class, 0 for a monster).
#[derive(Component)]
struct MarkPlace {
    head: BodyPoint,
    lift: f32,
}

#[derive(Component)]
#[relationship_target(relationship = MarkOf, linked_spawn)]
struct MarkObjects(Vec<Entity>);

fn dress_marks(
    mut commands: Commands,
    changed: Query<(Entity, &NpcMark, Option<&MarkObjects>), Changed<NpcMark>>,
    mut removed: RemovedComponents<NpcMark>,
    objects: Query<&MarkObjects>,
    chars: Query<&Character>,
    mut a: CharAssets,
) {
    for npc in removed.read() {
        for &obj in objects.get(npc).map_or(&[][..], |o| &o.0) {
            commands.entity(obj).try_despawn();
        }
    }
    for (npc, mark, old) in &changed {
        for &obj in old.map_or(&[][..], |o| &o.0) {
            commands.entity(obj).try_despawn();
        }
        let db = a.data.db;
        let Some(rec) = db.get(&mark.0) else {
            continue;
        };
        debug!("npc mark {} on {npc:?}", mark.0);
        let is_npc = chars
            .get(npc)
            .ok()
            .and_then(|c| db.get_sym(c.record))
            .is_some_and(|r| r.class.starts_with("Npc"));
        let place = MarkPlace {
            head: BodyPoint::new("Head"),
            lift: if is_npc { 3.0 } else { 0.0 },
        };
        let obj = commands
            .spawn((
                Transform::default(),
                Visibility::default(),
                MarkOf(npc),
                place,
            ))
            .id();
        a.spawn_record_model(&mut commands, obj, rec);
    }
}

/// Floats each mark over its NPC's posed head, turned to the camera (module doc). Runs after propagation, so it
/// writes the mark's and its mesh parts' `GlobalTransform` directly to avoid a frame of lag.
fn place_marks(
    meshes: Res<anvil_scene::assets::Assets<gd_formats::msh::Mesh>>,
    mut objects: Query<(
        &MarkOf,
        &mut MarkPlace,
        &mut Transform,
        &mut GlobalTransform,
        Option<&Children>,
    )>,
    npcs: Query<(&GlobalTransform, &Character, &CharPose), Without<MarkOf>>,
    cams: Query<&GlobalTransform, (With<GameCamera>, Without<MarkOf>)>,
    mut parts: Query<
        (&Transform, &mut GlobalTransform),
        (Without<MarkOf>, Without<Character>, Without<GameCamera>),
    >,
    views: Query<(&Camera, &anvil_scene::primitives::Frustum)>,
    mut frusta: Local<Vec<anvil_scene::primitives::Frustum>>,
) {
    let Some(cam) = cams.single() else { return };
    gd_render::character::view_frusta(&views, &mut frusta);
    for (m, mut place, mut tf, mut gt, children) in &mut objects {
        let Ok((ngt, ch, pose)) = npcs.get(m.0) else {
            continue;
        };
        if !gd_render::character::near_view(
            &frusta,
            ngt.affine().translation + anvil_scene::math::Vec3A::Y * 1.5,
            0.0,
        ) {
            continue;
        }
        let npc = ngt.affine();
        // A body without a `Head` point: the actor's origin.
        let head = place
            .head
            .posed_frame(ch, pose, &meshes)
            .unwrap_or(Affine3A::IDENTITY);
        let fwd = npc.matrix3.z_axis;
        let d = cam.translation() - ngt.translation();
        let turn = d.x.atan2(d.z) - fwd.x.atan2(fwd.z);
        let offset = Affine3A::from_rotation_translation(
            Quat::from_rotation_y(turn),
            Vec3::new(0.0, place.lift, 0.0),
        );
        let g = GlobalTransform::from(npc * head * offset);
        tf.set_if_neq(g.compute_transform());
        gt.set_if_neq(g);
        for c in children.iter().flat_map(|cs| cs.iter()) {
            if let Ok((ctf, mut cgt)) = parts.get_mut(c) {
                cgt.set_if_neq(g.mul_transform(*ctf));
            }
        }
    }
}
