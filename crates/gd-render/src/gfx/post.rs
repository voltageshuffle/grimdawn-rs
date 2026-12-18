//! The gfx post chain (`GraphicsMTRenderer::RenderPostEffects`; CPU-side reference in `crate::render::post`):
//! deferred SSAO and fog, bloom, enhancement, depth of field and FXAA around the
//! [`TonemapPass`](super::tonemap::TonemapPass) finish.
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
//! Fog and the scene glow's composite are one blend draw (inside the overlay pass) when both run ([`PostChain::record_fog`] with a
//! [`GlowSource`]): `fog · a + glow` over the scene · (1 − a) equals the fog blend followed by the glow's One / One.
//! SSAO's targets are R8 (the occlusion is grey), and the horizontal blur runs inside the multiply into the scene
//! (`ao_apply`), so the blurred value is not rounded to 8 bits before it multiplies.
//!
//! Compile-time alternatives (Cargo features of this crate, none on by default):
//! - `aa-none`: no FXAA pass and no FXAA frame copy; the grade / DoF pass (or the tonemap) writes the swapchain.
//! - `aa-fxaa-fast`: the grade, DoF and tonemap passes that feed FXAA write the frame's luma to the alpha of its
//!   copy, and FXAA reads it and exits flat pixels at the 3.11 edge threshold (`gd_post_fxaa.slang`). Exclusive with
//!   `aa-none`.
//! - `post-merged`: no separate tonemap pass and no tonemapped frame copy when the grade or DoF runs: the bloom
//!   extract tonemaps its four taps and the grade / downsample / DoF passes read the HDR frame and tonemap per tap,
//!   so tonemap + bloom composite + grade (+ DoF) are one full-size pass. The extract averages tone-mapped taps
//!   rather than tone-mapping the bilinear tap of an 8-bit frame, and no 8-bit rounding sits between tonemap and
//!   grade.
//!
//! PORT: bloom / enhancement / DoF / FXAA run after the HDR finish, as in the engine: they read the finished frame
//! (values in [0, 1]) from an owned temporary of the swapchain's format (the engine's format-2 frame copy, which
//! the tonemap writes directly: [`PostChain::record_tonemap`]), and work on gamma bytes there. The engine's 512²
//! bloom frame copy is skipped (the extract taps sample the frame copy at the same points with the same bilinear
//! filter). No pass applies the fullscreen gamma ramp (`GammaOut::gamma_ramp`, exclusive fullscreen only).
//!
//! The distortion step is [`gfx::distort`](super::distort): it draws into the HDR frame itself, no pass here.
//!
//! One fullscreen triangle per pass, no vertex buffers; every pass pushes a [`PostPush`] (textures by bindless index,
//! [`PostSettings`] / [`SceneEffects`] by arena address, pushed once per frame and only when the grade / DoF or
//! AO / fog passes run). Bloom temporaries are the engine's fixed sizes (256², 256 × 128, 128²); the full-size and
//! half-size temporaries and SSAO's two half-size R8 targets are recreated on resize inside
//! [`PostChain::record`]. Fog and SSAO sample the scene depth (read-only from the first transparent pass on, so the
//! opaque depth stands: the passes after the opaques never write it).

use anvil_platform::string::String;

use super::state;
use anvil_gfx::gpu;
use anvil_gfx::pipeline;
use anvil_gfx::shader::Shader;

/// The chain's per-frame [`GammaOut`](crate::render::post::GammaOut) fields packed as eight vec4 rows (scalar
/// layout, matches `gd_post_common.slang`'s `PostSettings`).
#[repr(C)]
#[derive(Copy, Clone, Default)]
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

anvil_platform::unsafe_pod!(PostSettings);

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
#[derive(Copy, Clone, Default)]
pub struct SceneEffects {
    pub world_from_clip: [[f32; 4]; 4],
    pub fog_color: [f32; 4],
    pub depth_fog: [f32; 4],
    pub height_fog: [f32; 4],
    pub ao: [f32; 4],
    pub depth_scale: [f32; 4],
}

