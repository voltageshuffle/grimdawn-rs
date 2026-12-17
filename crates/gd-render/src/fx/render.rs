//! Particle billboards: per emitter one storage buffer ([`fill_buffer`]) rewritten every frame (grow-only
//! power-of-two capacity) and a shared static quad mesh ([`quad_mesh`]), expanded on the GPU by a port of the
//! `particle*.ssh` vertex shader (the gfx drawer, [`crate::gfx::fx`]). PORT: the engine rewrites a dynamic vertex buffer.
//! The buffer is filled straight into the asset's storage (no intermediate copy); the draw entity's bounds come from
//! [`half_extents`] in the simulation's parallel pass.
//!
//! Feature `fx-instanced-quads`: an emitter's mesh is one quad whatever its capacity ([`quad_mesh`]`(1)`); the
//! drawer instances a 4-vertex strip per live particle instead of indexing the cap-sized mesh.
//!
//! Per particle (`Emitter::RenderPass`): centre, 4 corners uv
//! (0,0)(1,0)(1,1)(0,1), "dir" = (up or velocity, stretch), params = (rotation
//! rad, half-size, speed·[stretch>0.01], frame), colour; indices (2,1,0, 0,3,2).
//! Slots past the header's count are collapsed by the shader.
use super::sim::Particle;
use crate::prelude::*;
use anvil_gfx::buffer::ShaderBuffer;
use anvil_scene::image::TextureViewDimension;
use anvil_scene::mesh::Indices;
use gd_formats::pfx::Blend;

#[derive(Clone)]
pub struct ParticleMaterial {
    /// x: `orientVertically` (`bools[10]`); distortion (`particledistort*`): y `screenTextureScale`, z 1 =
    /// `particledistortadditive`.
    pub params: Vec4,
    /// Flipbook frames as array layers (UNORM: blended in gamma space).
    pub texture: Handle<Image>,
    /// The emitter's particles (see [`fill_buffer`]).
    pub particles: Handle<ShaderBuffer>,
    pub blend: Blend,
    /// The effect record permits soft rendering and this emitter has a soft shader variant.
    pub soft: bool,
    /// Shader sort order (`Emitter::sort_order`) and emitter index: the queue is sorted by the shader order first,
    /// then distance, then the emitter's place in its effect.
    /// `GraphicsMTRenderer::RenderScenePasses`: the scene passes (sort orders 0-8999, particles included) are
    /// merge-sorted (stable, `GraphicsMTRenderer::MergeSortPasses` / `ComparePasses`) by sort order, then shader,
    /// style, light and texture pointer; no distance (only the 10000-11000 transparency passes are sorted far to
    /// near). PORT: within one sort order the engine's draw order follows pointer values and collection order, which
    /// a port cannot reproduce; back to front stands in.
    pub sort: u32,
    pub order: u32,
}

const VEC4S_PER_PARTICLE: usize = 4;

pub const MIN_CAPACITY: usize = 16;

pub fn buffer_bytes(cap: usize) -> u64 {
    ((1 + cap * VEC4S_PER_PARTICLE) * 16) as u64
}

/// Static quad mesh for `cap` particles: the vertex shader reads the particle
/// from the emitter's storage buffer, so the mesh never changes. POSITION is
/// all zero (the mesh's AABB centre, which transparent meshes sort by, is
/// the entity origin = the effect origin) and UV_0 = (particle index, corner
/// 0..3 = (0,0)(1,0)(1,1)(0,1)); indices (2,1,0, 0,3,2) as in the engine.
pub fn quad_mesh(cap: usize) -> Mesh {
    let mut uv = Vec::with_capacity(cap * 4);
    let mut idx = Vec::with_capacity(cap * 6);
    for i in 0..cap {
        for corner in 0..4 {
            uv.push([i as f32, corner as f32]);
        }
        let b = (i * 4) as u32;
        idx.extend_from_slice(&[b + 2, b + 1, b, b, b + 3, b + 2]);
    }
    Mesh {
        positions: vec![[0.0f32; 3]; cap * 4],
        uv0: uv,
        indices: Indices::U32(idx),
        ..Mesh::new()
    }
}

