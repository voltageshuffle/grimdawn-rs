//! Effects of worn equipment: the `CreateEntity` effects of a weapon's or armour piece's mesh (the glow along a
//! sword's blade, an Aether glove's wisps), on every character that wears the item (player, geared monsters / NPCs,
//! paper dolls).
//!
//! Engine.dll `Actor::CreateAttachmentsFromMesh` (see [`super::mesh_creations`]): an item is an actor like any
//! other, so its mesh creates its entities at its attach points once loaded; they are attached to the item
//! (`Actor::Attach`), and an attach point with a parent bone follows that bone of the posed mesh. Item records add no
//! effect fields of their own (`Item::Load`, `ItemEquipment::Load`, `Weapon::Load`, `Armor::Load` read none). A
//! character's own body mesh goes the same way ([`attach_armour`]). The `toggledWeaponEffects` interface option does not touch these:
//! `EquipManager::UpdateWeaponFxVisibility` only sets or clears the skill-applied weapon enchantment
//! (`SetWeaponEnchantment`, a `WeaponEnchantmentPak` from a buff's `weaponEnchantment`: [`super::enchant`]).
//!
//! PORT: a weapon's effects are children of the weapon's root (hidden with it by `HideRightHand` etc.), an armour
//! piece's of its part; each frame [`follow`] writes their world frame from the posed weapon / bone, after
//! `character::pose_bodies` and before the effect systems. A paper doll's get its render layer ([`super::FxView`]).
use super::{FxSystems, FxView, mesh_effect_points, spawn_effect};
use crate::character::WeaponOf;
use crate::model::{ModelAsset, attach_frame, coords_to_affine};
use crate::prelude::*;
use anvil_scene::assets::{AssetId, Assets, Handle as AssetHandle};
use anvil_scene::math::Affine3A;
use gd_formats::msh::Mesh as Msh;
use gd_game_core::character::Character;

pub struct ItemFxPlugin;

impl Plugin for ItemFxPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            follow
                .after(TransformSystems::Propagate)
                .after(crate::character::CharacterRenderStage::Pose)
                .before(crate::model::animate_skeletons)
                .before(FxSystems),
        );
    }
}

#[derive(Component)]
pub struct ItemFx {
    pub owner: Entity,
    pub anchor: Anchor,
    pub local: Affine3A,
}

pub enum Anchor {
    Weapon(Entity),
    Bone(AssetHandle<Msh>, usize),
    Owner,
}

pub fn attach_weapon(commands: &mut Commands, model: &ModelAsset, owner: Entity, weapon: Entity) {
    for (record, local, _, mesh) in mesh_effect_points(model) {
        spawn(
            commands,
            record,
            ItemFx {
                owner,
                anchor: Anchor::Weapon(weapon),
                local,
            },
            weapon,
            mesh,
        );
    }
}

/// Spawns the effects of the armour model `model` worn by `owner` as children of its part entity `part`, a
/// bone-parented one on that bone of `msh`.
pub fn attach_armour(
    commands: &mut Commands,
    model: &ModelAsset,
    meshes: &Assets<Msh>,
    msh: &AssetHandle<Msh>,
    owner: Entity,
    part: Entity,
) {
    for (record, local, parent, mesh) in mesh_effect_points(model) {
        let anchor = match parent.and_then(|p| {
            gd_game_core::character::mesh_of(meshes, msh)
                .bones
                .iter()
                .position(|b| b.name.eq_ignore_ascii_case(p))
        }) {
            Some(i) => Anchor::Bone(msh.clone(), i),
            None => Anchor::Owner,
        };
        spawn(
            commands,
            record,
            ItemFx {
                owner,
                anchor,
                local,
            },
            part,
            mesh,
        );
    }
}

fn spawn(
    commands: &mut Commands,
    record: gd_formats::sym::Sym,
    fx: ItemFx,
    parent: Entity,
    mesh: bool,
) {
    let e = if mesh {
        commands
            .spawn((
                gd_game_core::visuals::FxMeshRequest(record),
                Transform::IDENTITY,
            ))
            .id()
    } else {
        spawn_effect(commands, record, Transform::IDENTITY)
    };
    commands.entity(e).put(fx);
    commands.entity(parent).add_child(e);
}

/// Places every item effect at its weapon / bone this frame; a doll's effects take the doll's render layer.
#[allow(clippy::too_many_arguments, reason = "engine system params")]
pub(crate) fn follow(
    mut commands: Commands,
    owners: Query<
        (
            &GlobalTransform,
            &Character,
            &gd_game_core::character::CharPose,
            Option<&gd_game_core::character::DollBody>,
        ),
        Without<ItemFx>,
    >,
    weapons: Query<&GlobalTransform, (With<WeaponOf>, Without<ItemFx>, Without<Character>)>,
    mut fx: Query<(
        Entity,
        &ItemFx,
        &Transform,
        &mut GlobalTransform,
        Has<FxView>,
        Option<&Children>,
    )>,
    mut parts: Query<
        (&Transform, &mut GlobalTransform),
        (Without<ItemFx>, Without<Character>, Without<WeaponOf>),
    >,
    meshes: Res<Assets<Msh>>,
    mut scratch: Local<Vec<gd_formats::msh::Coords>>,
    // This frame's poses of other meshes with their owners' keys: ((owner, mesh), range in `posed`).
    mut poses: Local<(
        Vec<((Entity, AssetId<Msh>), (usize, usize))>,
        Vec<gd_formats::msh::Coords>,
    )>,
) {
    let (keys, posed) = &mut *poses;
    keys.clear();
    posed.clear();
    for (e, f, tf, mut g, has_view, children) in &mut fx {
        let Ok((root, c, cpose, doll)) = owners.get(f.owner) else {
            continue;
        };
        let frame = match &f.anchor {
            Anchor::Weapon(w) => {
                let Ok(wg) = weapons.get(*w) else { continue };
                wg.affine()
            }
            Anchor::Bone(msh, i) => {
                // The body's own bones are posed already; another mesh is posed with the owner's keys.
                let abs = if *msh == c.body {
                    cpose.posed(c.mesh(&meshes))
                } else {
                    let key = (f.owner, msh.id());
                    let (start, len) = match keys.iter().find(|(k, _)| *k == key) {
                        Some((_, r)) => *r,
                        None => {
                            gd_sim::anim::pose_abs_into(
                                gd_game_core::character::mesh_of(&meshes, msh),
                                &cpose.pose,
                                &mut scratch,
                            );
                            let r = (posed.len(), scratch.len());
                            posed.extend_from_slice(&scratch);
                            keys.push((key, r));
                            r
                        }
                    };
                    &posed[start..start + len]
                };
                let Some(b) = abs.get(*i) else { continue };
                root.affine() * coords_to_affine(b)
            }
            Anchor::Owner => root.affine(),
        };
        *g = GlobalTransform::from(attach_frame(
            frame,
            f.local * Affine3A::from_scale(tf.scale),
            None,
        ));
        let layer = doll.and_then(|d| crate::character::doll_own_layer(d.0));
        if let (Some(layer), false) = (&layer, has_view) {
            commands.entity(e).put(FxView(*layer));
        }
        for p in children.into_iter().flat_map(|c| c.iter()) {
            if let Ok((ptf, mut pg)) = parts.get_mut(p) {
                *pg = g.mul_transform(*ptf);
                if let (Some(layer), false) = (&layer, has_view) {
                    commands.entity(p).put(*layer);
                }
            }
        }
    }
}
