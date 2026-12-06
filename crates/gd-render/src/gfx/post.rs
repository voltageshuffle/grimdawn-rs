//! The gfx post chain (`GraphicsMTRenderer::RenderPostEffects`; CPU-side reference in `crate::render::post`):
//! deferred SSAO and fog, bloom, enhancement, depth of field and FXAA around the
//! [`TonemapPass`](super::tonemap::TonemapPass) finish, plus the distortion sample pass.
//!
//! Pass order (the engine's): SSAO multiplies the opaque HDR scene, then fog
//! blends over the scene before glow and distortion; the drawers leave gamma-space lit color in the float HDR
//! target → distortion (`RenderPostObjects`: the frame copy refracted by the
//! `postObjectRenderStyle` / `postRenderStyle` passes) → optional tonemap (`PerformTonemapping`,
//! tonemapPS with `hdrLighting`) / UNORM copy → bloom (`HotBlurFrameBuffer`:
//! extractHot 256², the 8-tap blur into 256 × 128 then 128², composited One / One) →
//! enhancement (enhance.ssh) + colour-blind remap → depth of field (downsample.ssh
//! `normal` into a half-size blur, depthoffield.ssh lerp by linear view depth) → FXAA
//! (fxaa.ssh from a full-size frame copy) → the UI over the gamma values.
//!
//! PORT: bloom / enhancement / DoF / FXAA run after the HDR finish, as in the engine: they read the finished frame
//! (values in [0, 1]), copied into an owned temporary of the swapchain's format (the engine's format-2 frame copy),
//! and work on gamma bytes there. The engine's 512² bloom frame copy is skipped (the extract taps sample the frame
//! copy at the same points with the same bilinear filter). The fullscreen gamma ramp (`GammaOut::gamma_ramp`,
//! exclusive fullscreen only) stays in the render layer's final `ui_to_linear` pass, after the UI.
//!
//! The distortion producer is [`gfx::distort`](super::distort): it hands [`PostChain::record_distort`] the resolved
//! refracted frame (`None` = skipped); see `gd_post_distort.slang`.
//!
//! One fullscreen triangle per pass, no vertex buffers; every pass pushes a [`PostPush`] (textures by bindless index,
//! [`PostSettings`] / [`SceneEffects`] by arena address, pushed once per frame and only when the grade / DoF or
//! AO / fog passes run). Bloom temporaries are the engine's fixed sizes (256², 256 × 128, 128²); the full-size and
//! half-size temporaries and SSAO's three half-size raw-UNORM targets are recreated on resize inside
//! [`PostChain::record`]. Fog and SSAO sample the opaque reverse-Z depth copy.

use alloc::string::String;

use anvil_gfx::device::GfxDevice;
use anvil_gfx::gpu;
use anvil_gfx::pipeline;
use anvil_gfx::shader::Shader;

/// The chain's per-frame [`GammaOut`](crate::render::post::GammaOut) fields packed as eight vec4 rows (scalar
/// layout, matches `gd_post_common.slang`'s `PostSettings`).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PostSettings {
    /// 1 − a, ½ / a, saturation, 1 = bloom on (`GammaOut::bloom`).
    pub bloom: [f32; 4],
    /// x: blur gain (`GammaOut::bloom_gain`).
    pub bloom_gain: [f32; 4],
    /// brightness, contrast, shader saturation (−saturation), 1 = enhancement on.
    pub adjust: [f32; 4],
    /// rgb tint, w unused.
    pub tint: [f32; 4],
    /// dofDistance, dofRange, `clip_from_view[3][2]` (the view-depth scale), 1 = on.
    pub dof: [f32; 4],
    /// Colour-blind remap rows; `remap_r[3]` = 1 on.
    pub remap_r: [f32; 4],
    pub remap_g: [f32; 4],
    pub remap_b: [f32; 4],
}

