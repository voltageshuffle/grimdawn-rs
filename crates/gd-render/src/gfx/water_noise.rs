//! GPU generation of the water types' animated NoiseTexture targets.
//!
//! Each visible type composites its four crossfaded noise-bank octaves and converts the
//! resulting height gradient (or retains the height for lava) in one fullscreen pass. The
//! CPU state and bank are produced by `crate::water`; the target is the same GPU-only image
//! sampled by the water and lava drawers. Record this pass before either drawer samples it.
//!
//! The 80-byte octave state goes into the frame arena per target per frame and is reached through
//! `NoisePush::state`; the bank is read through its bindless index.

use anvil_gfx::device::GfxDevice;
use anvil_gfx::gpu;
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTexture;

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct NoiseState {
    pub(super) rows: [[f32; 4]; 5],
}

#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct NoisePush {
    pub(super) state: u64,
    pub(super) bank: u32,
    pub(super) smp: u32,
}

pub struct WaterNoisePass {
    pipeline: gpu::RenderPipeline,
}

impl WaterNoisePass {
    pub fn new(gfx: &GfxDevice) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_water_noise", &[])?;
        let targets = [Some(gpu::ColorTargetState {
            format: gpu::TextureFormat::Rg16Float,
            blend: None,
            write_mask: gpu::ColorWrites::ALL,
        })];
        let pipeline = pipeline::create(
            gfx,
            "anvil_gfx_water_noise",
            shader,
            "vertex",
            Some("fragment"),
            &[],
            &targets,
            None,
            gpu::PrimitiveState {
                cull_mode: gpu::vk::CullModeFlags::NONE,
                ..Default::default()
            },
        );
        Ok(Self { pipeline })
    }

    /// Record once per visible target per submission, before drawing water or lava.
    /// `state` is the initialized 80-byte ShaderBuffer belonging to this target (five float4 rows),
    /// copied into the frame arena. The bank must be the 256-layer D2Array image and target the
    /// Rg16Float render target.
    pub fn record(
        &self,
        encoder: &mut gpu::CommandEncoder,
        arena: &mut gpu::FrameArena,
        bank: &GpuTexture,
        target: &GpuTexture,
        state: &[[f32; 4]],
    ) {
        let rows: [[f32; 4]; 5] = state
            .try_into()
            .expect("water noise state must contain five vec4 rows");
        let state = arena.push(&NoiseState { rows });
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: &[],
            colors: &[gpu::Attachment {
                view: &target.view,
                load: gpu::Load::DontCare,
                store: true,
            }],
            depth: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.push(
            0,
            &NoisePush {
                state,
                bank: bank.view.index(),
                smp: bank.sampler_index,
            },
        );
        pass.draw(0..3, 0..1);
    }
}