anvil_platform::unsafe_pod!(SceneEffects);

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
    /// The renderer's frame size (the HDR / depth targets' and the swapchain image's); it sizes the
    /// temporaries, the same source as [`PostChain::record_ao`]'s, so they are never rebuilt twice a frame.
    pub width: u32,
    pub height: u32,
    pub out_view: gpu::TextureView,
    /// The scene depth (`textureLoad`, reverse-Z; nothing drawn = 0). `None` skips the
    /// depth of field — the driver's depth target needs `TEXTURE_BINDING` to supply it.
    pub depth_view: Option<gpu::TextureView>,
    pub settings: &'a PostSettings,
    /// The `fxaa` option (`SetFXAAEnabled`; always deferred here, so the option alone).
    pub fxaa: bool,
    /// The HDR scene the tonemap reads, and whether the curve applies (`hdrLighting`; off: clamp to UNORM).
    pub hdr_view: gpu::TextureView,
    pub hdr_lighting: bool,
}

impl PostFrame<'_> {
    /// Whether the FXAA pass runs (never with `aa-none`).
    fn fxaa(&self) -> bool {
        cfg!(not(feature = "aa-none")) && self.fxaa
    }

    /// Which of bloom, the grade (enhancement + remap, bloom's composite) and the depth of field run.
    fn passes(&self) -> (bool, bool, bool) {
        let s = self.settings;
        let bloom_on = s.bloom[3] > 0.5;
        let grade_on = bloom_on || s.adjust[3] > 0.5 || s.remap_r[3] > 0.5;
        let dof_on = s.dof[3] > 0.5 && self.depth_view.is_some();
        (bloom_on, grade_on, dof_on)
    }
}

/// The push constants of the `gd_post_*.slang` passes. Unused texture indices are 0, unused pointers 0.
#[repr(C)]
#[derive(Copy, Clone)]
pub(super) struct PostPush {
    pub(super) settings: u64,
    pub(super) scene: u64,
    pub(super) src: u32,
    pub(super) aux: u32,
    pub(super) depth: u32,
    pub(super) blur: u32,
    pub(super) smp: u32,
    /// 1 = a pass reading the HDR frame applies the tonemap curve (`post-merged`).
    pub(super) tonemap: u32,
}

anvil_platform::unsafe_pod!(PostPush);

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
            tonemap: 0,
        }
    }

    fn src(gfx: &gpu::Device, src: gpu::TextureView) -> Self {
        Self {
            src: gfx.view_index(src),
            ..Self::new()
        }
    }
}

/// What the scene glow's composite reads: the glow target (its alpha the outline mask) and the half-size blur, each
/// as texture and bindless index ([`super::glow::GlowPass::source`]).
pub struct GlowSource {
    pub glow: gpu::Texture,
    pub glow_index: u32,
    pub blur: gpu::Texture,
    pub blur_index: u32,
}

pub struct PostChain {
    fog: gpu::RenderPipeline,
    fog_glow: gpu::RenderPipeline,
    ao_create: gpu::RenderPipeline,
    ao_blur_v: gpu::RenderPipeline,
    ao_apply: gpu::RenderPipeline,
    extract: gpu::RenderPipeline,
    blur_v: gpu::RenderPipeline,
    blur_h: gpu::RenderPipeline,
    downsample: gpu::RenderPipeline,
    /// finish / depth_of_field into the FXAA frame copy or the swapchain, FXAA into the
    /// swapchain (all the swapchain's format).
    finish: gpu::RenderPipeline,
    dof: gpu::RenderPipeline,
    /// `finish` / `dof` writing the luma to alpha, for the frame FXAA reads.
    #[cfg(feature = "aa-fxaa-fast")]
    finish_luma: gpu::RenderPipeline,
    #[cfg(feature = "aa-fxaa-fast")]
    dof_luma: gpu::RenderPipeline,
    #[cfg(not(feature = "aa-none"))]
    fxaa: gpu::RenderPipeline,
    ldr_format: gpu::TextureFormat,
    targets: Option<PostTargets>,
}

struct PostTargets {
    width: u32,
    height: u32,
    /// The tonemapped frame copy, raw UNORM (the engine's format-2 frame copy). `post-merged` has none: the grade
    /// reads the HDR frame.
    #[cfg(not(feature = "post-merged"))]
    frame: Target,
    dof_blur: Target,
    /// The full-size copy FXAA reads (the chain's finish writes it directly). `aa-none` has none.
    #[cfg(not(feature = "aa-none"))]
    fxaa_frame: Target,
    /// 256² extractHot result.
    bloom_hot: Target,
    /// 256 × 128 vertical blur.
    bloom_v: Target,
    /// 128² horizontal blur (the composite's source).
    bloom_h: Target,
    /// SSAO at half size, R8: the occlusion and its vertical blur.
    ao: Target,
    ao_v: Target,
}