impl PostSettings {
    /// Pack from the option-gated [`GammaOut`](crate::render::post::GammaOut) and the view's `clip_from_view`
    /// (`[3][2]` = the near plane of the infinite reverse-Z perspective: the DoF view-depth scale).
    pub fn from_gamma_out(
        g: &crate::render::post::GammaOut,
        clip_from_view: anvil_scene::math::Mat4,
    ) -> Self {
        Self {
            bloom: g.bloom.to_array(),
            bloom_gain: g.bloom_gain.to_array(),
            adjust: g.adjust.to_array(),
            tint: g.tint.to_array(),
            dof: [g.dof.x, g.dof.y, clip_from_view.w_axis.z, g.dof.w],
            remap_r: g.remap_r.to_array(),
            remap_g: g.remap_g.to_array(),
            remap_b: g.remap_b.to_array(),
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SceneEffects {
    pub world_from_clip: [[f32; 4]; 4],
    pub fog_color: [f32; 4],
    pub depth_fog: [f32; 4],
    pub height_fog: [f32; 4],
    pub ao: [f32; 4],
    pub depth_scale: [f32; 4],
}

impl SceneEffects {
    pub fn ao_on(&self) -> bool {
        self.ao[0] > 0.5 && self.ao[3] > 0.0
    }

    pub fn fog_on(&self) -> bool {
        self.fog_color[3] > 0.5
    }

    /// `world_from_clip` reconstructs world height; `clip_from_view` supplies
    /// the infinite reverse-Z near-plane scale used to reconstruct view depth.
    pub fn from_gamma_out(
        g: &crate::render::post::GammaOut,
        world_from_clip: anvil_scene::math::Mat4,
        clip_from_view: anvil_scene::math::Mat4,
    ) -> Self {
        Self {
            world_from_clip: world_from_clip.to_cols_array_2d(),
            fog_color: g.fog_color.to_array(),
            depth_fog: g.depth_fog.to_array(),
            height_fog: g.height_fog.to_array(),
            ao: g.ao.to_array(),
            depth_scale: [clip_from_view.w_axis.z, 0.0, 0.0, 0.0],
        }
    }
}

pub struct PostFrame<'a> {
    /// The finished frame on the swapchain (needs `COPY_SRC`), copied into the chain's temporary first.
    pub out_texture: &'a gpu::Texture,
    pub out_view: &'a gpu::TextureView,
    /// The scene depth (`textureLoad`, reverse-Z; nothing drawn = 0). `None` skips the
    /// depth of field — the driver's depth target needs `TEXTURE_BINDING` to supply it.
    pub depth_view: Option<&'a gpu::TextureView>,
    pub settings: &'a PostSettings,
    /// The `fxaa` option (`SetFXAAEnabled`; always deferred here, so the option alone).
    pub fxaa: bool,
}

/// The push constants of the `gd_post_*.slang` passes. Unused texture indices are 0, unused pointers 0.
#[repr(C)]
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct PostPush {
    pub(super) settings: u64,
    pub(super) scene: u64,
    pub(super) src: u32,
    pub(super) aux: u32,
    pub(super) depth: u32,
    pub(super) blur: u32,
    pub(super) smp: u32,
    pub(super) _pad: u32,
}

impl PostPush {
    fn new() -> Self {
        Self {
            settings: 0,
            scene: 0,
            src: 0,
            aux: 0,
            depth: 0,
            blur: 0,
            smp: gpu::SAMPLER_LINEAR_CLAMP,
            _pad: 0,
        }
    }

    fn src(src: &gpu::TextureView) -> Self {
        Self {
            src: src.index(),
            ..Self::new()
        }
    }
}

pub struct PostChain {
    distort: gpu::RenderPipeline,
    fog: gpu::RenderPipeline,
    ao_create: gpu::RenderPipeline,
    ao_blur_v: gpu::RenderPipeline,
    ao_blur_h: gpu::RenderPipeline,
    ao_apply: gpu::RenderPipeline,
    extract: gpu::RenderPipeline,
    blur_v: gpu::RenderPipeline,
    blur_h: gpu::RenderPipeline,
    downsample: gpu::RenderPipeline,
    /// finish / depth_of_field into the FXAA frame copy or the swapchain, FXAA into the
    /// swapchain (all the swapchain's format).
    finish: gpu::RenderPipeline,
    dof: gpu::RenderPipeline,
    fxaa: gpu::RenderPipeline,
    ldr_format: gpu::TextureFormat,
    targets: Option<PostTargets>,
}

struct PostTargets {
    width: u32,
    height: u32,
    /// The tonemapped frame copy, raw UNORM (the engine's format-2 frame copy).
    frame: Target,
    dof_blur: Target,
    /// The full-size copy FXAA reads (the chain's finish writes it directly).
    fxaa_frame: Target,
    /// 256² extractHot result.
    bloom_hot: Target,
    /// 256 × 128 vertical blur.
    bloom_v: Target,
    /// 128² horizontal blur (the composite's source).
    bloom_h: Target,
    ao: Target,
    ao_v: Target,
    ao_h: Target,
}

struct Target {
    texture: gpu::Texture,
    view: gpu::TextureView,
}

impl PostChain {
    /// Build the chain's pipelines. `hdr_format` is the scene target's format (the
    /// distortion pass writes it), `out_format` the swapchain's (the last pass writes it).
    pub fn new(
        gfx: &GfxDevice,
        hdr_format: gpu::TextureFormat,
        out_format: gpu::TextureFormat,
    ) -> Result<Self, String> {
        let ldr_format = out_format;
        let bloom_shader = super::shader::get("gd_post_bloom", &[])?;
        let finish_shader = super::shader::get("gd_post_finish", &[])?;
        let fxaa_shader = super::shader::get("gd_post_fxaa", &[])?;
        let distort_shader = super::shader::get("gd_post_distort", &[])?;
        let raw = color_targets(ldr_format);
        let hdr = color_targets(hdr_format);
        let make = |label: &str,
                    shader: &Shader,
                    entry: &str,
                    target: [Option<gpu::ColorTargetState>; 1]| {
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
        let distort = make("anvil_gfx_post_distort", distort_shader, "fragment", hdr);
        let mut fog_target = hdr;
        fog_target[0].as_mut().unwrap().blend = Some(gpu::BlendState {
            color: gpu::BlendComponent {
                src_factor: gpu::vk::BlendFactor::SRC_ALPHA,
                dst_factor: gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
                operation: gpu::vk::BlendOp::ADD,
            },
            alpha: gpu::BlendComponent {
                src_factor: gpu::vk::BlendFactor::ZERO,
                dst_factor: gpu::vk::BlendFactor::ONE,
                operation: gpu::vk::BlendOp::ADD,
            },
        });
        let mut ao_target = hdr;
        ao_target[0].as_mut().unwrap().blend = Some(gpu::BlendState {
            color: gpu::BlendComponent {
                src_factor: gpu::vk::BlendFactor::DST_COLOR,
                dst_factor: gpu::vk::BlendFactor::ZERO,
                operation: gpu::vk::BlendOp::ADD,
            },
            alpha: gpu::BlendComponent {
                src_factor: gpu::vk::BlendFactor::ZERO,
                dst_factor: gpu::vk::BlendFactor::ONE,
                operation: gpu::vk::BlendOp::ADD,
            },
        });
        Ok(Self {
            distort,
            fog: make("anvil_gfx_post_fog", bloom_shader, "fog", fog_target),
            ao_create: make("anvil_gfx_post_ao_create", bloom_shader, "ao_create", raw),
            ao_blur_v: make("anvil_gfx_post_ao_blur_v", bloom_shader, "ao_blur_v", raw),
            ao_blur_h: make("anvil_gfx_post_ao_blur_h", bloom_shader, "ao_blur_h", raw),
            ao_apply: make(
                "anvil_gfx_post_ao_apply",
                bloom_shader,
                "ao_apply",
                ao_target,
            ),
            extract: make("anvil_gfx_post_extract", bloom_shader, "extract_hot", raw),
            blur_v: make("anvil_gfx_post_blur_v", bloom_shader, "blur_v", raw),
            blur_h: make("anvil_gfx_post_blur_h", bloom_shader, "blur_h", raw),
            downsample: make(
                "anvil_gfx_post_downsample",
                finish_shader,
                "downsample",
                raw,
            ),
            finish: make("anvil_gfx_post_finish", finish_shader, "finish", raw),
            dof: make("anvil_gfx_post_dof", finish_shader, "depth_of_field", raw),
            fxaa: make("anvil_gfx_post_fxaa", fxaa_shader, "fxaa", raw),
            ldr_format,
            targets: None,
        })
    }

    /// Push `settings` into the frame arena for [`record_ao`](Self::record_ao) and
    /// [`record_fog`](Self::record_fog), once per frame; 0 when neither runs.
    pub fn push_scene(arena: &mut gpu::FrameArena, settings: &SceneEffects) -> u64 {
        if settings.ao_on() || settings.fog_on() {
            arena.push(settings)
        } else {
            0
        }
    }

    /// Apply SSAO to the opaque HDR scene, using its sampled reverse-Z depth.
    /// Call after the opaque depth copy and before transparent draws. `scene` is
    /// [`push_scene`](Self::push_scene)'s address.
    #[allow(clippy::too_many_arguments)]
    pub fn record_ao(
        &mut self,
        gfx: &GfxDevice,
        encoder: &mut gpu::CommandEncoder,
        depth: &gpu::TextureView,
        hdr: &gpu::TextureView,
        width: u32,
        height: u32,
        settings: &SceneEffects,
        scene: u64,
    ) {
        if !settings.ao_on() {
            return;
        }
        debug_assert!(scene != 0);
        let (width, height) = (width.max(1), height.max(1));
        if self
            .targets
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height)
        {
            self.targets = Some(PostTargets::new(gfx, self.ldr_format, width, height));
        }
        let t = self.targets.as_ref().unwrap();
        draw_pass(
            encoder,
            &self.ao_create,
            &PostPush {
                scene,
                depth: depth.index(),
                ..PostPush::new()
            },
            &[depth.texture()],
            &t.ao.view,
        );
        draw_pass(
            encoder,
            &self.ao_blur_v,
            &PostPush::src(&t.ao.view),
            &[&t.ao.texture],
            &t.ao_v.view,
        );
        draw_pass(
            encoder,
            &self.ao_blur_h,
            &PostPush::src(&t.ao_v.view),
            &[&t.ao_v.texture],
            &t.ao_h.view,
        );
        blend_pass(
            encoder,
            &self.ao_apply,
            &PostPush::src(&t.ao_h.view),
            &[&t.ao_h.texture],
            hdr,
        );
    }

    /// Blend fog over the scene after transparent draws, before scene glow.
    /// The depth must be a sampleable copy of the opaque reverse-Z depth. `scene` is
    /// [`push_scene`](Self::push_scene)'s address.
    pub fn record_fog(
        &self,
        encoder: &mut gpu::CommandEncoder,
        depth: &gpu::TextureView,
        hdr: &gpu::TextureView,
        settings: &SceneEffects,
        scene: u64,
    ) {
        if !settings.fog_on() {
            return;
        }
        debug_assert!(scene != 0);
        blend_pass(
            encoder,
            &self.fog,
            &PostPush {
                scene,
                depth: depth.index(),
                ..PostPush::new()
            },
            &[depth.texture()],
            hdr,
        );
    }

    /// The distortion sample pass (`RenderPostObjects`), before the tonemap: replaces the HDR frame with the
    /// refracted one from [`gfx::distort`](super::distort); `None` skips it.
    pub fn record_distort(
        &self,
        encoder: &mut gpu::CommandEncoder,
        distort_view: Option<&gpu::TextureView>,
        hdr_view: &gpu::TextureView,
    ) {
        let Some(src) = distort_view else { return };
        draw_pass(
            encoder,
            &self.distort,
            &PostPush::src(src),
            &[src.texture()],
            hdr_view,
        );
    }

    /// Record the chain after [`TonemapPass::record`](super::tonemap::TonemapPass::record),
    /// before the UI: copy the tonemapped frame into the raw-UNORM temporary, then
    /// bloom → enhancement + remap → depth of field → FXAA as the settings enable them.
    /// The last active pass writes `out_view`; with everything off the chain records
    /// nothing and the tonemap output stands.
    pub fn record(
        &mut self,
        gfx: &GfxDevice,
        encoder: &mut gpu::CommandEncoder,
        arena: &mut gpu::FrameArena,
        frame: &PostFrame<'_>,
    ) {
        let s = frame.settings;
        let bloom_on = s.bloom[3] > 0.5;
        let grade_on = bloom_on || s.adjust[3] > 0.5 || s.remap_r[3] > 0.5;
        let dof_on = s.dof[3] > 0.5 && frame.depth_view.is_some();
        if !grade_on && !dof_on && !frame.fxaa {
            return;
        }
        let (width, height) = (
            frame.out_texture.width().max(1),
            frame.out_texture.height().max(1),
        );
        if self
            .targets
            .as_ref()
            .is_none_or(|t| t.width != width || t.height != height)
        {
            self.targets = Some(PostTargets::new(gfx, self.ldr_format, width, height));
        }
        let t = self.targets.as_ref().unwrap();
        let copy = |encoder: &mut gpu::CommandEncoder, dst: &gpu::Texture| {
            encoder.copy_texture(
                frame.out_texture,
                dst,
                0,
                gpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
        };
        if grade_on || dof_on {
            let settings = arena.push(s);
            let with = |src: &gpu::TextureView| PostPush {
                settings,
                ..PostPush::src(src)
            };
            // The engine's frame copy: the tone-mapped back buffer into the format-2 temporary.
            copy(encoder, &t.frame.texture);
            if bloom_on {
                draw_pass(
                    encoder,
                    &self.extract,
                    &with(&t.frame.view),
                    &[&t.frame.texture],
                    &t.bloom_hot.view,
                );
                draw_pass(
                    encoder,
                    &self.blur_v,
                    &with(&t.bloom_hot.view),
                    &[&t.bloom_hot.texture],
                    &t.bloom_v.view,
                );
                draw_pass(
                    encoder,
                    &self.blur_h,
                    &with(&t.bloom_v.view),
                    &[&t.bloom_v.texture],
                    &t.bloom_h.view,
                );
            }
            // The composite's source when bloom ran; any texture otherwise (the
            // branch is off in the shader).
            let aux = if bloom_on { &t.bloom_h } else { &t.frame };
            // The finish writes the FXAA frame copy directly when FXAA follows (the
            // engine copies the frame; here the last pass renders into the copy).
            let dst = if frame.fxaa {
                &t.fxaa_frame.view
            } else {
                frame.out_view
            };
            let grade = PostPush {
                aux: aux.view.index(),
                ..with(&t.frame.view)
            };
            if let Some(depth) = frame.depth_view.filter(|_| dof_on) {
                draw_pass(
                    encoder,
                    &self.downsample,
                    &grade,
                    &[&t.frame.texture, &aux.texture],
                    &t.dof_blur.view,
                );
                draw_pass(
                    encoder,
                    &self.dof,
                    &PostPush {
                        depth: depth.index(),
                        blur: t.dof_blur.view.index(),
                        ..grade
                    },
                    &[
                        &t.frame.texture,
                        &aux.texture,
                        depth.texture(),
                        &t.dof_blur.texture,
                    ],
                    dst,
                );
            } else if grade_on {
                draw_pass(
                    encoder,
                    &self.finish,
                    &grade,
                    &[&t.frame.texture, &aux.texture],
                    dst,
                );
            }
        } else {
            copy(encoder, &t.fxaa_frame.texture);
        }
        if frame.fxaa {
            draw_pass(
                encoder,
                &self.fxaa,
                &PostPush::src(&t.fxaa_frame.view),
                &[&t.fxaa_frame.texture],
                frame.out_view,
            );
        }
    }
}

impl PostTargets {
    fn new(gfx: &GfxDevice, format: gpu::TextureFormat, width: u32, height: u32) -> Self {
        let tex = |label: &'static str, w: u32, h: u32| -> Target {
            let texture = gfx.device.create_texture(&gpu::TextureDescriptor {
                label: Some(label),
                size: gpu::Extent3d {
                    width: w.max(1),
                    height: h.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                format,
                usage: gpu::TextureUsages::RENDER_ATTACHMENT
                    | gpu::TextureUsages::TEXTURE_BINDING
                    | gpu::TextureUsages::COPY_DST,
            });
            let view = texture.create_view(&gpu::TextureViewDescriptor::default());
            Target { texture, view }
        };
        Self {
            width,
            height,
            frame: tex("anvil_gfx_post_frame", width, height),
            dof_blur: tex("anvil_gfx_post_dof_blur", width / 2, height / 2),
            fxaa_frame: tex("anvil_gfx_post_fxaa_frame", width, height),
            bloom_hot: tex("anvil_gfx_post_bloom_hot", 256, 256),
            bloom_v: tex("anvil_gfx_post_bloom_v", 256, 128),
            bloom_h: tex("anvil_gfx_post_bloom_h", 128, 128),
            ao: tex("anvil_gfx_post_ao", width / 2, height / 2),
            ao_v: tex("anvil_gfx_post_ao_v", width / 2, height / 2),
            ao_h: tex("anvil_gfx_post_ao_h", width / 2, height / 2),
        }
    }
}

fn color_targets(format: gpu::TextureFormat) -> [Option<gpu::ColorTargetState>; 1] {
    [Some(gpu::ColorTargetState {
        format,
        blend: None,
        write_mask: gpu::ColorWrites::ALL,
    })]
}

pub(super) fn draw_pass(
    encoder: &mut gpu::CommandEncoder,
    pipeline: &gpu::RenderPipeline,
    push: &PostPush,
    reads: &[&gpu::Texture],
    target: &gpu::TextureView,
) {
    let mut pass = encoder.begin_rendering(&gpu::Rendering {
        reads,
        colors: &[gpu::Attachment {
            view: target,
            load: gpu::Load::DontCare,
            store: true,
        }],
        depth: None,
    });
    pass.set_pipeline(pipeline);
    pass.push(0, push);
    pass.draw(0..3, 0..1);
}

fn blend_pass(
    encoder: &mut gpu::CommandEncoder,
    pipeline: &gpu::RenderPipeline,
    push: &PostPush,
    reads: &[&gpu::Texture],
    target: &gpu::TextureView,
) {
    let mut pass = encoder.begin_rendering(&gpu::Rendering {
        reads,
        colors: &[gpu::Attachment {
            view: target,
            load: gpu::Load::Load,
            store: true,
        }],
        depth: None,
    });
    pass.set_pipeline(pipeline);
    pass.push(0, push);
    pass.draw(0..3, 0..1);
}
