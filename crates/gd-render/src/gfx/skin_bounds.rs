//! Conservative world bounds for skinned meshes. Each vertex is a nonnegative weighted sum
//! of bone-transformed positions inside the mesh's local box. The union of that box transformed
//! by every referenced bone, scaled by the observed weight-sum range, bounds the result. Invalid
//! or unsupported attributes and non-finite transforms fail open rather than culling a shadow.

use anvil_gfx::view::{Bone, bone_matrix};
use anvil_platform::vec::Vec;
use anvil_scene::math::{Vec3, Vec3A};
use anvil_scene::mesh::{Indices, Mesh};

pub(super) struct SkinBounds {
    center: Vec3A,
    half: Vec3A,
    max_joint: usize,
    joints: Vec<u16>,
    min_weight: f32,
    max_weight: f32,
}

impl SkinBounds {
    pub(super) fn from_mesh(mesh: &Mesh) -> Option<Self> {
        let (positions, joints, weights) = (&mesh.positions, &mesh.joints, &mesh.weights);
        if positions.is_empty()
            || mesh.indices.is_empty()
            || joints.len() != positions.len()
            || weights.len() != positions.len()
            || match &mesh.indices {
                Indices::U16(v) => v
                    .iter()
                    .copied()
                    .max()
                    .is_some_and(|m| usize::from(m) >= positions.len()),
                Indices::U32(v) => v
                    .iter()
                    .copied()
                    .max()
                    .is_some_and(|m| m as usize >= positions.len()),
            }
        {
            return None;
        }
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        let mut min_weight = f64::INFINITY;
        let mut max_weight = 0.0_f64;
        let mut max_joint = 0;
        for ((position, joint), weight) in positions.iter().zip(joints).zip(weights) {
            let position = Vec3::from_array(*position);
            if !position.is_finite() || weight.iter().any(|w| !w.is_finite() || *w < 0.0) {
                return None;
            }
            lo = lo.min(position);
            hi = hi.max(position);
            let sum = weight.iter().map(|&w| f64::from(w)).sum::<f64>();
            min_weight = min_weight.min(sum);
            max_weight = max_weight.max(sum);
            max_joint = max_joint.max(usize::from(*joint.iter().max()?));
        }
        let center = (lo + hi) * 0.5;
        let half = (hi - lo) * 0.5 + (lo.abs().max(hi.abs()) + Vec3::ONE) * (32.0 * f32::EPSILON);
        let min_weight = (min_weight as f32 * (1.0 - 32.0 * f32::EPSILON)).max(0.0);
        let max_weight = max_weight as f32 * (1.0 + 32.0 * f32::EPSILON) + f32::MIN_POSITIVE;
        if !center.is_finite() || !half.is_finite() || !max_weight.is_finite() {
            return None;
        }
        let mut used = anvil_platform::vec![false; max_joint + 1];
        for indices in joints {
            for &index in indices {
                used[usize::from(index)] = true;
            }
        }
        let joints = used
            .into_iter()
            .enumerate()
            .filter_map(|(index, used)| used.then_some(index as u16))
            .collect();
        Some(Self {
            center: Vec3A::from(center),
            half: Vec3A::from(half),
            max_joint,
            joints,
            min_weight,
            max_weight,
        })
    }

    pub(super) fn world(&self, palette: &[Bone]) -> Option<(Vec3, Vec3)> {
        palette.get(self.max_joint)?;
        let mut lo = Vec3A::splat(f32::INFINITY);
        let mut hi = Vec3A::splat(f32::NEG_INFINITY);
        let mut magnitude = Vec3A::ZERO;
        let extent = self.center.abs() + self.half;
        for &index in &self.joints {
            // SAFETY: every joint is at most `max_joint`, which `palette` holds (checked above).
            let m = &bone_matrix(unsafe { palette.get_unchecked(usize::from(index)) });
            if !m.is_finite() {
                return None;
            }
            let x = Vec3A::from_vec4(m.x_axis).abs();
            let y = Vec3A::from_vec4(m.y_axis).abs();
            let z = Vec3A::from_vec4(m.z_axis).abs();
            let h = x * self.half.x + y * self.half.y + z * self.half.z;
            let c = m.transform_point3a(self.center);
            lo = lo.min(c - h);
            hi = hi.max(c + h);
            magnitude = magnitude
                .max(Vec3A::from_vec4(m.w_axis).abs() + x * extent.x + y * extent.y + z * extent.z);
        }
        let lo = lo.min(Vec3A::ZERO) * self.max_weight + lo.max(Vec3A::ZERO) * self.min_weight;
        let hi = hi.max(Vec3A::ZERO) * self.max_weight + hi.min(Vec3A::ZERO) * self.min_weight;
        let padding = (magnitude * self.max_weight + lo.abs() + hi.abs() + Vec3A::ONE)
            * (256.0 * f32::EPSILON);
        let center = (lo + hi) * 0.5;
        let half = (hi - lo) * 0.5 + padding;
        (center.is_finite() && half.is_finite() && half.min_element() >= 0.0)
            .then_some((Vec3::from(center), Vec3::from(half)))
    }
}
