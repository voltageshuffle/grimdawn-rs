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
use anvil_gfx::view::Bone;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::skin::{SkinnedMesh, SkinnedMeshInverseBindposes};
use anvil_scene::transform::GlobalTransform;
use anvil_tasks::{ComputeTaskPool, TaskPool};

use crate::model::SkinPalette;

pub type Palette<'a> = Cow<'a, [Bone]>;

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

/// Skeleton groups of one frame's skinned draws, kept across frames: [`clear`](Self::clear) keeps the capacity.
#[derive(Default)]
pub struct SkinGroups {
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
    /// Per group, the first skin that named it: valid from its [`group`](Self::group) to the next
    /// [`clear`](Self::clear) at most, read by [`palettes`](Self::palettes) only.
    skins: Vec<SkinRef>,
}

struct SkinRef(*const SkinnedMesh);
// SAFETY: a shared reference's pointer, only read.
unsafe impl Send for SkinRef {}
// SAFETY: as above.
unsafe impl Sync for SkinRef {}

impl SkinGroups {
    pub(super) fn clear(&mut self) {
        self.keys.clear();
        self.skins.clear();
    }

    pub(super) fn len(&self) -> usize {
        self.skins.len()
    }

    pub(super) fn group(&mut self, skin: &SkinnedMesh) -> usize {
        let key = (
            skin.inverse_bindposes.id(),
            skin.joints.len(),
            skin.joints.first().copied(),
            skin.joints.last().copied(),
        );
        *self.keys.entry(key).or_insert_with(|| {
            self.skins.push(SkinRef(skin));
            self.skins.len() - 1
        })
    }

    /// Every group's palette, in group order, into `out` (its contents replaced, capacity kept). The
    /// skeletons are independent and a palette built from the joints visits every joint entity, so the
    /// groups are built across the task pool.
    ///
    /// # Safety
    /// Every skin passed to [`group`](Self::group) since the last [`clear`](Self::clear) is still
    /// borrowed.
    pub(super) unsafe fn palettes<'a>(
        &self,
        palettes: &'a Query<&SkinPalette>,
        joints: &Query<&GlobalTransform>,
        bindposes: &Assets<SkinnedMeshInverseBindposes>,
        out: &mut Vec<Option<Palette<'a>>>,
    ) {
        out.clear();
        out.resize_with(self.skins.len(), || None);
        ComputeTaskPool::get_or_init(TaskPool::default).par_chunks_mut(
            out,
            MIN_GROUPS_PER_TASK,
            |start, slots| {
                for (skin, slot) in self.skins[start..].iter().zip(slots) {
                    // SAFETY: the caller's contract.
                    *slot = palette_of(unsafe { &*skin.0 }, palettes, joints, bindposes);
                }
            },
        );
    }
}

const MIN_GROUPS_PER_TASK: usize = 8;
