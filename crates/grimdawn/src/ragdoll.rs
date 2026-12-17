//! The presentation side of `gd_game_actors::ragdoll`: the camera's view the death throw's gate reads as the preload
//! frustum (`Entity::InRenderPreLoadFrustum`, [`gd_game_actors::ragdoll::RagdollView`]), and the decals the thrown bodies
//! drop ([`gd_game_actors::ragdoll::BodyDecal`], growing in like the gibs': `Actor::CollisionCallback`'s flag 0x40000).
use crate::prelude::*;
use anvil_scene::primitives::Frustum;
use gd_game_actors::ragdoll::{BodyDecal, RagdollView};

pub struct RagdollViewPlugin;

impl Plugin for RagdollViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                write_view.before(gd_game_core::combat::CombatSet),
                body_decals.after(gd_game_actors::ragdoll::RagdollStage::Throw),
            ),
        );
    }
}

/// The active game camera's frustum planes (last frame's: the engine updates the frusta in `PostUpdate`).
fn write_view(
    mut view: ResMut<RagdollView>,
    cams: Query<(&Camera, &Frustum), With<gd_game_core::camera::GameCamera>>,
) {
    let planes = cams
        .iter()
        .find(|(c, _)| c.is_active)
        .map(|(_, f)| core::array::from_fn(|i| f.half_spaces()[i].normal_d()));
    if view.0 != planes {
        view.0 = planes;
    }
}

fn body_decals(mut commands: Commands, mut decals: MessageReader<BodyDecal>) {
    for d in decals.read() {
        commands.spawn((
            gd_game_core::visuals::DropDecal(d.record),
            gd_render::decal::GrowIn::default(),
            Transform::from_translation(d.at).with_rotation(d.rotation),
        ));
    }
}