struct Target {
    texture: gpu::Texture,
    view: gpu::TextureView,
}

impl PostChain {
    /// Build the chain's pipelines. `hdr_format` is the scene target's format (the
    /// fog pass writes it), `out_format` the swapchain's (the last pass writes it).
    pub fn new(
        gfx: &gpu::Device,
        hdr_format: gpu::TextureFormat,
        out_format: gpu::TextureFormat,
    ) -> Result<Self, String> {
        let ldr_format = out_format;
        let bloom_shader = super::shader::get("gd_post_bloom", &[])?;
        let finish_shader = super::shader::get("gd_post_finish", &[])?;
        #[cfg(not(feature = "aa-none"))]
        let fxaa_shader = super::shader::get("gd_post_fxaa", &[])?;
        let raw = state::target(ldr_format, None);
        let ao_raw = state::target(gpu::TextureFormat::R8Unorm, None);
        let hdr = state::target(hdr_format, None);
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
        // The fog draws inside the overlay pass (a depth attachment that is neither tested nor written).
        let make_overlay =
            |label: &str, entry: &str, target: [Option<gpu::ColorTargetState>; 1]| {
                pipeline::create(
                    gfx,
                    label,
                    bloom_shader,
                    "vertex",
                    Some(entry),
                    &[],
                    &target,
                    Some(state::depth(
                        gpu::TextureFormat::Depth32Float,
                        gpu::vk::CompareOp::ALWAYS,
                        false,
                    )),
                    gpu::PrimitiveState {
                        topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
                        cull_mode: gpu::vk::CullModeFlags::NONE,
                        ..Default::default()
                    },
                )
            };
        let keep_alpha = gpu::BlendComponent {
            src_factor: gpu::vk::BlendFactor::ZERO,
            dst_factor: gpu::vk::BlendFactor::ONE,
            operation: gpu::vk::BlendOp::ADD,
        };
        let mut fog_target = hdr;
        fog_target[0].as_mut().unwrap().blend = Some(gpu::BlendState {
            color: gpu::BlendComponent {
                src_factor: gpu::vk::BlendFactor::SRC_ALPHA,
                dst_factor: gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
                operation: gpu::vk::BlendOp::ADD,
            },
            alpha: keep_alpha,
        });
        // `fog_glow`: the fog colour premultiplied by its alpha, plus the glow.
        let mut fog_glow_target = hdr;
        fog_glow_target[0].as_mut().unwrap().blend = Some(gpu::BlendState {
            color: gpu::BlendComponent {
                src_factor: gpu::vk::BlendFactor::ONE,
                dst_factor: gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
                operation: gpu::vk::BlendOp::ADD,
            },
            alpha: keep_alpha,
        });
        let mut ao_target = hdr;
        ao_target[0].as_mut().unwrap().blend = Some(gpu::BlendState {
            color: gpu::BlendComponent {
                src_factor: gpu::vk::BlendFactor::DST_COLOR,
                dst_factor: gpu::vk::BlendFactor::ZERO,
                operation: gpu::vk::BlendOp::ADD,
            },
            alpha: keep_alpha,
        });
        Ok(Self {
            fog: make_overlay("anvil_gfx_post_fog", "fog", fog_target),
            fog_glow: make_overlay("anvil_gfx_post_fog_glow", "fog_glow", fog_glow_target),
            ao_create: make(
                "anvil_gfx_post_ao_create",
                bloom_shader,
                "ao_create",
                ao_raw,
            ),
            ao_blur_v: make(
                "anvil_gfx_post_ao_blur_v",
                bloom_shader,
                "ao_blur_v",
                ao_raw,
            ),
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
            #[cfg(feature = "aa-fxaa-fast")]
            finish_luma: make(
                "anvil_gfx_post_finish_luma",
                finish_shader,
                "finish_luma",
                raw,
            ),
            #[cfg(feature = "aa-fxaa-fast")]
            dof_luma: make(
                "anvil_gfx_post_dof_luma",
                finish_shader,
                "depth_of_field_luma",
                raw,
            ),
            #[cfg(not(feature = "aa-none"))]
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
    /// Call after the opaque passes and before transparent draws. `scene` is
    /// [`push_scene`](Self::push_scene)'s address.
    pub fn record_ao(
        &mut self,
        gfx: &gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        depth: gpu::TextureView,
        hdr: gpu::TextureView,
        width: u32,
        height: u32,
        settings: &SceneEffects,
        scene: u64,
        marks: &mut super::driver::GpuMarks<'_>,
    ) {
        if !settings.ao_on() {
            return;
        }
        debug_assert!(scene != 0);
        let t = sized_targets(&mut self.targets, gfx, self.ldr_format, width, height);
        super::driver::gpu_section(marks, encoder, c"ao_create");
        draw_pass(
            encoder,
            self.ao_create,
            &PostPush {
                scene,
                depth: gfx.view_index(depth),
                ..PostPush::new()
            },
            &[gfx.view_texture(depth)],
            t.ao.view,
        );
        super::driver::gpu_section(marks, encoder, c"ao_blur");
        draw_pass(
            encoder,
            self.ao_blur_v,
            &PostPush::src(gfx, t.ao.view),
            &[t.ao.texture],
            t.ao_v.view,
        );
        super::driver::gpu_section(marks, encoder, c"ao_apply");
        blend_pass(
            encoder,
            self.ao_apply,
            &PostPush::src(gfx, t.ao_v.view),
            &[t.ao_v.texture],
            hdr,
        );
    }

    /// Blend fog over the scene after transparent draws, before the distortion, and add the scene glow's composite
    /// (`glow`, `None` when it is drawn separately) in the same draw, into `pass` (the overlay pass: its reads must
    /// list `depth`'s texture and the [`GlowSource`] textures). The depth is the opaque reverse-Z depth. `scene` is
    /// [`push_scene`](Self::push_scene)'s address; the fog must be on (`SceneEffects::fog_on`).
    pub fn record_fog(
        &self,
        gfx: &gpu::Device,
        pass: &mut gpu::RenderPass<'_>,
        depth: gpu::TextureView,
        scene: u64,
        glow: Option<&GlowSource>,
    ) {
        debug_assert!(scene != 0);
        let push = PostPush {
            scene,
            depth: gfx.view_index(depth),
            ..PostPush::new()
        };
        match glow {
            None => {
                pass.set_pipeline(self.fog);
                pass.push(0, &push);
            }
            Some(g) => {
                pass.set_pipeline(self.fog_glow);
                pass.push(
                    0,
                    &PostPush {
                        src: g.glow_index,
                        aux: g.blur_index,
                        ..push
                    },
                );
            }
        }
        pass.draw(0..3, 0..1);
    }

    /// Record the tonemap of the HDR frame: into the back buffer when nothing else follows; into the chain's frame
    /// copy (the engine's format-2 temporary, or FXAA's source when only FXAA runs) when the chain runs, so the
    /// tonemap's output needs no copy; not at all with `post-merged` when the grade or DoF runs (they tonemap).
    /// [`Self::record`] must follow with the same `frame`.
    // The early return is the function's last statement only with `post-merged` + `aa-none`.
    #[cfg_attr(
        all(feature = "post-merged", feature = "aa-none"),
        allow(clippy::needless_return)
    )]
    pub fn record_tonemap(
        &mut self,
        gfx: &gpu::Device,
        tonemap: &super::tonemap::TonemapPass,
        encoder: &mut gpu::CommandEncoder,
        frame: &PostFrame<'_>,
    ) {
        let (_, grade_on, dof_on) = frame.passes();
        if !grade_on && !dof_on && !frame.fxaa() {
            tonemap.record(
                gfx,
                encoder,
                frame.hdr_view,
                frame.out_view,
                frame.hdr_lighting,
            );
            return;
        }
        // `post-merged`: the grade / DoF tonemap the HDR frame themselves; only FXAA can follow a tonemap here,
        // and `aa-none` has no FXAA (nothing follows).
        #[cfg(all(feature = "post-merged", not(feature = "aa-none")))]
        if grade_on || dof_on {
            return;
        }
        #[cfg(not(all(feature = "post-merged", feature = "aa-none")))]
        {
            let t = sized_targets(
                &mut self.targets,
                gfx,
                self.ldr_format,
                frame.width,
                frame.height,
            );
            // Only FXAA runs after the tonemap (`post-merged`), or the grade / DoF read the tonemapped frame.
            #[cfg(all(not(feature = "post-merged"), not(feature = "aa-none")))]
            let to = if grade_on || dof_on {
                t.frame.view
            } else {
                t.fxaa_frame.view
            };
            #[cfg(all(not(feature = "post-merged"), feature = "aa-none"))]
            let to = t.frame.view;
            #[cfg(all(feature = "post-merged", not(feature = "aa-none")))]
            let to = t.fxaa_frame.view;
            // FXAA's source holds the frame's luma in alpha with `aa-fxaa-fast`.
            #[cfg(feature = "aa-fxaa-fast")]
            if !grade_on && !dof_on {
                tonemap.record_luma(gfx, encoder, frame.hdr_view, to, frame.hdr_lighting);
                return;
            }
            tonemap.record(gfx, encoder, frame.hdr_view, to, frame.hdr_lighting);
        }
    }

    /// Record the chain after [`Self::record_tonemap`], before the UI: bloom → enhancement + remap → depth of field →
    /// FXAA as the settings enable them. The last active pass writes `out_view`; with everything off the chain
    /// records nothing and the tonemap output stands.
    pub fn record(
        &mut self,
        gfx: &gpu::Device,
        encoder: &mut gpu::CommandEncoder,
        arena: &mut gpu::FrameArena,
        frame: &PostFrame<'_>,
        marks: &mut super::driver::GpuMarks<'_>,
    ) {
        let s = frame.settings;
        let (bloom_on, grade_on, dof_on) = frame.passes();
        let fxaa = frame.fxaa();
        if !grade_on && !dof_on && !fxaa {
            return;
        }
        // `record_tonemap` sized the targets, except with `post-merged` + `aa-none` (it records no copy there).
        #[cfg(not(all(feature = "post-merged", feature = "aa-none")))]
        let t = self.targets.as_ref().unwrap();
        #[cfg(all(feature = "post-merged", feature = "aa-none"))]
        let t = sized_targets(
            &mut self.targets,
            gfx,
            self.ldr_format,
            frame.width,
            frame.height,
        );
        if grade_on || dof_on {
            let settings = arena.push(s);
            let tonemap = u32::from(frame.hdr_lighting);
            let with = |src: gpu::TextureView| PostPush {
                settings,
                tonemap,
                ..PostPush::src(gfx, src)
            };
            // The grade reads the tonemapped frame copy; with `post-merged` the HDR frame itself (and the bloom
            // extract too).
            #[cfg(not(feature = "post-merged"))]
            let (src_view, src_texture) = (t.frame.view, t.frame.texture);
            #[cfg(feature = "post-merged")]
            let (src_view, src_texture) = (frame.hdr_view, gfx.view_texture(frame.hdr_view));
            if bloom_on {
                super::driver::gpu_section(marks, encoder, c"bloom");
                draw_pass(
                    encoder,
                    self.extract,
                    &with(src_view),
                    &[src_texture],
                    t.bloom_hot.view,
                );
                draw_pass(
                    encoder,
                    self.blur_v,
                    &with(t.bloom_hot.view),
                    &[t.bloom_hot.texture],
                    t.bloom_v.view,
                );
                draw_pass(
                    encoder,
                    self.blur_h,
                    &with(t.bloom_v.view),
                    &[t.bloom_v.texture],
                    t.bloom_h.view,
                );
            }
            // The composite's source when bloom ran; any texture otherwise (the branch is off in the shader).
            let aux = &t.bloom_h;
            // The grade writes the FXAA frame copy directly when FXAA follows (the engine copies the frame; here
            // the last pass renders into the copy).
            #[cfg(not(feature = "aa-none"))]
            let dst = if fxaa {
                t.fxaa_frame.view
            } else {
                frame.out_view
            };
            #[cfg(feature = "aa-none")]
            let dst = frame.out_view;
            #[cfg(feature = "aa-fxaa-fast")]
            let (finish, dof) = if fxaa {
                (self.finish_luma, self.dof_luma)
            } else {
                (self.finish, self.dof)
            };
            #[cfg(not(feature = "aa-fxaa-fast"))]
            let (finish, dof) = (self.finish, self.dof);
            let grade = PostPush {
                aux: gfx.view_index(aux.view),
                ..with(src_view)
            };
            if let Some(depth) = frame.depth_view.filter(|_| dof_on) {
                super::driver::gpu_section(marks, encoder, c"dof");
                draw_pass(
                    encoder,
                    self.downsample,
                    &grade,
                    &[src_texture, aux.texture],
                    t.dof_blur.view,
                );
                draw_pass(
                    encoder,
                    dof,
                    &PostPush {
                        depth: gfx.view_index(depth),
                        blur: gfx.view_index(t.dof_blur.view),
                        ..grade
                    },
                    &[
                        src_texture,
                        aux.texture,
                        gfx.view_texture(depth),
                        t.dof_blur.texture,
                    ],
                    dst,
                );
            } else if grade_on {
                super::driver::gpu_section(marks, encoder, c"grade");
                draw_pass(encoder, finish, &grade, &[src_texture, aux.texture], dst);
            }
        }
        #[cfg(not(feature = "aa-none"))]
        if fxaa {
            super::driver::gpu_section(marks, encoder, c"fxaa");
            draw_pass(
                encoder,
                self.fxaa,
                &PostPush::src(gfx, t.fxaa_frame.view),
                &[t.fxaa_frame.texture],
                frame.out_view,
            );
        }
    }
}

impl PostTargets {
    fn destroy(&self, gfx: &gpu::Device) {
        for t in [
            &self.dof_blur,
            &self.bloom_hot,
            &self.bloom_v,
            &self.bloom_h,
            &self.ao,
            &self.ao_v,
        ] {
            gfx.destroy_texture(t.texture);
        }
        #[cfg(not(feature = "post-merged"))]
        gfx.destroy_texture(self.frame.texture);
        #[cfg(not(feature = "aa-none"))]
        gfx.destroy_texture(self.fxaa_frame.texture);
    }

