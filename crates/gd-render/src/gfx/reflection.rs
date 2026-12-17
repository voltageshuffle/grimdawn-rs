//! Planar water reflection target and mirrored view for the gfx frame graph.
//! The scene is rendered into a transparent [`WIDTH`]-wide (512) target, at the window aspect,
//! with reverse-Z depth. The mirrored view clips geometry below the water plane;
//! its negative determinant reverses winding, so the scene pipelines must invert
//! culling for this pass. Water samples the target in main-screen coordinates through its bindless index
//! (`Device::view_index`, the shared linear clamp sampler).
//! Engine.dll:
//! - `Water::AddToScene` gives a layer / path a reflection
//!   plane only when its `surfaceParams.z` (the lighting blend, `p[7]`) > 0.
//! - `GraphicsMTRenderer::BuildReflections`: `reflectionQuality`
//!   (`quality[3]`) 0 = off. The reflection scene is rendered by a camera mirrored
//!   across the water plane: `GraphicsMTRenderer::ReflectViewMatrix` reflects the view matrix across the
//!   plane (per column `c' = c − 2n(n·c)`, the translation column `+ d`), then
//!   negates one basis column (the handedness flip, so the mirrored image samples
//!   correctly). The reflection is clipped at the water plane and the casters are
//!   cut at 64 m (ultra: the far plane) by `Camera::GetMinFrustum`.
//! - The reflection target is a FIXED 512×512 (`GraphicsMTRenderer::ReflectionViewport` viewport,
//!   `RenderReflection` creates the surface at the viewport size).
//!   The quality does NOT size it: it sets the reflection scene's content flags
//!   (`GraphicsScene.contentFlags`: medium 0x408, high 0x40A, very high 0x60A, ultra 0x61A; the main
//!   scene is 0x7FF) which select what reflects, and the caster distance. The bits the renderables
//!   test: 0x1 terrain (`TerrainRenderInterface::RenderGround`), 0x2 grass (`TerrainPatch::RenderGrass`),
//!   0x8 actors (`Actor::ShouldRenderForScene`), 0x10 particles (`Emitter::AddToScene`), 0x20 decals
//!   (`Decal::AddToScene`), 0x400 every mesh (`GraphicsMeshInstance::RenderPass`); 0x200 is tested
//!   nowhere in Engine.dll. So every enabled quality reflects the meshes and actors (monsters
//!   included), high adds the grass, ultra the particles; the terrain and decals never reflect.
//! - `reflectionStyle` (every mesh): `base × (sat(N·L)·sun + hemisphere ambient)`,
//!   alpha `base.a`, clipped at the water plane — no point lights, shadows,
//!   specular or glow. `reflectPS` then samples the target at the water pixel's
//!   screen uv (+ the bump distortion) and blends it over the sky reflection.
//!
//! PORT: below very high ([`throttled`]) the reflection redraws every [`INTERVAL`]th frame (and whenever the
//! plane or quality changes); the water samples the last image in between. Very high and ultra redraw it every frame.
//! The port also draws the terrain into the reflection (the engine never does).
//!
//! Features: `reflection-half-res` makes the target [`WIDTH`] 256 wide; `reflection-no-terrain` draws no terrain into
//! it (the engine's content flags), the world pass then clears the target and depth.

use anvil_gfx::gpu;
use anvil_gfx::view::{GfxView, ViewUniform};
use anvil_scene::math::{Mat4, Vec4};
use gd_formats::options::Opt;

pub const WIDTH: u32 = if cfg!(feature = "reflection-half-res") {
    256
} else {
    512
};
pub const INTERVAL: u32 = 2;

/// Does reflection quality `quality` ([`option_quality`]) redraw only every [`INTERVAL`]th frame?
#[inline]
pub const fn throttled(quality: u32) -> bool {
    quality < 3
}

pub fn option_quality(options: &gd_game_core::options::GameOptions) -> u32 {
    crate::render::shadow::quality_index(options.quality(Opt::ReflectionQuality))
}