/// Replaces `buffer`'s contents with the emitter buffer: a header vec4 (x = particle
/// count as u32 bits), then per particle (positions relative to `anchor`, the
/// effect origin in the emitter's frame, which is the draw entity's origin):
/// [centre, half-size], [dir (up or velocity), stretch], [rotation rad,
/// `speed·[stretch>0.01], frame, 0]`, `[colour]`. `velocity_aligned` = `bools[2]`:
/// D is the velocity and the rotation is dropped (`Emitter::RenderPass`).
pub fn fill_buffer(
    buffer: &mut ShaderBuffer,
    particles: &[Particle],
    velocity_aligned: bool,
    anchor: Vec3,
) {
    /// Particles built on the stack per append to the asset.
    const RUN: usize = 32;
    buffer.clear();
    buffer.extend_from_slice(&[[f32::from_bits(particles.len() as u32), 0.0, 0.0, 0.0]]);
    let mut run = [[[0.0f32; 4]; VEC4S_PER_PARTICLE]; RUN];
    for chunk in particles.chunks(RUN) {
        for (out, p) in run.iter_mut().zip(chunk) {
            let speed = if p.stretch > 0.01 {
                p.vel.length()
            } else {
                0.0
            };
            let (d, rot) = if velocity_aligned {
                (p.vel, 0.0)
            } else {
                (Vec3::Y, p.rotation.to_radians())
            };
            let c = p.pos - anchor;
            *out = [
                [c.x, c.y, c.z, p.size],
                [d.x, d.y, d.z, p.stretch],
                [rot, speed, p.frame as f32, 0.0],
                p.color.to_array(),
            ];
        }
        buffer.extend_from_slice(&run[..chunk.len()]);
    }
}

/// Half extents of an origin-centred box holding every particle's quad, in the
/// draw entity's local space (positions relative to `anchor`, as in [`fill_buffer`]).
/// Centred on the origin so the transparent sort centre stays the effect origin
/// (see [`quad_mesh`]). Each quad is bounded by a sphere of `size · (2 + stretch·speed)`
/// (the shader's corner reach for any facing: `U`, `V` unit, `V` scaled by
/// `1 + stretch·speed`), padded 25 %.
pub fn half_extents(particles: &[Particle], anchor: Vec3) -> Vec3 {
    let mut ext = Vec3::ZERO;
    for p in particles {
        let stretch = if p.stretch > 0.01 {
            p.stretch * p.vel.length()
        } else {
            0.0
        };
        let reach = p.size.abs() * (2.0 + stretch.abs()) * 1.25;
        ext = ext.max((p.pos - anchor).abs() + reach);
    }
    ext
}

/// `.tex` → 2D array image, one layer per flipbook frame. From the first frame that does not match frame 0's
/// size / format / mip count on, the frames are dropped.
pub fn flipbook_image(tex: gd_formats::tex::Tex) -> anvil_platform::error::Result<(Image, u32)> {
    let mut frames = tex.frames.into_iter();
    let mut first = crate::textures::dds_to_image(frames.next().expect("a TEX has a frame"))?;
    let mut data = first.data.take().unwrap_or_default();
    let mut layers = 1;
    for f in frames {
        let img = crate::textures::dds_to_image(f)?;
        if img.size() != first.size()
            || img.format != first.format
            || img.mip_levels != first.mip_levels
        {
            break;
        }
        data.extend_from_slice(img.data.as_deref().unwrap_or_default());
        layers += 1;
    }
    let mut img = Image::layered(
        first.width,
        first.height,
        layers,
        first.mip_levels,
        first.format,
        data,
    );
    img.view = TextureViewDimension::D2Array;
    img.sampler = first.sampler;
    Ok((img, layers))
}
