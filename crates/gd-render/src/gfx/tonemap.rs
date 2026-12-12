//! The HDR finish pass: the float scene target ([`HDR_FORMAT`]) copied onto the UNORM
//! swapchain. The drawers light in gamma space with values above 1 (env[4].x clamps at 65504,
//! the float16 max). With `hdrLighting` on, the engine's tonemapPS curve is applied; otherwise
//! the copy clamps to the UNORM range. Bloom / enhancement run after it, in [`post`](super::post).
//!
//! One fullscreen triangle, no vertex buffers; the HDR texture is read through its bindless index (`TonemapPush`).

use anvil_gfx::gpu;
use anvil_gfx::pipeline;

/// The HDR scene format: float16 keeps the lit values above 1 (the engine's `MAIN_FORMAT`).
pub const HDR_FORMAT: gpu::TextureFormat = gpu::TextureFormat::Rgba16Float;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct TonemapPush {
    pub(super) hdr: u32,
    pub(super) smp: u32,
    pub(super) enabled: u32,
}

pub struct TonemapPass {
    pipeline: gpu::RenderPipeline,
}

impl TonemapPass {
    pub fn new(
        gfx: &gpu::Device,
        swapchain_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_tonemap", &[])?;
        let target = [Some(gpu::ColorTargetState {
            format: swapchain_format,
            blend: None,
            write_mask: gpu::ColorWrites::ALL,
        })];
        let pipeline = pipeline::create(
            gfx,
            "anvil_gfx_tonemap",
            shader,
            "vertex",
            Some("fragment"),
            &[],
            &target,
            None,
            gpu::PrimitiveState {
                topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
                cull_mode: gpu::vk::CullModeFlags::NONE,
                ..Default::default()
            },
        );
        Ok(Self { pipeline })
    }

    pub fn record(
        &self,
        gfx: &gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        hdr_view: gpu::TextureView,
        swapchain_view: gpu::TextureView,
        enabled: bool,
    ) {
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[gfx.view_texture(hdr_view)],
            colors: &[gpu::Attachment {
                view: swapchain_view,
                load: gpu::Load::DontCare,
                store: true,
            }],
            depth: None,
        });
        pass.set_pipeline(self.pipeline);
        pass.push(
            0,
            &TonemapPush {
                hdr: gfx.view_index(hdr_view),
                smp: gpu::SAMPLER_LINEAR_CLAMP,
                enabled: u32::from(enabled),
            },
        );
        pass.draw(0..3, 0..1);
    }
}

pub fn hdr_target(gfx: &gpu::Device, width: u32, height: u32) -> (gpu::Texture, gpu::TextureView) {
    // The first world pass clears the full HDR target before tonemapping reads it.
    super::state::texture_undefined(
        gfx,
        "anvil_gfx_hdr",
        width,
        height,
        HDR_FORMAT,
        gpu::TextureUsages::RENDER_ATTACHMENT
            | gpu::TextureUsages::TEXTURE_BINDING
            | gpu::TextureUsages::COPY_SRC,
    )
}
