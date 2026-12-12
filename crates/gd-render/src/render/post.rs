//! The final image chain's data half and the scene glow's main-world setup: the camera
//! components, options and glow view the gfx render layer (`crate::gfx`) reads. The passes
//! themselves (fog, tone map, bloom, enhancement, depth of field, FXAA, the UI over the
//! gamma values, gamma → linear) run in [`crate::gfx::post`] and [`crate::gfx::glow`];
//! this module keeps the engine's option → parameter mapping and the glow camera's life cycle.
//!
//! [`GammaOut`] packs the outdoor Ambiance slot's post values ([`super::env::Ambiance`],
//! pushed by `env`'s sync system) plus the video options ([`VideoOptions`]; Grim Dawn.exe
//! `Ui::ApplyVideoOptions` pushes them to the renderer every frame): bloom
//! (`GraphicsCanvas::HotBlurFrameBuffer`), enhancement (`ApplyEnhancement`), fog
//! (`GraphicsDeferredRenderer::RenderFog`), depth of field (`ApplyDepthOfField`,
//! [`DOF_DISTANCE`] / [`DOF_RANGE`]), ambient occlusion (`ApplySSAO`, [`SSAO_STRENGTH`] /
//! [`SSAO_SCALE`]), the `hdrLighting` tone map (`SetHDRLighting`), the colour-blind remap
//! (`ApplyColorRemap`) and the exclusive-fullscreen gamma ramp
//! ([`GammaOut::with_gamma_ramp`]). [`Fxaa`] carries the `fxaa` option
//! (`SetFXAAEnabled`), applied live by [`apply_fxaa_option`].
//!
//! UI: the engine draws the UI last, alpha-blended (source-alpha / inverse source-alpha)
//! onto its back buffer, a B8G8R8A8_UNORM target holding gamma values
//! (`GraphicsDeferredRenderer::CreateRenderTargets`, Direct3D11.dll
//! `RenderDevice::GetDxgiFormat`: format 2, textures UNORM, no sRGB conversion on read or
//! write), so every blend (colour alphas, fades, textures' own alpha: glows, soft shadows,
//! glyph edges) mixes gamma values. The gfx chain keeps that convention: its last passes
//! leave gamma values in the frame, the UI pass ([`anvil_gfx::ui_draw`]) draws over them
//! sampling every texture through a raw UNORM view, and the final gamma → linear step
//! (which also applies the gamma ramp) feeds the sRGB swapchain, which encodes it back.
//!
//! Multisampling (`antiAliasing`): with `deferredrendering` on a generation 7 / 8 (D3D11)
//! device the engine forces the sample count to 0 (`GraphicsEngine::BuildDeviceSettings`),
//! so the deferred renderer never multisamples and FXAA is its only anti-aliasing. The
//! port always renders the engine's deferred way; the gfx targets are single-sampled.
use crate::prelude::*;
use gd_formats::options::Opt;

pub struct PostPlugin;

impl Plugin for PostPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PostStartup, setup_cameras)
            .add_systems(PostUpdate, apply_fxaa_option);
    }
}

#[derive(Component, Clone, Copy, Default, PartialEq, Debug)]
pub struct GammaOut {
    /// 1 − a, ½ / a, saturation, 1 = bloom on.
    pub bloom: Vec4,
    /// x: blur gain; yzw unused.
    pub bloom_gain: Vec4,
    /// brightness, contrast, shader saturation (−saturation), 1 = enhancement on.
    pub adjust: Vec4,
    /// rgb tint, w unused.
    pub tint: Vec4,
    /// Fog colour rgb, w: 1 = the fog pass runs.
    pub fog_color: Vec4,
    /// Depth fog: start, 1 / (end − start), density (`SetDepthFogParams`).
    pub depth_fog: Vec4,
    /// Height fog: start, 1 / (end − start), density (`SetHeightFogParams`).
    pub height_fog: Vec4,
    /// Depth of field: dofDistance, dofRange, unused, 1 = on.
    pub dof: Vec4,
    /// The colour-blind remap (`GraphicsCanvas::ApplyColorRemap`): the rows of the 3 x 3 matrix
    /// (xyz) applied to the final colour; `w` of the first row 1 = on.
    pub remap_r: Vec4,
    pub remap_g: Vec4,
    pub remap_b: Vec4,
    /// x: 1 = `hdrLighting`'s tone map runs.
    pub hdr: Vec4,
    /// Ambient occlusion: 1 = on, ssaoStrength, ssaoScale, zFar.
    pub ao: Vec4,
    /// The fullscreen gamma ramp ([`GammaOut::with_gamma_ramp`]): 2c, 2b − 1, 1 / g, 1 = on.
    pub gamma_ramp: Vec4,
}

