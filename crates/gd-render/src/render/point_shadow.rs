//! Point-light shadows the way the engine picks and builds them: which scene
//! lights get a map, of which size, and the per-light tap spread the
//! materials read, and the shadow views.
//!
//! Engine.dll:
//! - A light record's `shadowPriority` (`Light::Load`, also
//!   `FireLight` / `DayNightLight`, `Light.shadowPriority`) goes to the scene light by
//!   `Light::AddToScene` only when > 0; `GraphicsLight::SetShadowPriority`
//!   turns it into the light's shadow flag (`GraphicsLight.castsShadow`) as a threshold on
//!   `shadowQuality`: priority ≤ 1 / 2 / 3 / 4 / 4 for low / medium / high /
//!   very high / ultra ([`priority_casts`]). Stock values: 1-4 (campfires 4,
//!   `light_firecauldron01` 1), the `_noshadow` lights 8-9999 (never). Not for
//!   a light in simple mode (`Light.simpleMode`), and with `GraphicsEngine::UseLowQualityLighting`
//!   (`lightingQuality` low) only for a light with `Light.forceShadows`
//!   set (`Light::SetForceShadows`, called by none of Engine.dll /
//!   Game.dll / Grim Dawn.exe), so then none ([`lights_cast`]). Effect lights:
//!   priority 1 with the emitter's bools[7].
//! - Map pools (`GraphicsEngine::GetShadowMapSizes` → `GraphicsMTRenderer::RecreateRenderTargets` /
//!   `CreateRenderTargets`): `full` maps of the point size
//!   256 / 384 / 512 / 1024 / 2048 (`GraphicsMTRenderer.pointShadowSize`, `fullShadowCount` 1 / 2 / 3 / 3 / 4)
//!   and `half` maps of half that size (`halfShadowCount` 3 / 4 / 6 / 8 / 12)
//!   ([`pools`]); a D16 depth target each.
//! - Order: `SetupLights` sorts the frame's lights by their
//!   scissor-rect area in pixels, largest first (`GraphicsMTRenderer::CompareLightScissorArea`, key
//!   `(int)(w·h)`); the rect is `GetSphereScissorRect` of the
//!   light's sphere with radius + 1 m (the whole viewport when the camera is
//!   within radius + 2 m of it along the view axis, empty when it is behind);
//!   a light with an empty rect is not in the frame. `BuildShadows`
//!   then hands the flagged lights, in that order, the full maps
//!   first, then the half ones; the rest get the renderer's 16² dummy (cleared,
//!   lit). Nothing when `shadows` is off (`GraphicsMTRenderer.shadows`).
//! - The map (`BuildShadowPoint`, `pLightShadowVS` of the
//!   material shaders): ONE paraboloid of the hemisphere below the light. The
//!   light frame has rows (−1, 0, 0), (0, 1, 0), (0, 0, −1) about the light
//!   position; for a unit direction q in it, clip xy = (q.x, q.z) / (q.y − 1),
//!   depth = (d − 0.1) / 29.9 (d the distance; beyond 30 m clipped), and the
//!   alpha test is `a · (0.5 − q.y) ≥ 0.5` (nothing above the light's
//!   horizon casts). The viewport leaves a 1-texel border, cleared to 1.
//! - Casters: `Region::GetEntitiesInSphere` (light position, radius, list 2):
//!   Actors whose mesh `GetCastsShadows(lightGroup)` (`GraphicsMeshInstance.castsShadows` and not the
//!   `ignoreLightShadows` group); no visibility test.
//! - Receiver (deferred.ssh `pointPS`, `RenderDeferredPointLight`):
//!   the same paraboloid uv of the light→pixel direction,
//!   uv = (0.5 + 0.5 s, 0.5 − 0.5 t), 4 taps at ±½·`shadowBluriness` in a plus
//!   (bluriness = softness 1.5 (`SetShadowSoftness`, `GraphicsMTRenderer.shadowSoftness`) / the
//!   map's width, so ±0.75 texel of a full or a half map), each ¼ lit unless
//!   the stored depth < sat((d − 0.1)·0.0334448 + `shadowBias`), bias =
//!   `Engine::GetDeferredPointShadowBias` −0.0003 (Engine ctor).
//!   The result scales the light's diffuse term only.
//!
//! The gfx caster draws the point maps directly into the point array (full maps at mip 0, half maps
//! at mip 1 of its layers).
//! Its receivers match lights to maps by position and use the engine's four
//! bilinear-depth taps. A triangle crossing the light horizon is clipped per
//! vertex rather than by the engine's interpolated alpha factor.
//!
//! PORT: below ultra [`pools`] hands out half the engine's half maps (rounded up: 2 / 2 / 3 / 4 at low /
//! medium / high / very high); the lights of least screen area past them get no map, as past the engine's
//! pools. Ultra keeps the engine's 4 + 12 maps at 1024 / 512 texels instead of 2048 / 1024: a map spans at most a 30 m
//! hemisphere, and the 2048 maps cost the caster pass 0.5 ms in a busy scene.
use crate::prelude::*;
use anvil_scene::primitives::Frustum;

