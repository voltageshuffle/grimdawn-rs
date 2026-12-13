//! Weather billboards and the CPU-built beam, lightning and trail ribbons. The caller collects
//! visible draws in transparent order and provides the scene depth for soft weather (the pass holds it read-only).
//! Weather's particle buffer is CPU-authoritative: it reaches the shaders through the frame's `ShaderBufferFrame`
//! address, and each draw is one [`WeatherDraw`] record in the frame arena (draw `i` is `firstInstance` `i`).
use alloc::vec::Vec;
use anvil_ecs::component::Component;
use anvil_scene::assets::{AssetId, Assets, Handle};
use anvil_scene::image::Image;
use anvil_scene::math::{Mat4, Vec3, Vec4};
use anvil_scene::mesh::Mesh;

use super::state;
use anvil_gfx::buffer::{ShaderBuffer, ShaderBufferFrame};
use anvil_gfx::gpu;
use anvil_gfx::mesh::{GpuMeshes, vertex_layout};
use anvil_gfx::pipeline;
use anvil_gfx::texture::GpuTextures;
use anvil_gfx::view::{ViewAddrs, ViewUniform};

/// The simulation's material asset, shared with the renderer without reversing crate layering.
#[derive(Debug, Clone)]
pub struct WeatherMaterial {
    /// x: directional; y: soft particle.
    pub params: Vec4,
    pub texture: Handle<Image>,
    pub particles: Handle<ShaderBuffer>,
    pub additive: bool,
    pub order: u32,
}

#[derive(Component)]
pub struct Ribbon;

/// A ribbon's look: its texture, a tint and whether it blends additively (else alpha).
#[derive(Debug, Clone)]
pub struct RibbonMaterial {
    pub texture: Option<Handle<Image>>,
    /// In the renderer's gamma-space convention.
    pub tint: Vec4,
    pub additive: bool,
}

impl RibbonMaterial {
    pub fn new(texture: Option<Handle<Image>>, additive: bool) -> Self {
        Self {
            texture,
            tint: Vec4::ONE,
            additive,
        }
    }

    pub fn linear_tint(rgb: Vec3) -> Vec4 {
        let c = anvil_scene::color::Color::linear_rgb(rgb.x, rgb.y, rgb.z).to_srgba();
        Vec4::new(c.red, c.green, c.blue, 1.0)
    }
}