    fn new(gfx: &gpu::Device, format: gpu::TextureFormat, width: u32, height: u32) -> Self {
        let tex = |label: &'static str, w: u32, h: u32, format: gpu::TextureFormat| -> Target {
            let (texture, view) = state::texture(
                gfx,
                label,
                w,
                h,
                format,
                gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING,
            );
            Target { texture, view }
        };
        Self {
            width,
            height,
            #[cfg(not(feature = "post-merged"))]
            frame: tex("anvil_gfx_post_frame", width, height, format),
            dof_blur: tex("anvil_gfx_post_dof_blur", width / 2, height / 2, format),
            #[cfg(not(feature = "aa-none"))]
            fxaa_frame: tex("anvil_gfx_post_fxaa_frame", width, height, format),
            bloom_hot: tex("anvil_gfx_post_bloom_hot", 256, 256, format),
            bloom_v: tex("anvil_gfx_post_bloom_v", 256, 128, format),
            bloom_h: tex("anvil_gfx_post_bloom_h", 128, 128, format),
            ao: tex(
                "anvil_gfx_post_ao",
                width / 2,
                height / 2,
                gpu::TextureFormat::R8Unorm,
            ),
            ao_v: tex(
                "anvil_gfx_post_ao_v",
                width / 2,
                height / 2,
                gpu::TextureFormat::R8Unorm,
            ),
        }
    }
}

/// The post targets at `width` × `height`, recreated on a size change.
fn sized_targets<'t>(
    targets: &'t mut Option<PostTargets>,
    gfx: &gpu::Device,
    format: gpu::TextureFormat,
    width: u32,
    height: u32,
) -> &'t PostTargets {
    let (width, height) = (width.max(1), height.max(1));
    if targets
        .as_ref()
        .is_none_or(|t| t.width != width || t.height != height)
    {
        if let Some(old) = targets.take() {
            old.destroy(gfx);
        }
        *targets = Some(PostTargets::new(gfx, format, width, height));
    }
    targets.as_ref().unwrap()
}

pub(super) fn draw_pass(
    encoder: &mut gpu::CommandEncoder,
    pipeline: gpu::RenderPipeline,
    push: &PostPush,
    reads: &[gpu::Texture],
    target: gpu::TextureView,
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
    pipeline: gpu::RenderPipeline,
    push: &PostPush,
    reads: &[gpu::Texture],
    target: gpu::TextureView,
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