#[derive(Component, Clone, Copy, Debug)]
pub struct ShadowPriority(pub i32);

/// `GraphicsLight::SetShadowPriority`: does a light of this priority cast at
/// this `shadowQuality` index?
pub fn priority_casts(priority: i32, quality: u32) -> bool {
    let max = match quality {
        0 => 1,
        1 => 2,
        2 => 3,
        3 | 4 => 4,
        _ => 0,
    };
    priority > 0 && priority <= max
}

/// `Light::AddToScene`: does any light get a shadow priority at
/// this `lightingQuality` (none when low)?
pub fn lights_cast(options: Option<&gd_game_core::options::GameOptions>) -> bool {
    !matches!(
        options.and_then(|o| o.get("lightingQuality")),
        Some(gd_formats::options::Value::Quality(q)) if super::shadow::quality_index(q) == 0
    )
}

/// (full map size, full count, half count) of a quality (`GraphicsEngine::GetShadowMapSizes`; half
/// the half maps below ultra).
pub fn pools(quality: u32) -> (u32, usize, usize) {
    match quality {
        0 => (256, 1, 2),
        1 => (384, 2, 2),
        2 => (512, 3, 3),
        3 => (1024, 3, 4),
        _ => (1024, 4, 12),
    }
}

/// `GetSphereScissorRect`'s area in pixels of a sphere (camera-space centre
/// `c`: x right, y up, z forward; radius already + 1 m) for a vertical field
/// of view `fov` and a `w`×`h` viewport.
pub fn scissor_area(c: Vec3, r: f32, fov: f32, w: f32, h: f32) -> f32 {
    if c.z < -r {
        return 0.0;
    }
    if c.z < r + 1.0 {
        return w * h;
    }
    let t = (fov * 0.5).tan();
    // The tangents from the eye to the circle in one axis' plane, in NDC.
    let span = |a: f32, k: f32| -> Option<(f32, f32)> {
        let d = (a * a + c.z * c.z).sqrt();
        if d <= r {
            return None;
        }
        let phi = a.atan2(c.z);
        let delta = (r / d).asin();
        let lo = (phi - delta).tan() / k;
        let hi = (phi + delta).tan() / k;
        Some((lo.clamp(-1.0, 1.0), hi.clamp(-1.0, 1.0)))
    };
    let (Some((x0, x1)), Some((y0, y1))) = (span(c.x, t * w / h), span(c.y, t)) else {
        return w * h;
    };
    let px = ((x1 - x0) * 0.5 * w).max(0.0);
    let py = ((y1 - y0) * 0.5 * h).max(0.0);
    px * py
}

/// The engine's map assignment: `(area, key)` of the flagged lights in the
/// frame (keys in the frame's order) → (key, map width) of the lights that get a map, largest area first.
/// Sorts `areas` in place.
pub fn assign(areas: &mut [(i64, usize)], quality: u32) -> impl Iterator<Item = (usize, u32)> + '_ {
    let (size, full, half) = pools(quality);
    // Largest area first, ties in key order: stable like the engine's insertion sort for ≤ 32.
    areas.sort_unstable_by_key(|&(a, k)| (core::cmp::Reverse(a), k));
    areas
        .iter()
        .take_while(|(a, _)| *a > 0)
        .take(full + half)
        .enumerate()
        .map(move |(i, &(_, k))| (k, if i < full { size } else { size / 2 }))
}

/// `Light::AddToScene`'s frustum test: the light's sphere (position, radius)
/// meets the camera frustum.
pub fn in_view(frustum: &Frustum, pos: Vec3, range: f32) -> bool {
    frustum.intersects_sphere(pos.into(), range, true)
}