pub struct Draw {
    pub mesh: AssetId<Mesh>,
    pub texture: AssetId<Image>,
    pub world_from_local: Mat4,
    /// Ribbon material tint, in the renderer's gamma-space convention.
    /// Weather ignores this field.
    pub tint: Vec4,
    pub additive: bool,
    /// None for a ribbon. Weather buffers contain a count header and three vec4s per particle.
    pub weather: Option<Weather>,
}
#[derive(Clone, Copy)]
pub struct Weather {
    pub particles: AssetId<ShaderBuffer>,
    pub directional: bool,
    pub soft: bool,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct WeatherPush {
    pub(super) view: u64,
    pub(super) draws: u64,
    pub(super) scene_depth: u32,
    pub(super) _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct WeatherDraw {
    pub(super) world_from_local: Mat4,
    /// x: directional weather.
    pub(super) flags: Vec4,
    pub(super) tint: Vec4,
    pub(super) particles: u64,
    pub(super) image: u32,
    pub(super) smp: u32,
}

/// All blend, weather/ribbon, soft and depth-convention variants.
pub struct Pipelines {
    pipelines: Vec<gpu::RenderPipeline>,
}
fn variant(weather: bool, additive: bool, soft: bool, reverse: bool) -> usize {
    (weather as usize)
        | ((additive as usize) << 1)
        | ((soft as usize) << 2)
        | ((reverse as usize) << 3)
}
impl Pipelines {
    pub fn new(
        gfx: &gpu::Device,
        format: gpu::TextureFormat,
        depth_format: gpu::TextureFormat,
    ) -> Result<Self, alloc::string::String> {
        let shader = super::shader::get("gd_weather_ribbon", &[])?;
        let mut pipelines = Vec::with_capacity(16);
        for i in 0..16 {
            let weather = i & 1 != 0;
            let additive = i & 2 != 0;
            let soft = i & 4 != 0;
            let reverse = i & 8 != 0;
            let dst = if additive {
                gpu::vk::BlendFactor::ONE
            } else {
                gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA
            };
            let targets = state::target(
                format,
                Some(state::blend(
                    gpu::vk::BlendFactor::SRC_ALPHA,
                    dst,
                    state::KEEP_ALPHA,
                )),
            );
            let compare = if reverse {
                gpu::vk::CompareOp::GREATER_OR_EQUAL
            } else {
                gpu::vk::CompareOp::LESS_OR_EQUAL
            };
            let depth = state::depth(depth_format, compare, false);
            pipelines.push(pipeline::create(
                gfx,
                "gd_weather_ribbon",
                shader,
                if weather {
                    "weather_vertex"
                } else {
                    "ribbon_vertex"
                },
                Some(if soft { "fragment_soft" } else { "fragment" }),
                &[vertex_layout()],
                &targets,
                Some(depth),
                gpu::PrimitiveState::default(),
            ));
        }
        Ok(Self { pipelines })
    }
}

struct Recorded {
    mesh: AssetId<Mesh>,
    variant: usize,
    indices: u32,
}

#[derive(Default)]
pub struct Frame {
    records: Vec<WeatherDraw>,
    draws: Vec<Recorded>,
    push: Option<WeatherPush>,
    depth_read: Option<gpu::Texture>,
}
impl Frame {
    /// Prepare after mesh/texture upload and after the simulation filled the weather buffers.
    #[allow(clippy::too_many_arguments)] // engine system params / bundled query tuples
    pub fn prepare(
        &mut self,
        gfx: &gpu::Device,
        addrs: ViewAddrs,
        view: &ViewUniform,
        draws: &[Draw],
        meshes: &GpuMeshes,
        textures: &mut GpuTextures,
        buffers: &Assets<ShaderBuffer>,
        shader_buffers: &mut ShaderBufferFrame,
        arena: &mut gpu::FrameArena,
        scene_depth: gpu::TextureView,
    ) {
        self.draws.clear();
        self.records.clear();
        self.push = None;
        self.depth_read = None;
        let reverse = view.clip_from_view.z_axis.z == 0.0;
        for draw in draws {
            // The shader samples one 2D picture: a flipbook shows its first frame.
            let (Some(mesh), Some(image)) = (
                meshes.get(draw.mesh),
                textures.first_layer_view(gfx, draw.texture),
            ) else {
                continue;
            };
            let sampler_index = textures
                .get(draw.texture)
                .expect("first_layer_view found it")
                .sampler_index;
            let (particles, count) = if let Some(weather) = draw.weather {
                let Some(data) = buffers
                    .get(weather.particles)
                    .and_then(|b| b.cast_slice::<[f32; 4]>())
                else {
                    continue;
                };
                if data.is_empty() {
                    continue;
                }
                let count = data[0][0].to_bits().min(((data.len() - 1) / 3) as u32);
                if count == 0 {
                    continue;
                }
                (
                    shader_buffers.address(arena, buffers, weather.particles),
                    count.saturating_mul(6).min(mesh.index_count),
                )
            } else {
                (0, mesh.index_count)
            };
            let soft = draw.weather.is_some_and(|w| w.soft);
            if soft && self.depth_read.is_none() {
                self.depth_read = Some(gfx.view_texture(scene_depth));
            }
            self.records.push(WeatherDraw {
                world_from_local: draw.world_from_local,
                flags: Vec4::new(
                    draw.weather.is_some_and(|w| w.directional) as u8 as f32,
                    0.0,
                    0.0,
                    0.0,
                ),
                tint: draw.tint,
                particles,
                image: gfx.view_index(image),
                smp: sampler_index,
            });
            self.draws.push(Recorded {
                mesh: draw.mesh,
                variant: variant(draw.weather.is_some(), draw.additive, soft, reverse),
                indices: count,
            });
        }
        if self.records.is_empty() {
            return;
        }
        self.push = Some(WeatherPush {
            view: addrs.view,
            draws: arena.push_slice(&self.records).address,
            scene_depth: gfx.view_index(scene_depth),
            _pad: 0,
        });
    }

    /// Whether [`Self::record`] draws nothing.
    pub fn is_empty(&self) -> bool {
        self.push.is_none() || self.draws.is_empty()
    }

    /// The scene depth the soft draws sample (a read of the pass that records them).
    pub fn depth_read(&self) -> Option<gpu::Texture> {
        self.depth_read
    }

    /// The ribbons' draws into `pass` (a read-only-depth overlay pass, [`state::begin_overlay`]).
    pub fn record(
        &self,
        pass: &mut gpu::RenderPass<'_>,
        pipelines: &Pipelines,
        meshes: &GpuMeshes,
    ) {
        let Some(push) = &self.push else { return };
        let mut pushed = false;
        for (i, draw) in self.draws.iter().enumerate() {
            let Some(mesh) = meshes.get(draw.mesh) else {
                continue;
            };
            pass.set_pipeline(pipelines.pipelines[draw.variant]);
            if !pushed {
                pass.push(0, push);
                pushed = true;
            }
            pass.set_vertex_buffer(0, mesh.vertex_buffer.range(0));
            pass.set_index_buffer(mesh.index_buffer.range(0), mesh.index_format);
            pass.draw_indexed(0..draw.indices, 0, i as u32..i as u32 + 1);
        }
    }
}
