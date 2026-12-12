//! The gfx layer's shadow receiver uniform: the sun's LiSPSM map plus the point lights'
//! paraboloid layers, as the `gd_shadow.slang` samplers read them.
//!
//! The caster pass ([`super::shadow_cast`]) renders the sun LiSPSM map + point paraboloids into
//! the two depth textures of [`ShadowViews`] and fills [`ShadowInputs`]; the CPU halves it calls
//! stay: the sun's LiSPSM matrix solve (`render/shadow.rs`) and the point lights' shadow tags
//! (`render/point_shadow.rs`).
//!
//! The receiver uniform ([`ShadowInputs::upload`], read by `gd_shadow.slang`):
//! `[0]` = (sun enabled, texel size, 0, 0); `[1..5]` = the sun's clip_from_world;
//! `[17 + 2i]` / `[18 + 2i]` = env light i's (position, layer) / (blur, mip level, 0, 0),
//! layer −1 = no map. A point map is layer `layer` at mip `level` of the point array.
//! The point entries are matched to the env buffer's lights by position (the env list is sorted
//! by distance — only the position joins them).

use alloc::vec::Vec;

use anvil_ecs::prelude::*;
use anvil_scene::math::{Mat4, Vec3};

use anvil_gfx::gpu;

const MAX_LIGHTS: usize = 64;
/// `[0]` head + 16 matrix + 2 per light.
const SHADOW_VECS: usize = 17 + 2 * MAX_LIGHTS;

/// The receiver views (bindless) and the textures behind them (a pass lists them in its `reads`).
#[derive(Clone, Copy)]
pub struct ShadowViews {
    pub sun: gpu::TextureView,
    pub points: gpu::TextureView,
    pub sun_texture: gpu::Texture,
    pub points_texture: gpu::Texture,
}

#[derive(Clone, Copy)]
pub struct ShadowPoint {
    pub pos: Vec3,
    pub layer: u32,
    pub level: u32,
    pub width: u32,
}

/// This frame's shadow state. Empty until the caster pass fills it (every receiver reads lit).
#[derive(Resource, Default, Clone)]
pub struct ShadowInputs {
    /// The caster's maps are bound ([`super::shadow_cast::ShadowCaster::views`]); otherwise the null maps.
    pub maps: bool,
    /// The sun's LiSPSM map: clip-from-world, tap offset (½·shadowBluriness in map UV).
    pub sun: Option<(Mat4, f32)>,
    pub points: Vec<ShadowPoint>,
}

impl ShadowInputs {
    /// Pushes the receiver record into the frame arena against `env` (the env rows) and returns its device
    /// address. Lights past the env list or without a map read layer −1 (lit); no sun map disables the sun taps.
    pub fn upload(&self, arena: &mut gpu::FrameArena, env: &[[f32; 4]]) -> u64 {
        let mut v = [[0.0f32; 4]; SHADOW_VECS];
        if let Some((clip, texel)) = self.sun {
            v[0] = [1.0, texel, 0.0, 0.0];
            v[1..5].copy_from_slice(&clip.to_cols_array_2d());
        }
        let n = env.get(3).map_or(0, |e| e[3] as usize).min(MAX_LIGHTS);
        for i in 0..n {
            let lp = env[5 + 2 * i];
            let pos = Vec3::new(lp[0], lp[1], lp[2]);
            let (layer, level, blur) = self
                .points
                .iter()
                .find(|p| (p.pos - pos).abs().max_element() < 1e-3)
                .map_or((-1.0, 0.0, 0.0), |p| {
                    (
                        p.layer as f32,
                        p.level as f32,
                        crate::render::shadow::SHADOW_SOFTNESS / p.width as f32,
                    )
                });
            v[17 + 2 * i] = [lp[0], lp[1], lp[2], layer];
            v[18 + 2 * i] = [blur, level, 0.0, 0.0];
        }
        for i in n..MAX_LIGHTS {
            v[17 + 2 * i] = [0.0, 0.0, 0.0, -1.0];
        }
        arena.push_slice(&v).address
    }
}

impl ShadowViews {
    /// A 1×1 depth array in both slots, for drawers that never sample shadows (the offscreen
    /// dolls: their world shader imports `gd_shadow`, so the bindings must exist; the doll path
    /// returns before any tap) and for frames without a map. One texture backs both slots.
    pub fn null(gfx: &gpu::Device) -> Self {
        let texture = gfx.create_texture(&gpu::TextureDescriptor {
            label: Some("anvil_gfx_null_shadow"),
            size: gpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            format: gpu::TextureFormat::Depth32Float,
            usage: gpu::TextureUsages::TEXTURE_BINDING,
        });
        let view = gfx.create_view(
            texture,
            &gpu::TextureViewDescriptor {
                dimension: Some(gpu::TextureViewDimension::D2Array),
                ..Default::default()
            },
        );
        Self {
            sun: view,
            points: view,
            sun_texture: texture,
            points_texture: texture,
        }
    }

    pub fn reads(&self) -> [gpu::Texture; 2] {
        [self.sun_texture, self.points_texture]
    }
}
