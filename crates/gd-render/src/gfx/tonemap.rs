//! The HDR finish pass: the float scene target ([`HDR_FORMAT`]) copied onto the UNORM
//! swapchain. The drawers light in gamma space with values above 1 (`env[4].x` clamps at 65504,
//! the float16 max). With `hdrLighting` on, the engine's tonemapPS curve is applied; otherwise
//! the copy clamps to the UNORM range. Bloom / enhancement run after it, in [`post`](super::post).
//!
//! One fullscreen triangle, no vertex buffers; the HDR texture is read through its bindless index (`TonemapPush`).
//!
//! Feature `aa-fxaa-fast`: `TonemapPass::record_luma` writes the frame's luma to alpha too, for the frame the fast
//! FXAA reads when no grade pass runs before it ([`post`](super::post)).

use anvil_gfx::gpu;
use anvil_gfx::pipeline;

/// The HDR scene format: float16 keeps the lit values above 1 (the engine's `MAIN_FORMAT`).
#[cfg(not(feature = "hdr-r11g11b10"))]
pub const HDR_FORMAT: gpu::TextureFormat = gpu::TextureFormat::Rgba16Float;
/// Feature `hdr-r11g11b10`: the scene and reflection targets in 4-byte unsigned float (half the bytes of
/// Rgba16Float in every pass that reads or writes them; 6/6/5-bit mantissas, no alpha, so a blend reading destination
/// alpha sees 1 and negative values clamp to 0). The glow view keeps its own format (its alpha is the outline mask).
#[cfg(feature = "hdr-r11g11b10")]
pub const HDR_FORMAT: gpu::TextureFormat = gpu::TextureFormat::Rg11b10Float;

#[repr(C)]
#[derive(Copy, Clone)]
pub(super) struct TonemapPush {
    pub(super) hdr: u32,
    pub(super) smp: u32,
    pub(super) enabled: u32,
}

anvil_platform::unsafe_pod!(TonemapPush);

pub struct TonemapPass {
    pipeline: gpu::RenderPipeline,
    #[cfg(feature = "aa-fxaa-fast")]
    luma: gpu::RenderPipeline,
}

impl TonemapPass {
    pub fn new(
        gfx: &gpu::Device,
        swapchain_format: gpu::TextureFormat,
    ) -> Result<Self, anvil_platform::string::String> {
        let shader = super::shader::get("gd_tonemap", &[])?;
        let target = [Some(gpu::ColorTargetState {
            format: swapchain_format,
            blend: None,
            write_mask: gpu::ColorWrites::ALL,
        })];
        let make = |label: &str, entry: &str| {
            pipeline::create(
                gfx,
                label,
                shader,
                "vertex",
                Some(entry),
                &[],
                &target,
                None,
                gpu::PrimitiveState {
                    topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
                    cull_mode: gpu::vk::CullModeFlags::NONE,
                    ..Default::default()
                },
            )
        };
        Ok(Self {
            pipeline: make("anvil_gfx_tonemap", "fragment"),
            #[cfg(feature = "aa-fxaa-fast")]
            luma: make("anvil_gfx_tonemap_luma", "fragment_luma"),
        })
    }

    pub fn record(
        &self,
        gfx: &gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        hdr_view: gpu::TextureView,
        target: gpu::TextureView,
        enabled: bool,
    ) {
        self.record_with(self.pipeline, gfx, encoder, hdr_view, target, enabled);
    }

    /// [`record`](Self::record) with the frame's luma in alpha.
    #[cfg(feature = "aa-fxaa-fast")]
    pub fn record_luma(
        &self,
        gfx: &gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        hdr_view: gpu::TextureView,
        target: gpu::TextureView,
        enabled: bool,
    ) {
        self.record_with(self.luma, gfx, encoder, hdr_view, target, enabled);
    }

    fn record_with(
        &self,
        pipeline: gpu::RenderPipeline,
        gfx: &gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        hdr_view: gpu::TextureView,
        target: gpu::TextureView,
        enabled: bool,
    ) {
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[gfx.view_texture(hdr_view)],
            colors: &[gpu::Attachment {
                view: target,
                load: gpu::Load::DontCare,
                store: true,
            }],
            depth: None,
        });
        pass.set_pipeline(pipeline);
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