impl GammaOut {
    /// `advancedEffects` ("Post Processing"): off skips the bloom / contrast / colour-grade chain
    /// (`RenderPostEffects`).
    pub fn with_post_effects(mut self, on: bool) -> Self {
        if !on {
            self.bloom.w = 0.0;
            self.adjust.w = 0.0;
        }
        self
    }

    /// The `colorblind` option's remap (matrices `Engine::ColorBlindMatrices`: 1 protanopia,
    /// 2 deuteranopia, 3 tritanopia; 0 off). PORT: applied to the world view only (the UI is drawn after this chain).
    pub fn with_colorblind(mut self, mode: i32) -> Self {
        let rows = match mode {
            1 => [Vec3::new(0.0, 2.0234, -2.5281), Vec3::Y, Vec3::Z],
            2 => [Vec3::X, Vec3::new(0.4942, 0.0, 1.2483), Vec3::Z],
            3 => [Vec3::X, Vec3::Y, Vec3::new(-0.3959, 0.8011, 0.0)],
            _ => [Vec3::X, Vec3::Y, Vec3::Z],
        };
        self.remap_r = rows[0].extend(if mode > 0 { 1.0 } else { 0.0 });
        self.remap_g = rows[1].extend(0.0);
        self.remap_b = rows[2].extend(0.0);
        self
    }

