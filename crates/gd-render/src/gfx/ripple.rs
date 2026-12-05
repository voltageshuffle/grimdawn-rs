//! WaterRipple.ssh on the port-owned renderer. The weather simulation owns the ripple
//! slots and material; this drawer reaches the live slots through the frame's `ShaderBufferFrame` address and
//! draws instanced quads after water, with the opaque depth loaded and no depth writes.

use alloc::vec::Vec;
use anvil_scene::assets::{AssetId, Assets};
use anvil_scene::math::Vec4;

use crate::water::RippleMaterial;
use anvil_gfx::buffer::{ShaderBuffer, ShaderBufferFrame};
use anvil_gfx::device::GfxDevice;
use anvil_gfx::gpu;
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::ViewAddrs;

const VERTICES_PER_RIPPLE: u32 = 6;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct RipplePush {
    pub(super) view: u64,
    /// The slot buffer: a header vec4 (x = count as u32 bits), then two vec4s per ripple.
    pub(super) ripples: u64,
    pub(super) params: Vec4,
    pub(super) tex: u32,
    pub(super) smp: u32,
    pub(super) _pad: [u32; 2],
}

pub struct RipplePipelines {
    pipeline: gpu::RenderPipeline,
}

impl RipplePipelines {
    pub fn new(
        gfx: &GfxDevice,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_ripple", &[])?;
        let targets = [Some(gpu::ColorTargetState {
            format,
            blend: Some(gpu::BlendState::ALPHA_BLENDING),
            write_mask: gpu::ColorWrites::ALL,
        })];
        let depth = gpu::DepthStencilState {
            format: depth_format,
            depth_write_enabled: false,
            depth_compare: gpu::vk::CompareOp::GREATER_OR_EQUAL,
            bias: Default::default(),
        };
        let pipeline = pipeline::create(
            gfx,
            "gd_ripple",
            shader,
            "vertex",
            Some("fragment"),
            &[],
            &targets,
            Some(depth),
            gpu::PrimitiveState {
                cull_mode: gpu::vk::CullModeFlags::NONE,
                ..Default::default()
            },
        );
        Ok(Self { pipeline })
    }
}

struct Draw {
    push: RipplePush,
    count: u32,
}

#[derive(Default)]
pub struct RippleFrame {
    draws: Vec<Draw>,
}

impl RippleFrame {
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        addrs: ViewAddrs,
        materials_to_draw: &[AssetId<RippleMaterial>],
        materials: &Assets<RippleMaterial>,
        buffers: &Assets<ShaderBuffer>,
        shader_buffers: &mut ShaderBufferFrame,
        arena: &mut gpu::FrameArena,
        textures: &GpuTextures,
    ) {
        self.draws.clear();
        for id in materials_to_draw {
            let Some(material) = materials.get(*id) else {
                continue;
            };
            let Some(texture) = textures.get(material.texture.id()) else {
                continue;
            };
            let Some(data) = buffers
                .get(material.ripples.id())
                .and_then(|b| b.cast_slice::<[f32; 4]>())
            else {
                continue;
            };
            let Some(header) = data.first() else { continue };
            // The shader reads `count` ripples without bounds checks: the header and its data are written together.
            let count = header[0].to_bits().min(((data.len() - 1) / 2) as u32);
            debug_assert_eq!(count, header[0].to_bits(), "ripple count exceeds its data");
            if count == 0 {
                continue;
            }
            self.draws.push(Draw {
                push: RipplePush {
                    view: addrs.view,
                    ripples: shader_buffers.address(arena, buffers, material.ripples.id()),
                    params: material.params,
                    tex: texture.view.index(),
                    smp: texture.sampler_index,
                    _pad: [0; 2],
                },
                count,
            });
        }
    }

    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: &gpu::TextureView,
        depth: &gpu::TextureView,
        pipeline: &RipplePipelines,
    ) {
        if self.draws.is_empty() {
            return;
        }
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[],
            colors: &[gpu::Attachment {
                view: target,
                load: gpu::Load::Load,
                store: true,
            }],
            depth: Some(gpu::DepthAttachment {
                view: depth,
                load: gpu::Load::Load,
                store: true,
                read_only: false,
            }),
        });
        pass.set_pipeline(&pipeline.pipeline);
        for draw in &self.draws {
            pass.push(0, &draw.push);
            pass.draw(0..VERTICES_PER_RIPPLE, 0..draw.count);
        }
    }
}
