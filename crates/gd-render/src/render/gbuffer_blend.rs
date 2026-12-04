//! The blended draws the engine makes into its G-buffer: the terrain patches, the decals' base layer and the grass
//! fringe.
//!
//! Engine.dll `GraphicsDeferredRenderer::RenderFinalScene`: the `deferred` technique of
//! every shader is drawn into the G-buffer before the lights and `ApplySSAO`, so its pixels are lit and occluded like
//! the ground under them. Blended ones among them: terrainpatch*.ssh `deferred` (sort 1050, a `TerrainDecoration`'s
//! painted terrain over its mesh; SrcAlpha / OneMinusSrcAlpha, DepthWrite false, DepthFunc
//! LessEqual), decal_*.ssh `deferred` (sort 2000; SrcAlpha / OneMinusSrcAlpha,
//! DepthWrite false, DepthFunc LessEqual: blended over the terrain's albedo before lighting)
//! and grass.ssh `deferred` (sort 3001, after the opaque `deferredBase` 3000;
//! SrcAlpha / OneMinusSrcAlpha, no DepthWrite state so the D3D default, on, DepthFunc Less). The glow layer of a decal
//! is not part of it (it goes to the glow, after `ApplySSAO`), nor are the forward passes (water, blended meshes,
//! effects).
//!
//! Here: the [`GBufferBlend`] tag marks those meshes (patches, decals, then the fringe, as their sort values); the gfx
//! driver draws each kind after the opaque pass and before SSAO, with the blend and depth states of its pass
//! unchanged. So SSAO darkens them, and its depth input holds the fringe (it writes depth) but not the patches or
//! decals (no depth write), as in the engine. The glow view keeps them in its transparent pass (no SSAO there).
//! PORT: the port lights each patch / decal / fringe pixel itself
//! and blends the lit colour (linear, equivalent to blending the albedo for the same light; a patch's own normals
//! are lit before the blend instead of blended).
use crate::prelude::*;

#[derive(Component, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum GBufferBlend {
    TerrainPatch,
    Decal,
    GrassFringe,
}