    /// The hardware gamma ramp of exclusive fullscreen (`screenMode` 0):
    /// `GraphicsEngine::UpdateFromOptions` (Engine.dll) takes gamma = lerp(0.25, 1.75, `gamma`, the
    /// "Fullscreen Gamma" slider), brightness = lerp(0.25, 0.75, `brightness`), contrast = lerp(0.25,
    /// 0.75, `contrast`) to `RenderDevice::SetBrightnessContrastGamma` (Direct3D11.dll), which in
    /// exclusive fullscreen writes the 256-entry ramp of `RenderDevice::UpdateGammaRamp`,
    /// `out = sat(((x − ½)·2c + ½ + 2b − 1)^(1/g))` per channel, into `IDXGIOutput::SetGammaControl`; windowed
    /// it restores the default ramp. The ramp acts on the whole output (the UI too): the gfx chain's
    /// final gamma → linear step applies it to the gamma values. PORT: the curve itself, not a 256-step table.
    pub fn with_gamma_ramp(
        mut self,
        fullscreen: bool,
        brightness: f32,
        contrast: f32,
        gamma: f32,
    ) -> Self {
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let (b, c, g) = (
            lerp(0.25, 0.75, brightness),
            lerp(0.25, 0.75, contrast),
            lerp(0.25, 1.75, gamma),
        );
        self.gamma_ramp = Vec4::new(
            2.0 * c,
            2.0 * b - 1.0,
            1.0 / g,
            if fullscreen { 1.0 } else { 0.0 },
        );
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VideoOptions {
    pub fog: bool,
    pub depth_of_field: bool,
    pub hdr: bool,
    pub ambient_occlusion: bool,
}

impl Default for VideoOptions {
    fn default() -> Self {
        Self {
            fog: true,
            depth_of_field: true,
            hdr: false,
            ambient_occlusion: true,
        }
    }
}

impl VideoOptions {
    pub fn from_options(o: &gd_game_core::options::GameOptions) -> Self {
        Self {
            fog: o.flag(Opt::Fog),
            depth_of_field: o.flag(Opt::DepthOfField),
            hdr: o.flag(Opt::HdrLighting),
            ambient_occlusion: o.flag(Opt::Ambientocclusion),
        }
    }
}

/// `GraphicsMTRenderer::SetFXAAEnabled` (`GraphicsMTRenderer.fxaa`) on a main camera: on with the `fxaa` option (the
/// engine also needs `deferredrendering`, always on here), read every frame (`Ui::ApplyVideoOptions`).
#[derive(Component, Clone, Copy, PartialEq, Debug)]
pub struct Fxaa(pub bool);

fn apply_fxaa_option(
    options: Option<Res<gd_game_core::options::GameOptions>>,
    mut cams: Query<&mut Fxaa>,
) {
    let on = options.as_ref().is_none_or(|o| o.flag(Opt::Fxaa));
    for mut f in &mut cams {
        f.set_if_neq(Fxaa(on));
    }
}

/// `Engine.dofDistance` / `Engine.dofRange` (constructor; nothing else writes them): the depth
/// of field starts 8 m behind the camera target and ramps over 20 m.
pub const DOF_DISTANCE: f32 = 8.0;
pub const DOF_RANGE: f32 = 20.0;

/// `Engine.ssaoStrength` / `Engine.ssaoScale` (ctor): ssao.ssh `ssaoStrength` (the darkest the occlusion gets) and
/// `ssaoScale` (the kernel radius in UV).
pub const SSAO_STRENGTH: f32 = 0.7;
pub const SSAO_SCALE: f32 = 0.015;

impl GammaOut {
    /// `cam_distance`: eye to camera target (the depth of field's focus). `video`: the `fog`,
    /// `depthOfField` and `hdrLighting` options.
    pub fn from_ambiance(a: &super::env::Ambiance, cam_distance: f32, video: VideoOptions) -> Self {
        let (b, adj) = (a.bloom, a.adjust);
        let bloom_on = b.x > 0.0 && b.y > 0.25;
        let k = b.x.clamp(0.0, 1.0);
        let enhance_on =
            adj.x != 0.0 || adj.y != 0.0 || adj.z != 0.0 || a.tint.cmplt(Vec3::ONE).any();
        // RenderFinalScene: the fog pass needs the option (`GraphicsMTRenderer.fogEnabled`)
        // and a depth or height density > 0.
        let fog_on = video.fog && (a.depth_fog.z > 0.0 || a.height_fog.z > 0.0);
        // SetDepthFogParams / SetHeightFogParams store 1 / (end − start).
        let inv = |f: Vec3| if f.y != f.x { 1.0 / (f.y - f.x) } else { 0.0 };
        Self {
            bloom: Vec4::new(
                1.0 - k,
                if k > 0.0 { 0.5 / k } else { 0.0 },
                b.z,
                if bloom_on { 1.0 } else { 0.0 },
            ),
            bloom_gain: Vec4::new(b.y, 0.0, 0.0, 0.0),
            adjust: Vec4::new(adj.x, adj.y, -adj.z, if enhance_on { 1.0 } else { 0.0 }),
            tint: a.tint.extend(1.0),
            fog_color: a.fog_color.extend(if fog_on { 1.0 } else { 0.0 }),
            depth_fog: Vec4::new(a.depth_fog.x, inv(a.depth_fog), a.depth_fog.z, 0.0),
            height_fog: Vec4::new(a.height_fog.x, inv(a.height_fog), a.height_fog.z, 0.0),
            dof: Vec4::new(
                cam_distance + DOF_DISTANCE,
                DOF_RANGE,
                0.0,
                if !video.depth_of_field { 0.0 } else { 1.0 },
            ),
            hdr: Vec4::new(if video.hdr { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0),
            // zFar: the scene camera's far plane (`ApplySSAO`'s a4 = `GraphicsScene.farPlane`).
            ao: Vec4::new(
                if video.ambient_occlusion { 1.0 } else { 0.0 },
                SSAO_STRENGTH,
                SSAO_SCALE,
                crate::camera::world_projection().far,
            ),
            ..default()
        }
    }
}

fn setup_cameras(mut commands: Commands, cams: Query<Entity, (With<Camera>, Without<GlowCamera>)>) {
    for e in &cams {
        commands.entity(e).insert((GammaOut::default(), Fxaa(true)));
    }
}

// ---------------------------------------------------------------------------
// Scene glow (GraphicsDeferredRenderer::RenderSceneGlow).
//
// The G-buffer glow target (glow.rgb·glow.a; `GraphicsDeferredRenderer.glowTarget`, format 2 like the
// other G-buffer targets, `CreateRenderTargets`, so at most 1;
// no glow scale in the material programs or glowPS) is added once unblurred (the
// deferred `glow` technique; done in the material shaders) and once through
// GraphicsCanvas::ApplyGlow(glow, 0.75, 4.0): a separable 8-tap blur
// (`GraphicsCanvas_Blur8Tap`) with weights 0.75·{.10,.11,.14,.15,.15,.14,.11,.10} at
// ±{0.5..3.5}·4 texels, vertical into a half-height then horizontal into a
// half-size target, composited additively (postprocessing/glow.ssh `normal`).
//
// Here a second camera renders the same view into a half-size float image (PORT: ⌈w/2⌉ × ⌈h/2⌉,
// a deliberate perf difference — the engine's glow target is full-size G-buffer; the result is
// blurred and composited up, so the glow is softer by one downsample) with
// the materials in "glow only" mode (marked by its exposure); the engine's two passes
// run over it in the gfx glow blur (`crate::gfx::glow`, gd_glow_blur.slang: vertical into glow
// w × h/2, horizontal into w/2 × h/2: quarter screen size), and the composite fullscreen
// triangle on the main camera adds the quarter-size result, bilinearly upsampled, after the
// scene passes. The gfx driver draws the scene composite after the FX; a composite no main
// view draws (a conversation portrait's) is blurred right after its glow view.
//
// Hover outline, per GraphicsDeferredRenderer::RenderFinalScene
// (after RenderSceneGlow / RenderPostObjects): the outlined
// meshes' `deferredOutlineStyle` passes are drawn into a cleared full-size
// temporary target (format 2), depth-tested LessEqual against the scene
// depth without depth writes, cull none; their outlinePS (standard*.ssh)
// writes `outlineColor.rgb` flat with alpha 1 where the base texture's alpha
// is >= 0.01 (blend SrcAlpha / Zero). Then ApplyGlow(target, 1.25, 1.0)
// → `GraphicsCanvas_Blur8Tap`: the same 8-tap blur with weights
// 1.25·{.10 … .10} at ±{0.5..3.5}·1 source texel (vertical into w × h/2,
// horizontal into w/2 × h/2), added with postprocessing/glow.ssh `normal`
// (One / One, StencilFunc NotEqual, ref 255). Stencil 255 is written by the
// outlined meshes' own `deferredStencilStyle` pass (ref 255, Replace,
// LessEqual; drawn last among the scene passes, ExecutePrepareScene's
// stencil group `GraphicsDeferredRenderer.stencilGroup`, enabled by GraphicsMeshInstance::
// GetNumRenderPasses only while outlined), so the blurred outline (and the
// scene glow's blur too) is added only around the object's visible pixels,
// never over them: a soft halo of about 4 screen px (PORT: with the half-res glow view the outline
// taps are half a glow texel apart — the engine's 1-texel spacing in screen pixels — and the halo
// is a glow texel coarser at the mask edge).
//
// Nothing else limits the halo: it is added to whatever lies next to those
// pixels, an occluder's edge included. Occluded parts of the object add
// nothing (the depth test), blended occluders write no depth and hide nothing.
//
// Here the glow view's alpha holds that mask: every depth-writing surface
// leaves 0 and the outlined parts' copies (`GdMaterial::outline_mask`, in the
// glow view only) draw their palette class (1 / 2 / 3)
// after them, with the passes' states. The vertical pass decodes the texels'
// class colours before it blends them (8 loads half a glow texel apart: two classes decoded then
// mixed, where the engine's bilinear taps land at full resolution), the horizontal pass blends the
// colours; gain 1.25². Both blurs are skipped where the unblurred mask is set at
// the pixel (the composite reads it at the glow view's half resolution). PORT: scene glow and
// outline share the passes (two targets in the vertical one, summed by the
// horizontal one); the targets are float, not format 2, so values are not
// clamped between the passes.
//
// PORT: the glow view, its blur and the composite run only while they have something to draw ([`gate_glow`]):
// an outline is shown, or a part on [`GLOW_LAYER`] lies in the main camera's
// frustum (by its previous frame's inherited visibility, so a glow shown or
// hidden by `Visibility` alone starts a frame late). The engine always runs
// ApplyGlow. The glow view's output reads no lights.
//
// PORT: the glow view draws only the models that glow ([`sync_glow_layers`]), not the whole scene as black
// occluders. The scene glow's vertical pass drops instead each glow texel where the main view's depth (the
// opaque passes' and G-buffer blends' depth copy) has a surface more than 0.1 % of the distance in front of the
// glow view's; a texel without glow-view depth (only blended glow, a decal's glow layer) is kept. The hover
// outline is not hidden by other objects (an outlined object behind a wall or tree shows its halo through it);
// a model's own parts still occlude each other.
//
// The composite is drawn by the gfx driver after the scene's transparent passes and before the
// distortion (the engine's RenderSceneGlow, between RenderFog and
// RenderPostObjects). PORT: scene glow and outline share one draw (the engine
// draws the outline after the post objects).
// ---------------------------------------------------------------------------

use anvil_gfx::material::MeshMaterial3d;
use anvil_scene::camera::{Exposure, RenderTarget};
use anvil_scene::image::TextureFormat;
use anvil_scene::primitives::{Aabb, Frustum};
use anvil_scene::visibility::{NoFrustumCulling, RenderLayers, VisibilitySystems};

use super::material::{FLAG_GLOW, GdMaterial};

const GLOW_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

pub const COMPOSITE_LAYER: usize = 7;
/// Layer the glow camera renders: the models that glow ([`sync_glow_layers`]),
/// the decal glow layer and the hover outline's masks. Only materials that
/// know the glow-view marker may be on it: anything else (stock PBR, water)
/// would be lit with the glow camera's exposure and blow out.
pub const GLOW_LAYER: usize = 6;

pub fn glow_aware_layers() -> RenderLayers {
    RenderLayers::layer(0).with(GLOW_LAYER)
}

/// Puts a model on the [`GLOW_LAYER`] while one of its parts' materials glows
/// (`FLAG_GLOW`): all the main-view parts under the same parent, so the model
/// occludes its own glow. Glow flags only change with a new material handle (reglow,
/// icy, dissolve), hence `Changed`. Parts off layer 0 (paper
/// dolls, the outline masks) are left alone.
fn sync_glow_layers(
    mut commands: Commands,
    mats: Res<Assets<GdMaterial>>,
    changed: Query<(Entity, Option<&ChildOf>), Changed<MeshMaterial3d<GdMaterial>>>,
    parts: Query<(Entity, &MeshMaterial3d<GdMaterial>, Option<&RenderLayers>)>,
    children: Query<&Children>,
    mut done: Local<anvil_base::collections::HashSet<Entity>>,
) {
    let main = RenderLayers::layer(0);
    for (e, parent) in &changed {
        let group = parent.map_or(e, ChildOf::parent);
        if !done.insert(group) {
            continue;
        }
        let members = || {
            let siblings = parent.and_then(|_| children.get(group).ok());
            let own = siblings.is_none().then_some(e);
            siblings
                .into_iter()
                .flat_map(|c| c.iter())
                .chain(own)
                .filter_map(|m| parts.get(m).ok())
                .filter(|(_, _, l)| l.is_none_or(|l| l.intersects(&main)))
        };
        let glows = members().any(|(_, m, _)| {
            mats.get(&m.0)
                .is_some_and(|m| m.params.flags.y & FLAG_GLOW != 0)
        });
        for (m, _, layers) in members() {
            let old = layers.cloned().unwrap_or_default();
            let new = if glows {
                old.with(GLOW_LAYER)
            } else {
                old.without(GLOW_LAYER)
            };
            if new != old {
                commands.entity(m).try_put(new);
            }
        }
    }
    done.clear();
}

#[derive(Component)]
pub struct GlowCamera {
    composite: Entity,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GlowParams {
    /// x: scene glow gain (0.75²), y: its tap spacing in source texels (2 at half resolution: the
    /// engine's 4 screen px), z: outline gain (1.25²), w unused.
    pub gains: Vec4,
    /// Outline palette ([`OutlineGlow`]): class 1's colour (rgb; w 1 = something is outlined), classes 2 and 3.
    pub outline: Vec4,
    pub outline2: Vec4,
    pub outline3: Vec4,
}

#[derive(Debug, Clone)]
pub struct GlowComposite {
    pub params: GlowParams,
    /// The glow view's target: the unblurred outline mask at the pixel, and the blur's source.
    pub glow: Handle<Image>,
    /// The blur's half-size result (the gfx glow blur, `crate::gfx::glow`); created and resized
    /// with `glow` by [`sync_glow_blur`].
    pub blurred: Option<Handle<Image>>,
}

impl GlowComposite {
    /// The scene glow's composite of the glow target `glow` (gain 0.75², taps 4 source texels apart —
    /// the engine's spacing at full resolution, a conversation portrait's glow view; the half-resolution
    /// scene glow view halves it to 2, [`setup_glow`] — outline gain 1.25², no outline yet).
    pub fn scene(glow: Handle<Image>) -> Self {
        Self {
            params: GlowParams {
                gains: Vec4::new(0.75 * 0.75, 4.0, 1.25 * 1.25, 0.0),
                ..default()
            },
            glow,
            blurred: None,
        }
    }
}

pub fn fullscreen_triangle() -> Mesh {
    Mesh {
        positions: vec![[-1.0f32, -1.0, 0.0], [3.0, -1.0, 0.0], [-1.0, 3.0, 0.0]],
        indices: anvil_scene::mesh::Indices::U32(vec![0, 1, 2]),
        ..Mesh::new()
    }
}

pub struct GlowPlugin;

impl Plugin for GlowPlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<OutlineGlow>()
            .add_systems(PostStartup, setup_glow.after(setup_cameras))
            .add_systems(
                PostUpdate,
                (
                    sync_glow.after(anvil_scene::transform::TransformSystems::Propagate),
                    sync_outline,
                    sync_glow_layers
                        .after(crate::model::ModelSpawnSet)
                        .before(VisibilitySystems::CheckVisibility),
                    gate_glow
                        .after(VisibilitySystems::UpdateFrusta)
                        .after(VisibilitySystems::CalculateBounds)
                        .before(VisibilitySystems::VisibilityPropagate),
                ),
            );
    }
}

/// The outline pass's palette this frame: the colour of each mask class 1, 2, 3 (the outlined parts'
/// `GdParams::outline.w`; zero: no part of that class). Each part's mask holds its class, so objects of different
/// outline colours share the pass (`Actor::SetOutlineColor` per actor).
#[derive(Resource, Default, PartialEq)]
pub struct OutlineGlow(pub [Vec3; 3]);

fn sync_outline(
    outline: Res<OutlineGlow>,
    comp: Query<&MeshMaterial3d<GlowComposite>>,
    mut mats: ResMut<Assets<GlowComposite>>,
) {
    if !outline.is_changed() {
        return;
    }
    for m in &comp {
        if let Some(m) = mats.get_mut(&m.0) {
            let any = outline.0.iter().any(|c| *c != Vec3::ZERO);
            m.params.outline = outline.0[0].extend(any as u8 as f32);
            m.params.outline2 = outline.0[1].extend(0.0);
            m.params.outline3 = outline.0[2].extend(0.0);
        }
    }
}

/// Runs the glow view and shows its composite only while they have something to draw: an outline is shown, or a
/// part on [`GLOW_LAYER`] lies in the main camera's frustum.
/// Before the visibility pass, so the glow view's visible set and the composite's visibility follow
/// in the same frame; the parts' inherited visibility is the previous frame's.
fn gate_glow(
    outline: Res<OutlineGlow>,
    mains: Query<&Frustum, (With<GammaOut>, Without<GlowCamera>)>,
    parts: Query<
        (
            &RenderLayers,
            &InheritedVisibility,
            &GlobalTransform,
            Option<&Aabb>,
            Has<NoFrustumCulling>,
        ),
        With<Mesh3d>,
    >,
    mut glows: Query<(&mut Camera, &GlowCamera)>,
    mut vis: Query<&mut Visibility>,
) {
    let Some(frustum) = mains.iter().next() else {
        return;
    };
    let layer = RenderLayers::layer(GLOW_LAYER);
    let on = outline.0.iter().any(|c| *c != Vec3::ZERO)
        || parts.iter().any(|(layers, shown, gt, aabb, no_cull)| {
            shown.get()
                && layers.intersects(&layer)
                && (no_cull
                    || aabb.is_none_or(|a| frustum.intersects_obb(a, &gt.affine(), true, false)))
        });
    for (mut cam, glow) in &mut glows {
        if cam.is_active != on {
            cam.is_active = on;
        }
        if let Ok(mut v) = vis.get_mut(glow.composite) {
            v.set_if_neq(if on {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            });
        }
    }
}

fn sync_glow(
    mut images: ResMut<Assets<Image>>,
    mut mats: ResMut<Assets<GlowComposite>>,
    a: (
        Query<(&Camera, &GlobalTransform, Ref<Projection>), (With<GammaOut>, Without<GlowCamera>)>,
        Query<
            (
                &mut Transform,
                &mut GlobalTransform,
                &mut Projection,
                &RenderTarget,
            ),
            With<GlowCamera>,
        >,
        Query<&MeshMaterial3d<GlowComposite>>,
    ),
    b: Query<&MeshMaterial3d<GlowComposite>>,
) {
    sync_glow_camera(a.0, a.1, &mut images, a.2, &mut mats);
    sync_glow_blur(b, &mut mats, &mut images);
}

/// Gives each composite its half-size blur target ([`GlowComposite::blurred`]): ⌈w/2⌉ × ⌈h/2⌉ of its glow
/// target (quarter screen size for the half-res scene glow view), a new image when that size changes
/// (the gfx blur rebinds it).
fn sync_glow_blur(
    comp: Query<&MeshMaterial3d<GlowComposite>>,
    mats: &mut Assets<GlowComposite>,
    images: &mut Assets<Image>,
) {
    for m in &comp {
        let Some(mat) = mats.get(&m.0) else {
            continue;
        };
        let Some(size) = images.get(&mat.glow).map(|i| (i.size() + UVec2::ONE) / 2) else {
            continue;
        };
        let fits = mat
            .blurred
            .as_ref()
            .and_then(|b| images.get(b))
            .is_some_and(|b| b.size() == size);
        if !fits && let Some(mat) = mats.get_mut(&m.0) {
            mat.blurred = Some(images.add(Image::target(size.x, size.y, GLOW_FORMAT)));
        }
    }
}

/// Spawns the scene glow view at half the window's resolution (⌈w/2⌉ × ⌈h/2⌉): its content is only
/// blurred and composited up, so the downsample costs little and quarters the view's shading cost
/// (PORT: deliberate perf difference, see the section doc).
fn setup_glow(
    mut commands: Commands,
    mains: Query<Entity, (With<Camera>, With<GammaOut>)>,
    window: Res<Window>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<GlowComposite>>,
    #[cfg(feature = "dev")] hooks: Res<gd_game_core::hooks::Hooks>,
) {
    #[cfg(feature = "dev")]
    if hooks.render.no_glow {
        return;
    }
    let win = &*window;
    let (w, h) = (
        win.physical_size().x.div_ceil(2).max(1),
        win.physical_size().y.div_ceil(2).max(1),
    );
    let image = images.add(Image::target(w, h, GLOW_FORMAT));
    let mut mat = GlowComposite::scene(image.clone());
    // Half-resolution view: 2 source texels = the engine's 4 screen px ([`sync_glow_camera`]).
    mat.params.gains.y = 2.0;
    let composite = commands
        .spawn((
            Mesh3d(meshes.add(fullscreen_triangle())),
            MeshMaterial3d(mats.add(mat)),
            NoFrustumCulling,
            RenderLayers::layer(COMPOSITE_LAYER),
            Transform::default(),
        ))
        .id();
    commands.spawn((
        GlowCamera { composite },
        // Alpha 0: the outline mask starts empty.
        Camera {
            order: -1,
            clear_color: Color::NONE,
            ..default()
        },
        RenderTarget::Image(image),
        // ev100 0 → view.exposure 0.83: the materials' "glow only" marker.
        Exposure { ev100: 0.0 },
        RenderLayers::layer(GLOW_LAYER),
        Transform::default(),
        Projection::default(),
    ));
    for e in &mains {
        commands
            .entity(e)
            .insert(RenderLayers::layer(0).with(COMPOSITE_LAYER));
    }
}

/// The glow view follows the main camera: same transform and projection,
/// and a target of half its size (⌈size/2⌉, [`setup_glow`]; the composite samples by uv, so glow and
/// outlines keep their place after a resize). The scene glow's tap spacing is half the engine's
/// 4 screen texels: at half resolution that is the same on-screen blur radius.
fn sync_glow_camera(
    mains: Query<
        (&Camera, &GlobalTransform, Ref<Projection>),
        (With<GammaOut>, Without<GlowCamera>),
    >,
    mut glow: Query<
        (
            &mut Transform,
            &mut GlobalTransform,
            &mut Projection,
            &RenderTarget,
        ),
        With<GlowCamera>,
    >,
    images: &mut Assets<Image>,
    comp: Query<&MeshMaterial3d<GlowComposite>>,
    mats: &mut Assets<GlowComposite>,
) {
    let Some((cam, gt, proj)) = mains.iter().next() else {
        return;
    };
    for (mut t, mut g, mut p, target) in &mut glow {
        t.set_if_neq(gt.compute_transform());
        g.set_if_neq(*gt);
        if proj.is_changed() {
            *p = *proj;
        }
        if let (Some(size), RenderTarget::Image(img)) = (cam.physical_target_size(), target) {
            let size = (size + UVec2::ONE) / 2;
            let size = size.max(UVec2::ONE);
            if images.get(img).is_some_and(|i| i.size() != size)
                && let Some(i) = images.get_mut(img)
            {
                i.resize(size.x, size.y);
                // Rebind the new texture in the composite of this target only (a portrait's
                // full-size glow composite keeps the engine's 4-texel spacing).
                for m in &comp {
                    if let Some(mat) = mats.get_mut(&m.0)
                        && mat.glow.id() == img.id()
                    {
                        // 2 source texels = the engine's 4 screen px at half resolution.
                        mat.params.gains.y = 2.0;
                    }
                }
            }
        }
    }
}
