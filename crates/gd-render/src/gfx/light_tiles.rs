//! Feature `lights-tiled`: the point lights of the main view per screen tile.
//!
//! Each world / terrain / decal draw carries the mask of the env lights whose sphere meets its bounds
//! ([`super::world::light_mask`]); a big draw (a terrain chunk, a large mesh, a ground decal) gets many lights though
//! each of its pixels is reached by few. This module builds one more 64-bit mask per 16×16 pixel tile (`TILE_SHIFT`) of the
//! main view (bit i = env light i, up to `MAX_LIGHTS` = 64), and the fragment shaders AND it with the draw's mask
//! (`gd_light_tiles.slang`) before they walk the bits. A light adds nothing outside its sphere, so a pixel's lights
//! are exactly the lights whose sphere's screen bound covers its tile, and the AND drops only lights that add zero.
//!
//! The builder runs on the CPU, once per frame, before the env record goes to the arena: each light's sphere
//! (`env[5 + 2i]` = position + radius) is bounded on screen by its two tangent planes per axis in the camera's view
//! space (the exact silhouette extents of a perspective projection) and its bit is set in every covered tile. A sphere
//! that reaches the near plane (the camera inside it, or cut by it) covers the whole screen; one wholly behind the
//! near plane covers nothing. There is no per-tile depth range: the opaque depth is not known before the lit pass (no
//! prepass), so a tile keeps a light that only lies beyond the surfaces it sees.
//!
//! The mask array is not a shader push: its address and the grid shape ride in the free lanes of `env[4]`
//! (`[limit, address low, address high, shape]`, the bits of the integers stored in the floats; shape = `TILE_SHIFT`
//! << 24 | tiles per row, so the shader has no copy of the tile size), so no draw carries anything new. The env record
//! is copied into the arena with that header patched ([`LightTiles::push_env`]). With no light this frame nothing is
//! built or uploaded and the address stays 0, which the shader reads as "no masks".
//! The record is shared by every view, but only the main view reads the masks: the offscreen drawers compile their
//! shaders with `GD_DOLL` (no point lights), and the reflected and glow views return before the lights.
//!
//! The grid covers the main view's target from its top left, row-major with y down like `SV_Position`; the projection
//! is the world camera's perspective (reverse-Z, infinite far, near plane distance in `clip_from_view.w_axis.z`).

use alloc::vec::Vec;

use anvil_gfx::gpu;
use anvil_gfx::view::ViewUniform;

/// Tile edge in pixels as a shift; the shader reads it from the env header.
const TILE_SHIFT: u32 = 4;

/// The per-tile masks, kept between frames for their capacity.
#[derive(Default)]
pub(super) struct LightTiles {
    /// One mask per tile, row-major (`tiles_x` per row).
    masks: Vec<u64>,
}