pub struct ReflectionTarget {
    pub color: gpu::Texture,
    pub view: gpu::TextureView,
    pub depth: gpu::Texture,
    pub depth_view: gpu::TextureView,
    pub height: u32,
}

impl ReflectionTarget {
    pub fn new(
        gfx: &gpu::Device,
        window_width: u32,
        window_height: u32,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Self {
        let height = ((WIDTH as u64 * window_height.max(1) as u64 / window_width.max(1) as u64)
            as u32)
            .max(1);
        let size = gpu::Extent3d {
            width: WIDTH,
            height,
            depth_or_array_layers: 1,
        };
        let color = gfx.create_texture(&gpu::TextureDescriptor {
            label: Some("gd_reflection_color"),
            size,
            mip_level_count: 1,
            format,
            usage: gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING,
        });
        let view = gfx.create_view(color, &Default::default());
        let depth = gfx.create_texture(&gpu::TextureDescriptor {
            label: Some("gd_reflection_depth"),
            size,
            mip_level_count: 1,
            format: depth_format,
            usage: gpu::TextureUsages::RENDER_ATTACHMENT,
        });
        let depth_view = gfx.create_view(depth, &Default::default());
        Self {
            color,
            view,
            depth,
            depth_view,
            height,
        }
    }

    /// The textures go, and their views with them.
    pub fn destroy(&self, gfx: &gpu::Device) {
        gfx.destroy_texture(self.color);
        gfx.destroy_texture(self.depth);
    }

    /// Clear before drawing a reflected scene, or on disabling reflections so
    /// water cannot sample a previous scene. Depth uses the main view's reverse Z.
    pub fn clear(&self, encoder: &mut gpu::CommandEncoder) {
        let _pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[],
            colors: &[gpu::Attachment {
                view: self.view,
                load: gpu::Load::Clear([0.0; 4]),
                store: true,
            }],
            depth: Some(gpu::DepthAttachment {
                view: self.depth_view,
                load: gpu::Load::Clear(0.0),
                store: true,
                read_only: false,
            }),
        });
    }
}

/// Mirror the main camera across y=height, and replace the reverse-Z near plane
/// by that water plane. Returns None if the plane would make the projection degenerate.
pub fn reflected_view(main: &ViewUniform, height: f32, target_height: u32) -> Option<GfxView> {
    let mut mirror = Mat4::IDENTITY;
    mirror.y_axis.y = -1.0;
    mirror.w_axis.y = 2.0 * height;
    let world_from_view = mirror * main.world_from_view;
    let plane_world = Vec4::new(0.0, 1.0, 0.0, -height);
    let plane = world_from_view.transpose() * plane_world;
    // An oblique near plane through the eye makes the projection singular.
    if !plane.is_finite() || plane.w.abs() <= 1e-6 {
        return None;
    }
    let mut projection = main.clip_from_view;
    // Reverse-Z keeps z <= w; choose the opposite (z=0) clip corner and
    // replace row 2 by row 3 minus the scaled view-space plane.
    let corner = Vec4::new(
        if plane.x >= 0.0 { 1.0 } else { -1.0 },
        if plane.y >= 0.0 { 1.0 } else { -1.0 },
        0.0,
        1.0,
    );
    let q = projection.inverse() * corner;
    let denom = plane.dot(q);
    if !denom.is_finite() || denom <= 1e-6 {
        return None;
    }
    let c = plane / denom;
    projection.x_axis.z = projection.x_axis.w - c.x;
    projection.y_axis.z = projection.y_axis.w - c.y;
    projection.z_axis.z = projection.z_axis.w - c.z;
    projection.w_axis.z = projection.w_axis.w - c.w;
    Some(GfxView::new(
        world_from_view,
        projection,
        Vec4::new(0.0, 0.0, WIDTH as f32, target_height as f32),
        3.3333333,
        main.rig,
    ))
}
