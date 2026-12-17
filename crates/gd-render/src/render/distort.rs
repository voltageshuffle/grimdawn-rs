//! Screen distortion: the `distort*.ssh` mesh shaders and `particledistort*`
//! emitters refract a copy of the finished frame.
//!
//! When: `GraphicsDeferredRenderer::RenderFinalScene` (Engine.dll): after
//! every scene pass (sort orders up to 11000: opaque,
//! decals, emissive FX, particles), the fog and the scene glow,
//! `GraphicsMTRenderer::RenderPostObjects` collects the passes of
//! the `postObjectRenderStyle` technique, copies the frame
//! (`UpdateFrameBufferCopy`, the `screenTexture` parameter,
//! `GraphicsMTRenderer.screenTexture`, set
//! by `SetShaderParamsForScene`) and draws them; then the same for
//! `postRenderStyle` (a second copy). The post effects (bloom, enhancement,
//! depth of field) come later. `screenTextureScale` is the constant
//! (1/512, 1/512) (`SetShaderParamsForScene`).
//!
//! Distort mesh shaders (DirectX11 programs):
//! the VS passes uv, uv + fract(`scrollRate`·time), uv + fract(`bumpScrollRate`·time),
//! the clip position and the view vector in the (T, −B, N) frame. The PS:
//!   n = 2·(bump(uv).rgb − ½), k = 1 + `distortion`·bump(uv_b).a·(1 − sat(n·V))
//!   screen uv = (x / (w·k), −y / (w·k))·½ + ½   (a zoom about the screen centre,
//!   strongest where the surface faces away: the bubble's rim)
//!   additive family (`distortadditive*`): rgb = screen·a + base.rgb, a = base.a
//!   tint family (`distort*`, the PS reads `tint`): rgb = screen·sat(base.rgb + 1 − tint)·a
//!   both × `blendedGlobalFadeFactor`; colour from uv and alpha from the scrolled
//!   uv, swapped by the `*colorscroll*` shaders.
//! Pass states (all of them): blend One / InvSrcAlpha, depth test LessEqual,
//! cull back, alpha write off. A mesh without a `bumpTexture` gets the shader's
//! default `/system/textures/flatbmp.tex` (flat normal, alpha 1). The `*wiggle*`
//! programs move the vertices by the foliage wind first (the object's world
//! position as offset, no ripple amplitude). Only `distortadditivestatic`
//! and `distortadditiveunusedcolorstatic` are `postObjectRenderStyle`; every
//! other distort mesh shader and both `particledistort*` are `postRenderStyle`,
//! so they refract the first group. `distortstandard*` has only a forward
//! `dLightDiffuseAmbientStyle`, which the deferred renderer never draws.
//!
//! Here: the material data ([`DistortMaterial`]) and the [`PostObjectStyle`]
//! tag; the gfx distortion drawer (`crate::gfx::distort`) reads them, copies
//! the frame per style group (entities with [`PostObjectStyle`] first) and
//! draws each group over its copy. The glow view never draws them.
//! The `*skinned*.ssh` programs (the Crucible's ghost merchants) skin the vertices by the skeleton's palette.
use super::material::PassStates;
use crate::prelude::*;

/// `screenTextureScale` (`SetShaderParamsForScene`: 0x3B000000 twice).
pub const SCREEN_TEXTURE_SCALE: f32 = 1.0 / 512.0;

#[derive(Clone, Copy)]
pub struct DistortParams {
    /// xy `scrollRate`, zw `bumpScrollRate`.
    pub scroll: Vec4,
    /// x `distortion`, y `tint`, z `blendedGlobalFadeFactor`.
    pub values: Vec4,
    /// x 1 = additive family, y 1 = colour scroll (`*colorscroll*`), z 1 = the
    /// mesh has tangents.
    pub flags: UVec4,
    pub wind: Vec4,
    pub ripple_scale: Vec4,
    pub ripple_amplitude: Vec4,
}

#[derive(Clone)]
pub struct DistortMaterial {
    pub params: DistortParams,
    pub base: Handle<Image>,
    pub bump: Handle<Image>,
    pub states: PassStates,
    pub post_object: bool,
}

/// A distortion part drawn by `postObjectRenderStyle`, before the
/// `postRenderStyle` ones and their frame copy.
pub struct PostObjectStyle;
anvil_ecs::components!(PostObjectStyle);
