//! The world-space bone palettes the drawers upload: `joint_world[j] × inverse_bindpose[j]` maps a
//! bind-space vertex straight to world.
//!
//! The system that poses a skeleton writes its palette beside the joints' transforms
//! ([`SkinPalette`], on the skeleton's first joint), so a drawer reads one contiguous slice per
//! skeleton and never visits the joint entities; `character::pose_bodies` also writes it once for a
//! character's skeleton that has stayed out of view since it spawned. A skeleton no such system
//! poses (rubble moved by its own system) has no palette there; [`palette_of`] builds it from the
//! joints' world transforms.
//!
//! The parts of one skeleton share a joint list: `spawn_parts` clones the one list it spawned into
//! each part, and a joint entity belongs to exactly one skeleton. Two skeletons, hence two
//! characters, never have equal palettes, so palettes are shared per skeleton ([`SkinGroups`])
//! and never compared by content.

use alloc::borrow::Cow;
use alloc::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::Mat4;
use anvil_scene::skin::{SkinnedMesh, SkinnedMeshInverseBindposes};
use anvil_scene::transform::GlobalTransform;
use anvil_tasks::{ComputeTaskPool, TaskPool};

use crate::model::SkinPalette;

pub type Palette<'a> = Cow<'a, [Mat4]>;

/// The palette of `skin`; `None` when the bindposes or a joint are missing, so a skinned mesh never
/// draws with a partial palette.
pub fn palette_of<'a>(
    skin: &SkinnedMesh,
    palettes: &'a Query<&SkinPalette>,
    joints: &Query<&GlobalTransform>,
    bindposes: &Assets<SkinnedMeshInverseBindposes>,
) -> Option<Palette<'a>> {
    let ibp = bindposes.get(skin.inverse_bindposes.id())?;
    if ibp.len() != skin.joints.len() {
        return None;
    }
    if let Some(&first) = skin.joints.first()
        && let Ok(posed) = palettes.get(first)
        && posed.0.len() == ibp.len()
    {
        return Some(Cow::Borrowed(posed.0.as_slice()));
    }
    let mut out = Vec::with_capacity(ibp.len());
    for (joint, ib) in joints.iter_many(&skin.joints).zip(ibp.iter()) {
        let Ok(g) = joint else {
            return None;
        };
        out.push(SkinPalette::entry(&g.affine(), ib));
    }
    Some(Cow::Owned(out))
}

#[derive(Default)]
pub struct SkinGroups<'w> {
    /// (bindposes, joint count, first joint, last joint) → group: the key names the joint list.
    keys: HashMap<
        (
            AssetId<SkinnedMeshInverseBindposes>,
            usize,
            Option<Entity>,
            Option<Entity>,
        ),
        usize,
    >,
    skins: Vec<&'w SkinnedMesh>,
}

impl<'w> SkinGroups<'w> {
    pub(super) fn len(&self) -> usize {
        self.skins.len()
    }

    pub(super) fn group(&mut self, skin: &'w SkinnedMesh) -> usize {
        let key = (
            skin.inverse_bindposes.id(),
            skin.joints.len(),
            skin.joints.first().copied(),
            skin.joints.last().copied(),
        );
        *self.keys.entry(key).or_insert_with(|| {
            self.skins.push(skin);
            self.skins.len() - 1
        })
    }

    /// Every group's palette, in group order. The skeletons are independent and a palette built from
    /// the joints visits every joint entity, so the groups are built across the task pool.
    pub(super) fn palettes<'a>(
        &self,
        palettes: &'a Query<&SkinPalette>,
        joints: &Query<&GlobalTransform>,
        bindposes: &Assets<SkinnedMeshInverseBindposes>,
    ) -> Vec<Option<Palette<'a>>> {
        let count = self.skins.len();
        let mut out: Vec<Option<Palette<'a>>> = Vec::new();
        out.resize_with(count, || None);
        let pool = ComputeTaskPool::get_or_init(TaskPool::default);
        let chunk = count
            .div_ceil(pool.thread_num().max(1))
            .max(MIN_GROUPS_PER_TASK);
        if chunk >= count {
            for (skin, slot) in self.skins.iter().zip(&mut out) {
                *slot = palette_of(skin, palettes, joints, bindposes);
            }
            return out;
        }
        let slots = out.as_mut_slice();
        pool.scope(|scope| {
            for (skins, slots) in self.skins.chunks(chunk).zip(slots.chunks_mut(chunk)) {
                scope.spawn(async move {
                    for (skin, slot) in skins.iter().zip(slots) {
                        *slot = palette_of(skin, palettes, joints, bindposes);
                    }
                });
            }
        });
        out
    }
}

const MIN_GROUPS_PER_TASK: usize = 8;
