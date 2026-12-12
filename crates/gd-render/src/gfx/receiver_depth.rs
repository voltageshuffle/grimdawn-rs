//! The farthest visible opaque depth, read back for the sun map's receiver body.
//!
//! PORT: the sun receiver body ends at the farthest visible opaque pixel (3 frames old, +10 % + 4 m) instead of the
//! camera's far plane. The fit is tighter, so the shadows get sharper and the map holds fewer casters.
//!
//! Two fullscreen passes (`gd_post_bloom.slang receiver_depth_4`, then `receiver_depth`) reduce the opaque scene
//! depth copy by 4×4 twice, so each 16×16 block becomes its minimum non-zero depth (reverse Z: the farthest
//! receiver), into a small `Rg16Float` target, which is copied into one of three `MAP_READ` buffers. The quarter-size
//! step is `Rg16Float` too: half rounding is monotonic, so the minimum of rounded depths is the rounded minimum.
//! [`ReceiverDepth::far`] reads the slot the frame after next will overwrite.
//!
//! Why the slot read in frame N is complete: `far` runs before `render` and reads what frame N−3 wrote. With the
//! surface's 2 frame slots, `begin_frame(N−1)` already waited for frame N−3's fence. A frame that skips `record`
//! leaves `next` alone, so the slot read stays a finished one. A result is used only while its eye is within 2 m of
//! the current one and its size matches; otherwise (startup, resize, teleport, nothing drawn) [`far`](Self::far)
//! gives `None` and the caller keeps the camera far plane.

use alloc::string::String;

use anvil_gfx::gpu;
use anvil_gfx::pipeline;
use anvil_scene::math::Vec3;

use super::post::{PostPush, draw_pass};
use super::state;

const BLOCK: u32 = 16;
const STEP: u32 = 4;
const SLOTS: u32 = 3;
/// The eye may move this far (squared) between the frame that recorded a result and the frame that uses it.
const MAX_EYE_MOVE_SQ: f32 = 4.0;

struct Target {
    texture: gpu::Texture,
    view: gpu::TextureView,
    quarter: gpu::Texture,
    quarter_view: gpu::TextureView,
    bw: u32,
    bh: u32,
    qw: u32,
    qh: u32,
}

struct Slot {
    buffer: gpu::Buffer,
    eye: Vec3,
    bw: u32,
    bh: u32,
}

pub struct ReceiverDepth {
    quarter: gpu::RenderPipeline,
    pipeline: gpu::RenderPipeline,
    target: Option<Target>,
    ring: [Option<Slot>; SLOTS as usize],
    next: u32,
}

impl ReceiverDepth {
    pub fn new(gfx: &gpu::Device) -> Result<Self, String> {
        let shader = super::shader::get("gd_post_bloom", &[])?;
        let make = |label: &'static str, entry: &'static str| {
            pipeline::create(
                gfx,
                label,
                shader,
                "vertex",
                Some(entry),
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
            )
        };
        Ok(Self {
            quarter: make("anvil_gfx_receiver_depth_4", "receiver_depth_4"),
            pipeline: make("anvil_gfx_receiver_depth", "receiver_depth"),
            target: None,
            ring: [None, None, None],
            next: 0,
        })
    }

    /// Reduces `scene_depth` (the opaque reverse-Z copy) into this frame's ring slot.
    pub fn record(
        &mut self,
        gfx: &gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        scene_depth: gpu::TextureView,
        width: u32,
        height: u32,
        eye: Vec3,
    ) {
        let (bw, bh) = (width.div_ceil(BLOCK).max(1), height.div_ceil(BLOCK).max(1));
        let (qw, qh) = (width.div_ceil(STEP).max(1), height.div_ceil(STEP).max(1));
        if self
            .target
            .as_ref()
            .is_none_or(|t| t.bw != bw || t.bh != bh || t.qw != qw || t.qh != qh)
        {
            let make = |label: &'static str, w: u32, h: u32, usage: gpu::TextureUsages| {
                state::texture(gfx, label, w, h, gpu::TextureFormat::Rg16Float, usage)
            };
            let (texture, view) = make(
                "anvil_gfx_receiver_depth",
                bw,
                bh,
                gpu::TextureUsages::RENDER_ATTACHMENT
                    | gpu::TextureUsages::TEXTURE_BINDING
                    | gpu::TextureUsages::COPY_SRC,
            );
            let (quarter, quarter_view) = make(
                "anvil_gfx_receiver_depth_4",
                qw,
                qh,
                gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING,
            );
            if let Some(old) = self.target.take() {
                gfx.destroy_texture(old.texture);
                gfx.destroy_texture(old.quarter);
            }
            for s in &mut self.ring {
                if let Some(s) = s.take() {
                    gfx.destroy_buffer(s.buffer);
                }
            }
            self.target = Some(Target {
                texture,
                view,
                quarter,
                quarter_view,
                bw,
                bh,
                qw,
                qh,
            });
        }
        let t = self.target.as_ref().unwrap();
        draw_pass(
            encoder,
            self.quarter,
            &PostPush {
                depth: gfx.view_index(scene_depth),
                smp: gpu::SAMPLER_LINEAR_CLAMP,
                ..bytemuck::Zeroable::zeroed()
            },
            &[gfx.view_texture(scene_depth)],
            t.quarter_view,
        );
        draw_pass(
            encoder,
            self.pipeline,
            &PostPush {
                src: gfx.view_index(t.quarter_view),
                smp: gpu::SAMPLER_LINEAR_CLAMP,
                ..bytemuck::Zeroable::zeroed()
            },
            &[t.quarter],
            t.view,
        );
        let slot = &mut self.ring[(self.next % SLOTS) as usize];
        let buffer = match slot.take() {
            Some(s) => s.buffer,
            None => gfx.create_buffer(&gpu::BufferDescriptor {
                label: Some("anvil_gfx_receiver_depth_readback"),
                size: u64::from(bw) * u64::from(bh) * 4,
                usage: gpu::BufferUsages::COPY_DST | gpu::BufferUsages::MAP_READ,
            }),
        };
        encoder.copy_texture_to_buffer(t.texture, buffer, bw * 4);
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
    pub fn far(&self, gfx: &gpu::Device, eye: Vec3, near: f32) -> Option<f32> {
        let t = self.target.as_ref()?;
        let s = self.ring[(self.next % SLOTS) as usize].as_ref()?;
        if s.bw != t.bw || s.bh != t.bh || (s.eye - eye).length_squared() > MAX_EYE_MOVE_SQ {
            return None;
        }
        let bytes = gfx.buffer_mapped(s.buffer)?;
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
