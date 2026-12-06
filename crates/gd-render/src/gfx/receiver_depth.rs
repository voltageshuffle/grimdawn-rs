//! The farthest visible opaque depth, read back for the sun map's receiver body.
//!
//! PORT: the sun receiver body ends at the farthest visible opaque pixel (3 frames old, +10 % + 4 m) instead of the
//! camera's far plane. The fit is tighter, so the shadows get sharper and the map holds fewer casters.
//!
//! A fullscreen pass (`gd_post_bloom.slang receiver_depth`) reduces each 16×16 block of the opaque scene depth copy
//! to its minimum non-zero depth (reverse Z: the farthest receiver) into a small `Rg16Float` target, which is copied
//! into one of three `MAP_READ` buffers. [`ReceiverDepth::far`] reads the slot the frame after next will overwrite.
//!
//! Why the slot read in frame N is complete: `far` runs before `render` and reads what frame N−3 wrote. With the
//! surface's 2 frame slots, `begin_frame(N−1)` already waited for frame N−3's fence. A frame that skips `record`
//! leaves `next` alone, so the slot read stays a finished one. A result is used only while its eye is within 2 m of
//! the current one and its size matches; otherwise (startup, resize, teleport, nothing drawn) [`far`](Self::far)
//! gives `None` and the caller keeps the camera far plane.

use alloc::string::String;

use anvil_gfx::device::GfxDevice;
use anvil_gfx::gpu;
use anvil_gfx::pipeline;
use anvil_scene::math::Vec3;

use super::post::{PostPush, draw_pass};

const BLOCK: u32 = 16;
const SLOTS: u32 = 3;
/// The eye may move this far (squared) between the frame that recorded a result and the frame that uses it.
const MAX_EYE_MOVE_SQ: f32 = 4.0;

struct Target {
    texture: gpu::Texture,
    view: gpu::TextureView,
    bw: u32,
    bh: u32,
}

struct Slot {
    buffer: gpu::Buffer,
    eye: Vec3,
    bw: u32,
    bh: u32,
}

pub struct ReceiverDepth {
    pipeline: gpu::RenderPipeline,
    target: Option<Target>,
    ring: [Option<Slot>; SLOTS as usize],
    next: u32,
}

impl ReceiverDepth {
    pub fn new(gfx: &GfxDevice) -> Result<Self, String> {
        let shader = super::shader::get("gd_post_bloom", &[])?;
        let pipeline = pipeline::create(
            gfx,
            "anvil_gfx_receiver_depth",
            shader,
            "vertex",
            Some("receiver_depth"),
            &[],
            &[Some(gpu::ColorTargetState {
                format: gpu::TextureFormat::Rg16Float,
                blend: None,
                write_mask: gpu::ColorWrites::ALL,
            })],
            None,
            gpu::PrimitiveState {
                topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
                cull_mode: gpu::vk::CullModeFlags::NONE,
                ..Default::default()
            },
        );
        Ok(Self {
            pipeline,
            target: None,
            ring: [None, None, None],
            next: 0,
        })
    }

    /// Reduces `scene_depth` (the opaque reverse-Z copy) into this frame's ring slot.
    pub fn record(
        &mut self,
        gfx: &GfxDevice,
        encoder: &mut gpu::CommandEncoder,
        scene_depth: &gpu::TextureView,
        width: u32,
        height: u32,
        eye: Vec3,
    ) {
        let (bw, bh) = (width.div_ceil(BLOCK).max(1), height.div_ceil(BLOCK).max(1));
        if self
            .target
            .as_ref()
            .is_none_or(|t| t.bw != bw || t.bh != bh)
        {
            let texture = gfx.device.create_texture(&gpu::TextureDescriptor {
                label: Some("anvil_gfx_receiver_depth"),
                size: gpu::Extent3d {
                    width: bw,
                    height: bh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                format: gpu::TextureFormat::Rg16Float,
                usage: gpu::TextureUsages::RENDER_ATTACHMENT
                    | gpu::TextureUsages::TEXTURE_BINDING
                    | gpu::TextureUsages::COPY_SRC,
            });
            let view = texture.create_view(&gpu::TextureViewDescriptor::default());
            self.target = Some(Target {
                texture,
                view,
                bw,
                bh,
            });
            self.ring = [None, None, None];
        }
        let t = self.target.as_ref().unwrap();
        draw_pass(
            encoder,
            &self.pipeline,
            &PostPush {
                depth: scene_depth.index(),
                smp: gpu::SAMPLER_LINEAR_CLAMP,
                ..bytemuck::Zeroable::zeroed()
            },
            &[scene_depth.texture()],
            &t.view,
        );
        let slot = &mut self.ring[(self.next % SLOTS) as usize];
        let buffer = match slot.take() {
            Some(s) => s.buffer,
            None => gfx.device.create_buffer(&gpu::BufferDescriptor {
                label: Some("anvil_gfx_receiver_depth_readback"),
                size: u64::from(bw) * u64::from(bh) * 4,
                usage: gpu::BufferUsages::COPY_DST | gpu::BufferUsages::MAP_READ,
            }),
        };
        encoder.copy_texture_to_buffer(&t.texture, &buffer, bw * 4);
        *slot = Some(Slot {
            buffer,
            eye,
            bw,
            bh,
        });
        self.next = self.next.wrapping_add(1);
    }

    /// The camera distance the sun's receiver body may end at, from the result three frames old, or `None` when
    /// there is no usable one. `near` is the camera's near plane (depth = near / distance).
    pub fn far(&self, eye: Vec3, near: f32) -> Option<f32> {
        let t = self.target.as_ref()?;
        let s = self.ring[(self.next % SLOTS) as usize].as_ref()?;
        if s.bw != t.bw || s.bh != t.bh || (s.eye - eye).length_squared() > MAX_EYE_MOVE_SQ {
            return None;
        }
        let bytes = s.buffer.mapped()?;
        let mut d = 0.0f32;
        // Rg16Float texels: the R half is the first two bytes of each four.
        for px in bytes.as_chunks::<4>().0 {
            let h = u16::from_le_bytes([px[0], px[1]]);
            let (exp, mant) = ((h >> 10) & 31, u32::from(h & 1023));
            // Normal positive halves only: 0 = nothing drawn, subnormal = absurdly far, 31 = inf / NaN.
            if h & 0x8000 == 0 && exp != 0 && exp != 31 {
                let v = f32::from_bits(((u32::from(exp) + 112) << 23) | (mant << 13));
                if d == 0.0 || v < d {
                    d = v;
                }
            }
        }
        (d > 0.0).then_some(near / d * 1.1 + 4.0)
    }
}
