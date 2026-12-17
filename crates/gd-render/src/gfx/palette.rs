//! The world-space bone palettes the drawers upload: `joint_world[j] × inverse_bindpose[j]` maps a
//! bind-space vertex straight to world.
//!
//! A skeleton's root holds `JointPoses` and [`SkinPalette`]; the system that poses it writes the palette too
//! (`character::pose_bodies` also once for a skeleton out of view since spawn). An empty palette (rubble) is built
//! from the poses by [`palette_of`]. Palettes are shared per skeleton root ([`SkinGroups`]), never compared by
//! content.

use anvil_platform::borrow::Cow;
use anvil_platform::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_gfx::view::Bone;
use anvil_platform::collections::HashMap;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::skin::{JointPoses, SkinnedMesh, SkinnedMeshInverseBindposes};
use anvil_tasks::{ComputeTaskPool, TaskPool};

use crate::model::SkinPalette;

pub type Palette<'a> = Cow<'a, [Bone]>;

/// The skeleton roots the palettes come from: their poses and the palette written with them.
pub type Skeletons<'w, 's> = Query<'w, 's, (&'static JointPoses, &'static SkinPalette)>;

/// The palette of `skin`; `None` when the bindposes or the skeleton are missing or disagree in length, so a
/// skinned mesh never draws with a partial palette.
pub fn palette_of<'a>(
    skin: &SkinnedMesh,
    skeletons: &'a Skeletons,
    bindposes: &Assets<SkinnedMeshInverseBindposes>,
) -> Option<Palette<'a>> {
    let ibp = bindposes.get(skin.inverse_bindposes.id())?;
    let (poses, posed) = skeletons.get(skin.skeleton).ok()?;
    if ibp.len() != poses.0.len() {
        return None;
    }
    if posed.0.len() == ibp.len() {
        return Some(Cow::Borrowed(posed.0.as_slice()));
    }
    let mut out = Vec::with_capacity(ibp.len());
    out.extend(
        poses
            .0
            .iter()
            .zip(ibp.iter())
            .map(|(world, ib)| SkinPalette::entry(world, ib)),
    );
    Some(Cow::Owned(out))
}

/// Skeleton groups of one frame's skinned draws, kept across frames: [`clear`](Self::clear) keeps the capacity.
#[derive(Default)]
pub struct SkinGroups {
    /// (bindposes, skeleton root) → group.
    keys: HashMap<(AssetId<SkinnedMeshInverseBindposes>, Entity), usize>,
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
        let key = (skin.inverse_bindposes.id(), skin.skeleton);
        *self.keys.entry(key).or_insert_with(|| {
            self.skins.push(SkinRef(skin));
            self.skins.len() - 1
        })
    }

    /// Every group's palette, in group order, into `out` (its contents replaced, capacity kept). The
    /// skeletons are independent and a palette built from the poses transforms every joint, so the
    /// groups are built across the task pool.
    ///
    /// # Safety
    /// Every skin passed to [`group`](Self::group) since the last [`clear`](Self::clear) is still
    /// borrowed.
    pub(super) unsafe fn palettes<'a>(
        &self,
        skeletons: &'a Skeletons,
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
                    *slot = palette_of(unsafe { &*skin.0 }, skeletons, bindposes);
                }
            },
        );
    }
}

const MIN_GROUPS_PER_TASK: usize = 8;
