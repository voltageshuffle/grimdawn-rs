//! The farthest visible opaque depth, read back for the sun map's receiver body.
//!
//! PORT: the sun receiver body ends at the farthest visible opaque pixel (3 frames old, +10 % + 4 m) instead of the
//! camera's far plane. The fit is tighter, so the shadows get sharper and the map holds fewer casters.
//!
//! One compute dispatch (`gd_receiver_depth.slang`): one 16×16 workgroup per block takes the minimum non-zero depth
//! of its texels (reverse Z: the farthest receiver) in a groupshared word (positive floats order like their bits) and
//! writes the block's half-precision depth into one of three host-visible ring buffers (one `Rg16Float`-style word of
//! four bytes per block, the depth in the low half). A barrier to `HOST_READ` after the dispatch and the frame's fence
//! make it readable. [`ReceiverDepth::far`] reads the slot the frame after next will overwrite. Only frames with a sun
//! map fit record ([`ReceiverDepth::invalidate`] otherwise, which also drops the results in the ring).
//!
//! Why the slot read in frame N is complete: `far` runs before `render` and reads what frame N−3 wrote. With the
//! surface's 2 frame slots, `begin_frame(N−1)` already waited for frame N−3's fence. A frame that skips `record`
//! leaves `next` alone, so the slot read stays a finished one. A result is used only while its eye is within 2 m of
//! the current one and its size matches; otherwise (startup, resize, teleport, nothing drawn) [`far`](ReceiverDepth::far)
//! gives `None` and the caller keeps the camera far plane.

use anvil_platform::string::String;

use anvil_gfx::gpu;
use anvil_scene::math::Vec3;

const BLOCK: u32 = 16;
const SLOTS: u32 = 3;
/// The eye may move this far (squared) between the frame that recorded a result and the frame that uses it.
const MAX_EYE_MOVE_SQ: f32 = 4.0;

/// The push constants of `gd_receiver_depth.slang`: the output words (one per block, row-major) and the depth view.
#[repr(C)]
#[derive(Copy, Clone)]
pub(super) struct ReceiverDepthPush {
    pub(super) out: u64,
    pub(super) depth: u32,
    pub(super) blocks_x: u32,
}

anvil_platform::unsafe_pod!(ReceiverDepthPush);

struct Slot {
    buffer: gpu::Buffer,
    eye: Vec3,
    bw: u32,
    bh: u32,
}

pub struct ReceiverDepth {
    pipeline: gpu::ComputePipeline,
    /// Block grid of the ring's buffers; `(0, 0)` before the first record.
    blocks: (u32, u32),
    ring: [Option<Slot>; SLOTS as usize],
    next: u32,
}

impl ReceiverDepth {
    pub fn new(gfx: &gpu::Device) -> Result<Self, String> {
        let shader = super::shader::get("gd_receiver_depth", &[])?;
        Ok(Self {
            pipeline: gfx.create_compute_pipeline(&gpu::ComputePipelineDescriptor {
                label: Some("anvil_gfx_receiver_depth"),
                shader,
                entry: "receiver_depth",
            }),
            blocks: (0, 0),
            ring: [None, None, None],
            next: 0,
        })
    }

    /// Reduces `scene_depth` (the opaque reverse-Z depth, sampled read-only) into this frame's ring slot.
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
        if self.blocks != (bw, bh) {
            for s in &mut self.ring {
                if let Some(s) = s.take() {
                    gfx.destroy_buffer(s.buffer);
                }
            }
            self.blocks = (bw, bh);
        }
        let slot = &mut self.ring[(self.next % SLOTS) as usize];
        let buffer = match slot.take() {
            Some(s) => s.buffer,
            None => gfx.create_buffer(&gpu::BufferDescriptor {
                label: Some("anvil_gfx_receiver_depth_readback"),
                size: u64::from(bw) * u64::from(bh) * 4,
                usage: gpu::BufferUsages::STORAGE | gpu::BufferUsages::MAP_READ,
            }),
        };
        encoder.read_barrier(core::iter::once(gfx.view_texture(scene_depth)));
        encoder.set_compute_pipeline(self.pipeline);
        encoder.push(
            0,
            &ReceiverDepthPush {
                out: gfx.buffer_address(buffer),
                depth: gfx.view_index(scene_depth),
                blocks_x: bw,
            },
        );
        encoder.dispatch(bw, bh, 1);
        encoder.buffer_barrier(gpu::BufferUse::COMPUTE_WRITE, gpu::BufferUse::HOST_READ);
        *slot = Some(Slot {
            buffer,
            eye,
            bw,
            bh,
        });
        self.next = self.next.wrapping_add(1);
    }

    /// A frame without a sun map reduces nothing: the results recorded so far no longer describe the frames ahead
    /// (a sun map that returns three frames later would read one of them), so [`Self::far`] gives `None` until
    /// the ring has been recorded afresh.
    pub fn invalidate(&mut self) {
        for slot in self.ring.iter_mut().flatten() {
            slot.bw = 0;
        }
    }

    /// The camera distance the sun's receiver body may end at, from the result three frames old, or `None` when
    /// there is no usable one. `near` is the camera's near plane (depth = near / distance).
    pub fn far(&self, gfx: &gpu::Device, eye: Vec3, near: f32) -> Option<f32> {
        let s = self.ring[(self.next % SLOTS) as usize].as_ref()?;
        if (s.bw, s.bh) != self.blocks || (s.eye - eye).length_squared() > MAX_EYE_MOVE_SQ {
            return None;
        }
        let bytes = gfx.buffer_mapped(s.buffer)?;
        // The low half of each word is the block's half depth. Normal positive halves only (bits 0x0400..0x7C00):
        // 0 = nothing drawn, subnormal = absurdly far, exponent 31 = inf / NaN. Positive halves order like their
        // bits, so the smallest is found on the bits and converted once.
        let mut min = u16::MAX;
        for px in bytes.as_chunks::<4>().0 {
            let h = u16::from_le_bytes([px[0], px[1]]);
            if (0x0400..0x7C00).contains(&h) {
                min = min.min(h);
            }
        }
        if min == u16::MAX {
            return None;
        }
        let (exp, mant) = (u32::from(min >> 10), u32::from(min & 1023));
        let d = f32::from_bits(((exp + 112) << 23) | (mant << 13));
        Some(near / d * 1.1 + 4.0)
    }
}