impl LightTiles {
    /// Builds the tile masks of `env`'s lights for the main `view` over a `width`×`height` target, uploads them and
    /// the env record (its `[4]` header patched with their address and grid shape), and returns the record's address.
    /// Without lights the record goes up as it is (header address 0).
    pub(super) fn push_env(
        &mut self,
        arena: &mut gpu::FrameArena,
        env: &[[f32; 4]],
        view: &ViewUniform,
        width: u32,
        height: u32,
    ) -> u64 {
        // The record always holds the header (`render::env::EnvGpu::to_vec4s`).
        debug_assert!(env.len() >= 5, "the env record holds its header");
        let n = env[3][3] as usize;
        debug_assert!(
            n <= 64 && env.len() >= 5 + 2 * n,
            "env holds at most 64 lights"
        );
        if n == 0 {
            debug_assert!(env[4][1..] == [0.0; 3], "the header lanes are free");
            return arena.push_slice(env).address;
        }
        let tiles_x = width.div_ceil(1 << TILE_SHIFT);
        let tiles_y = height.div_ceil(1 << TILE_SHIFT);
        debug_assert!(tiles_x < 1 << 24, "the grid width fits the shape lane");
        self.masks.clear();
        self.masks.resize((tiles_x * tiles_y) as usize, 0);
        let proj = &view.clip_from_view;
        let (scale_x, offset_x) = (proj.x_axis.x, proj.z_axis.x);
        let (scale_y, offset_y) = (proj.y_axis.y, proj.z_axis.y);
        let near = proj.w_axis.z;
        let (w, h) = (width as f32, height as f32);
        for (i, light) in env[5..5 + 2 * n].iter().step_by(2).enumerate() {
            let (c, r) = (
                view.view_from_world
                    .transform_point3(anvil_scene::math::Vec3::new(light[0], light[1], light[2])),
                light[3],
            );
            // Depth along the view direction (views look down -z).
            let d = -c.z;
            if d + r <= near {
                continue;
            }
            // Pixel bounds (x right, y down): the whole screen when the sphere reaches the near plane.
            let (x0, x1, y0, y1) = if d - r <= near {
                (0.0, w, 0.0, h)
            } else {
                let (xl, xh) = silhouette(c.x, d, r, scale_x, offset_x);
                let (yl, yh) = silhouette(c.y, d, r, scale_y, offset_y);
                (
                    (xl * 0.5 + 0.5) * w,
                    (xh * 0.5 + 0.5) * w,
                    (0.5 - yh * 0.5) * h,
                    (0.5 - yl * 0.5) * h,
                )
            };
            // One pixel of slack against rounding at the edges.
            if x1 + 1.0 < 0.0 || y1 + 1.0 < 0.0 || x0 - 1.0 >= w || y0 - 1.0 >= h {
                continue;
            }
            let tile_range = |lo: f32, hi: f32, tiles: u32| {
                let first = ((lo - 1.0).max(0.0) as u32) >> TILE_SHIFT;
                let last = ((hi + 1.0) as u32 >> TILE_SHIFT).min(tiles - 1);
                (first as usize, last as usize)
            };
            let (tx0, tx1) = tile_range(x0, x1, tiles_x);
            let (ty0, ty1) = tile_range(y0, y1, tiles_y);
            let bit = 1u64 << i;
            for ty in ty0..=ty1 {
                let row = ty * tiles_x as usize;
                for m in &mut self.masks[row + tx0..=row + tx1] {
                    *m |= bit;
                }
            }
        }
        let tiles = arena.push_slice(&self.masks).address;
        let mut header = env[4];
        header[1] = f32::from_bits(tiles as u32);
        header[2] = f32::from_bits((tiles >> 32) as u32);
        header[3] = f32::from_bits(TILE_SHIFT << 24 | tiles_x);
        let (bytes, range) = arena.alloc(size_of_val(env));
        let (head, tail) = bytes.split_at_mut(4 * 16);
        head.copy_from_slice(bytemuck::cast_slice(&env[..4]));
        tail[..16].copy_from_slice(bytemuck::bytes_of(&header));
        tail[16..size_of_val(env) - 4 * 16].copy_from_slice(bytemuck::cast_slice(&env[5..]));
        range.address
    }
}

/// The NDC interval a sphere covers along one axis: `c` its view-space centre coordinate on the axis, `d` its depth,
/// `r` its radius (`d > r`), `scale` and `offset` the projection's terms for the axis (`ndc = scale * c / d - offset`
/// for a point). The two tangent lines from the eye in the plane of the axis and the depth have slopes `t` solving
/// `(d² - r²) t² - 2 c d t + c² - r² = 0`.
#[inline]
fn silhouette(c: f32, d: f32, r: f32, scale: f32, offset: f32) -> (f32, f32) {
    let inv = 1.0 / (d * d - r * r);
    let k = r * anvil_platform::math::Float::sqrt(c * c + d * d - r * r);
    (
        scale * (c * d - k) * inv - offset,
        scale * (c * d + k) * inv - offset,
    )
}
