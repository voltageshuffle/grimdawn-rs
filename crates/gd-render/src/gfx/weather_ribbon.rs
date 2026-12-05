//! Weather billboards and the CPU-built beam, lightning and trail ribbons. The caller collects
//! visible draws in transparent order and provides the opaque scene-depth copy for soft weather.
//! Weather's particle buffer is CPU-authoritative: it reaches the shaders through the frame's `ShaderBufferFrame`
//! address, and each draw is one [`WeatherDraw`] record in the frame arena (draw `i` is `firstInstance` `i`).
use alloc::vec::Vec;
use anvil_ecs::component::Component;
use anvil_scene::assets::{AssetId, Assets, Handle};
use anvil_scene::image::Image;
use anvil_scene::math::{Mat4, Vec3, Vec4};
use anvil_scene::mesh::Mesh;

use anvil_gfx::buffer::{ShaderBuffer, ShaderBufferFrame};
use anvil_gfx::device::GfxDevice;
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
        gfx: &GfxDevice,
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
            let blend = gpu::BlendState {
                color: gpu::BlendComponent {
                    src_factor: gpu::vk::BlendFactor::SRC_ALPHA,
                    dst_factor: if additive {
                        gpu::vk::BlendFactor::ONE
                    } else {
                        gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA
                    },
                    operation: gpu::vk::BlendOp::ADD,
                },
                alpha: gpu::BlendComponent {
                    src_factor: gpu::vk::BlendFactor::ZERO,
                    dst_factor: gpu::vk::BlendFactor::ONE,
                    operation: gpu::vk::BlendOp::ADD,
                },
            };
            let targets = [Some(gpu::ColorTargetState {
                format,
                blend: Some(blend),
                write_mask: gpu::ColorWrites::ALL,
            })];
            let depth = gpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: false,
                depth_compare: if reverse {
                    gpu::vk::CompareOp::GREATER_OR_EQUAL
                } else {
                    gpu::vk::CompareOp::LESS_OR_EQUAL
                },
                bias: Default::default(),
            };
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
                gpu::PrimitiveState {
                    topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
                    cull_mode: gpu::vk::CullModeFlags::NONE,
                    ..Default::default()
                },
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

/// A slot's layer-0 2D view of its texture (flipbooks and ordinary images both expose their first layer), rebuilt
/// only when the slot's texture changes.
struct SlotImage {
    texture: gpu::Texture,
    view: gpu::TextureView,
}

#[derive(Default)]
pub struct Frame {
    records: Vec<WeatherDraw>,
    images: Vec<SlotImage>,
    draws: Vec<Recorded>,
    push: Option<WeatherPush>,
    depth_read: Option<gpu::Texture>,
}
impl Frame {
    /// Prepare after mesh/texture upload and after the simulation filled the weather buffers.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        &mut self,
        addrs: ViewAddrs,
        view: &ViewUniform,
        draws: &[Draw],
        meshes: &GpuMeshes,
        textures: &GpuTextures,
        buffers: &Assets<ShaderBuffer>,
        shader_buffers: &mut ShaderBufferFrame,
        arena: &mut gpu::FrameArena,
        scene_depth: &gpu::TextureView,
    ) {
        self.draws.clear();
        self.records.clear();
        self.push = None;
        self.depth_read = None;
        let reverse = view.clip_from_view.z_axis.z == 0.0;
        for draw in draws {
            let (Some(mesh), Some(texture)) = (meshes.get(draw.mesh), textures.get(draw.texture))
            else {
                continue;
            };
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
            let slot = self.draws.len();
            if self
                .images
                .get(slot)
                .is_none_or(|cached| cached.texture != texture.texture)
            {
                let view = texture.texture.create_view(&gpu::TextureViewDescriptor {
                    dimension: Some(gpu::TextureViewDimension::D2),
                    base_array_layer: 0,
                    array_layer_count: Some(1),
                    ..Default::default()
                });
                let cached = SlotImage {
                    texture: texture.texture.clone(),
                    view,
                };
                if slot == self.images.len() {
                    self.images.push(cached);
                } else {
                    self.images[slot] = cached;
                }
            }
            let soft = draw.weather.is_some_and(|w| w.soft);
            if soft && self.depth_read.is_none() {
                self.depth_read = Some(scene_depth.texture().clone());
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
                image: self.images[slot].view.index(),
                smp: texture.sampler_index,
            });
            self.draws.push(Recorded {
                mesh: draw.mesh,
                variant: variant(draw.weather.is_some(), draw.additive, soft, reverse),
                indices: count,
            });
        }
        self.images.truncate(self.draws.len());
        if self.records.is_empty() {
            return;
        }
        self.push = Some(WeatherPush {
            view: addrs.view,
            draws: arena.push_slice(&self.records).address,
            scene_depth: scene_depth.index(),
            _pad: 0,
        });
    }
    pub fn draw(
        &self,
        encoder: &mut gpu::CommandEncoder,
        target: &gpu::TextureView,
        depth: &gpu::TextureView,
        pipelines: &Pipelines,
        meshes: &GpuMeshes,
    ) {
        let Some(push) = &self.push else { return };
        let mut pass = encoder.begin_rendering(&gpu::Rendering {
            reads: self.depth_read.as_ref().as_slice(),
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
        let mut pushed = false;
        for (i, draw) in self.draws.iter().enumerate() {
            let Some(mesh) = meshes.get(draw.mesh) else {
                continue;
            };
            pass.set_pipeline(&pipelines.pipelines[draw.variant]);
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
