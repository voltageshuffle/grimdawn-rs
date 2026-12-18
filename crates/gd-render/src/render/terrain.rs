//! Terrain (`TerrainRT`) with the game's layer compositing.
//!
//! Engine (Engine.dll): `TerrainRenderInterfaceRT::RenderGround` draws one
//! pass per layer, top layer first, only over cells whose top-left vertex has
//! the layer's bit (bit layer+1, plus bit 0) in the per-vertex mask. Each pass
//! (shaders/terrain/{terrain,snow}*quality.ssh, `deferred` technique) writes
//! G-buffer values ·(1−a) with blend `src·dstAlpha + dst`, `dstAlpha *= a`,
//! where `a = sat(4·(base.a − opacity.a))`; layer 0's opacity is all 255.
//! UVs: base/bump `world.xz·invBlockSize(0.1)` (the shader's
//! `regionXZ·0.1 + textureOffset`, textureOffset = (regionX % 10)·0.1);
//! opacity `(x/(w−1), 1 − z/(h−1))` over the layer's (w−1)×(h−1) byte weights
//! (created as an A8 texture by `TerrainRT::CreateOpacityTexture`). `terrainParams` =
//! (TerrainType.specularPower, …), ambientIntensity 0.65, dSpecularIntensity
//! 1.56 (ssh defaults). `TerrainType::Load` reads
//! `specularPower` with the default 10.0 (also the ctor's, `TerrainType::TerrainType`):
//! 287 of the 322 stock terrain types leave it out.
//!
//! The terrain casts no sun shadow: `GraphicsMTRenderer::
//! BuildShadowDirectional` fills the shadow scene with actors only
//! (`castsShadows` set, `Actor::AddToScene`; `AddRegionToScene` only sets the
//! region's coordinates) and `ExecutePrepareShadow` collects their `shadow`
//! technique passes, which the terrain*.ssh shaders do not have. It receives
//! them (deferred directional pass).
//!
//! PORT: the engine draws one batch of the blocks in the view frustum (`Terrain::AddToScene`, 9×9 cells each,
//! `TerrainRT::BuildBlockIndices`); the port builds one mesh per 4 × 4 blocks (36 cells, [`TerrainChunk`], the grass
//! chunks' size), all sharing the level's material, so frustum culling drops the chunks out of view. A chunk
//! with every cell a hole is not built (its blocks leave the scene bounds). The chunks keep the level grid's
//! terrain-local positions, UVs and normals, so shared edge vertices are identical.
//!
//! Terrain quality 3 (`detailLevel` ultra). `GraphicsEngine::UpdateFromOptions`: quality
//! (`GraphicsEngine.terrainQuality`) 3 when `detailLevel` = 4 (ultra) and the deferred flag; then
//! `TerrainRT::SetupLayerShader` (the layer shader) takes the TerrainType's
//! `{terrain|snow}[parallax][glow]ultraquality.ssh` (`TerrainType::Load`, `TerrainType.ultraShader`) and
//! draws the layers in reverse (index n − a2: bottom layer first). terrainultraquality `deferredPS` (value 38):
//! o0 = base.rgb, every RT alpha α = (1 − sat(4(base.a − opacity))) · soft, blend SrcAlpha / InvSrcAlpha
//! (states 6 / 8): bottom-first "over" with α = coverage equals high's top-first dest-alpha composite, so only
//! `soft` changes the result. `soft` (snow and parallax variants alike): the `depthTexture` (t3) at the pixel,
//! linearised (n·f / (f − d(f − n))) against the fragment's own depth: dz; when |dz| ≤ 0.35 m,
//! soft = k + (1 − k)·nAgree with k = |dz| / 0.35 and nAgree = sat((max(face·vertexNormal, 0) − 0.9)·10), the face
//! normal from coarse screen derivatives of the position rebuilt from that depth (`screenToCameraMatrix`); else 1.
//! The cover left over (Π(1 − α)) keeps the cleared G-buffer (0).
//! Which depth: `TerrainRenderInterfaceRT::RenderGround` binds `depthTexture` at quality 3 only: the
//! canvas's primary surface's depth texture, i.e. the swap-chain surface's (`GraphicsEngine.primarySurface`).
//! `GraphicsDeferredRenderer::RenderFinalScene` points the canvas target / depth at the G-buffer and the scene
//! surfaces and never touches `primarySurface`, so the deferred scene never writes the depth the terrain reads:
//! |dz| > 0.35 m and `soft` = 1 everywhere, i.e. quality 3 looks like quality 2. PORT: the material keeps
//! [`GdDefaults::depth`] (depth 0, reverse-Z far), for which `ultra_soft` returns 1. PORT: the face normal is
//! turned to face the camera.
//!
//! Terrain patches: a `TerrainDecoration` (the `*_paintable` floors, bridges, platforms) carries terrain paint in its
//! level data, drawn over its own upward faces. Engine.dll
//! `TerrainPatch::CreateGeometry`: the mesh's vertices with the triangles whose mean vertex normal,
//! turned by the placement's rotation, has up ≥ cos(`maxPaintableAngle`) (`TerrainDecoration::Load`, default 88°);
//! base / bump UV world.xz·0.1 as the terrain; opacity UV (x − cx) / width + ½ (z alike), c = floor(position + ½)
//! region-local, over a width × depth A8 texture per painted layer (1 unit per texel, linear, clamped).
//! `RenderPass` draws a base pass, then one pass per painted layer of the level terrain's layer list with that
//! TerrainType's patch shader (`TerrainType.patchShaders`, by quality). terrainpatch.ssh `deferred` (sort 1050,
//! DirectX11 `deferredPS`): G-buffer values as the terrain layer's (o0 = base.rgb, normal = bump in the mesh's
//! tangent / binormal / normal, ambientIntensity, log2(specularPower) / 10.5, specular · dSpecularIntensity) at
//! alpha = 1 − sat(4(base.a − opacity)), SrcAlpha / InvSrcAlpha, no depth write, DepthFunc LessEqual: the layers
//! composited bottom first over the mesh. Here: one [`GdTerrainMaterial`] per patch in patch mode (`grid.w` = 1:
//! its opacities, the level terrain's layer textures and parameters, `layers[i].z` = painted) on the patch triangles,
//! drawn with the G-buffer blends on the same vertices and transform as the decoration's
//! parts, so the depth matches (LessEqual). PORT: the vertices within 0.5 m of the terrain do not take the
//! terrain's normal frame (`CreateGeometry` does), and the patch grass (`RenderGrass`) is not drawn.
use super::GdDefaults;
use super::shadow::SceneBlocks;
use crate::prelude::*;
use anvil_platform::collections::ArrayVec;
use anvil_scene::image::ImageSampler;
use anvil_scene::image::{TextureFormat, TextureViewDimension};
use anvil_scene::mesh::Indices;
use core::ops::Range;
use gd_formats::map::terrain::Terrain;
use gd_formats::options::Opt;
use gd_formats::sym::Sym;
use gd_formats::tex::Tex;
use gd_game_core::data::GameData;

const LAYER_SIZE: u32 = 512;
pub const MAX_LAYERS: usize = 16;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct TerrainParams {
    /// xyz level origin, w layer count.
    pub origin: Vec4,
    /// x: w−1, y: h−1, z: 1 at terrain quality 3.
    pub grid: Vec4,
    /// Per layer: x kind (0 terrain, 1 snow), y specular power.
    pub layers: [Vec4; MAX_LAYERS],
}

anvil_platform::unsafe_pod!(TerrainParams);

#[derive(Clone)]
pub struct GdTerrainMaterial {
    pub params: TerrainParams,
    pub colors: Handle<Image>,
    pub normals: Handle<Image>,
    pub opacity: Handle<Image>,
    /// Quality 3's `depthTexture`: the swap-chain surface's depth, which holds no scene.
    pub depth: Handle<Image>,
}

/// `TerrainType::Load`'s default `maxPaintableAngle` (degrees; Game.dll `TerrainDecoration::Load`:
/// the record's value, else 88).
pub const MAX_PAINTABLE_ANGLE: f32 = 88.0;

/// A terrain patch's triangles: the mesh's faces whose mean vertex normal, turned by `rotation`
/// (the placement without its scale), has an up component of at least cos(`max_angle_deg`). Same vertex values as
/// the decoration's own parts (winding reversed the same way), only those the triangles use, in first-use order (the
/// layers blend, so the triangle order stays). `None` when no face qualifies.
pub fn patch_mesh(msh: &gd_formats::msh::Mesh, rotation: Mat3, max_angle_deg: f32) -> Option<Mesh> {
    let v = &msh.vertices;
    let n = msh.num_vertices as usize;
    if v.normals.len() != n {
        return None;
    }
    let angle = if max_angle_deg.abs() > 8192.0_f32.to_degrees() {
        max_angle_deg % 360.0
    } else {
        max_angle_deg
    };
    let cos = angle.to_radians().cos();
    let up = rotation.transpose().y_axis;
    let mut idx: Vec<u16> = Vec::new();
    for t in msh.indices.as_chunks::<3>().0 {
        let nn = t
            .iter()
            .map(|&i| Vec3::from(v.normals.get(i as usize).copied().unwrap_or_default()))
            .sum::<Vec3>()
            * 0.333_333_34;
        if up.dot(nn) >= cos {
            idx.extend_from_slice(&[t[0], t[2], t[1]]);
        }
    }
    if idx.is_empty() {
        return None;
    }
    let mut remap = vec![u32::MAX; n];
    let mut used: Vec<u32> = Vec::new();
    for i in &mut idx {
        let r = &mut remap[usize::from(*i)];
        if *r == u32::MAX {
            *r = used.len() as u32;
            used.push(u32::from(*i));
        }
        *i = *r as u16;
    }
    let tangents = crate::model::msh_tangents(msh);
    let gather = |src: &[[f32; 3]]| used.iter().map(|&u| src[u as usize]).collect();
    Some(Mesh {
        positions: gather(&v.positions),
        normals: gather(&v.normals),
        tangents: if tangents.is_empty() {
            Vec::new()
        } else {
            used.iter().map(|&u| tangents[u as usize]).collect()
        },
        indices: Indices::U16(idx),
        ..Mesh::new()
    })
}

/// A terrain patch's material: the level terrain's layer textures and parameters (`level`), the patch's
/// opacities over its `width`×`depth` texel grid whose corner is `corner` (world x / z: the level origin plus
/// the entity's rounded region-local x / z, minus half the grid).
pub fn patch_material(
    level: &GdTerrainMaterial,
    patch: &gd_formats::map::level::TerrainPatch,
    corner: Vec3,
    images: &mut Assets<Image>,
) -> Option<GdTerrainMaterial> {
    let n = (level.params.origin.w as usize).min(patch.layers.len());
    let cells = patch.width as usize * patch.depth as usize;
    let mut params = level.params;
    let mut data = vec![0u8; n * cells];
    let mut any = false;
    for (i, l) in patch.layers.iter().take(n).enumerate() {
        params.layers[i].z = 0.0;
        if let Some(w) = l.as_ref().filter(|w| w.len() == cells) {
            data[i * cells..(i + 1) * cells].copy_from_slice(w);
            params.layers[i].z = 1.0;
            any = true;
        }
    }
    if !any {
        return None;
    }
    params.origin = corner.extend(n as f32);
    params.grid = Vec4::new(
        patch.width as f32,
        patch.depth as f32,
        level.params.grid.z,
        1.0,
    );
    let opacity = array_image(
        patch.width,
        patch.depth,
        n as u32,
        TextureFormat::R8Unorm,
        data,
        1,
    );
    Some(GdTerrainMaterial {
        params,
        opacity: images.add(opacity),
        ..level.clone()
    })
}

/// Terrain quality 3 from `detailLevel`: sets each terrain material's quality flag when the options change (a new
/// level material takes it in [`TerrainCpu::material`], its patches copy it). PORT: the engine also needs its deferred flag
/// (`GraphicsEngineOptions.flags` bit 0x80000, generation 7 / 8); the port is always deferred-like.
pub fn sync_terrain_quality(
    options: Res<gd_game_core::options::GameOptions>,
    mut mats: ResMut<Assets<GdTerrainMaterial>>,
) {
    let q = if is_ultra(&options) { 1.0 } else { 0.0 };
    let stale: Vec<_> = mats
        .iter()
        .filter(|(_, m)| m.params.grid.z != q)
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        if let Some(m) = mats.get_mut(id) {
            m.params.grid.z = q;
        }
    }
}

/// `detailLevel` ultra: terrain quality 3.
pub fn is_ultra(options: &gd_game_core::options::GameOptions) -> bool {
    options.quality(Opt::DetailLevel) == "ultra"
}

const BLOCK: usize = 9;
/// Blocks per side of a terrain mesh chunk, 36 cells: the grass chunks' size.
const CHUNK: usize = 4;

/// The terrain's blocks of 9×9 cells as the engine culls them, local AABBs
/// (min, max), over the block-aligned cell range `xs` × `zs` (a mesh chunk). Engine.dll
/// `TerrainBase::ConstructBlocks`:
/// ⌈(w − 1) / 9⌉ × ⌈(h − 1) / 9⌉ blocks, block (i, j) spans
/// the vertices 9i ..= min(9i + 9, w − 1) (same in z); its box
/// (`TerrainBlock::ComputeBounds`) covers them in x / z and their height range in y.
/// `Terrain::AddToScene` adds the blocks in the view frustum as
/// one render batch whose box is their union
/// (`TerrainRenderInterfaceBase::AddToScene`): that, not the
/// level's whole terrain, is what the scene bounds see.
fn terrain_blocks(t: &Terrain, xs: Range<usize>, zs: Range<usize>) -> SceneBlocks {
    let w = t.width as usize;
    let mut out = Vec::new();
    for z0 in zs.clone().step_by(BLOCK) {
        let z1 = (z0 + BLOCK).min(zs.end);
        for x0 in xs.clone().step_by(BLOCK) {
            let x1 = (x0 + BLOCK).min(xs.end);
            let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
            for z in z0..=z1 {
                for x in x0..=x1 {
                    let y = t.heights[z * w + x];
                    lo = lo.min(y);
                    hi = hi.max(y);
                }
            }
            out.push((
                Vec3::new(x0 as f32, lo, z0 as f32),
                Vec3::new(x1 as f32, hi, z1 as f32),
            ));
        }
    }
    SceneBlocks::new(out)
}

pub struct TerrainChunk {
    pub mesh: Mesh,
    pub blocks: SceneBlocks,
}

pub struct TerrainCpu {
    pub chunks: Vec<TerrainChunk>,
    pub grass: super::grass::TerrainGrass,
    /// The `TerrainType` record of each layer (`None`: the fallback texture); [`TerrainCpu::compose`] copies their
    /// textures into `colors` / `normals`.
    layers: Vec<Option<Sym>>,
    colors: Vec<u8>,
    normals: Vec<u8>,
    opacity: Image,
    params: TerrainParams,
}

impl TerrainCpu {
    /// The chunks and the level material; `ultra`: terrain quality 3 ([`is_ultra`], `grid.z`).
    pub fn material(
        self,
        origin: Vec3,
        ultra: bool,
        images: &mut Assets<Image>,
        defaults: &GdDefaults,
    ) -> (Vec<TerrainChunk>, GdTerrainMaterial) {
        debug_assert!(self.colors.len() == self.layers.len() * layer_bytes());
        let mut params = self.params;
        params.origin = origin.extend(params.origin.w);
        params.grid.z = if ultra { 1.0 } else { 0.0 };
        let n = self.layers.len() as u32;
        let mips = LAYER_SIZE.ilog2() + 1;
        let repeat = ImageSampler {
            anisotropy: 8,
            ..ImageSampler::REPEAT
        };
        let mut colors = array_image(
            LAYER_SIZE,
            LAYER_SIZE,
            n,
            TextureFormat::Rgba8Unorm,
            self.colors,
            mips,
        );
        colors.sampler = repeat;
        let mut normals = array_image(
            LAYER_SIZE,
            LAYER_SIZE,
            n,
            TextureFormat::Rgba8Unorm,
            self.normals,
            mips,
        );
        normals.sampler = repeat;
        let m = GdTerrainMaterial {
            params,
            colors: images.add(colors),
            normals: images.add(normals),
            opacity: images.add(self.opacity),
            depth: defaults.depth.clone(),
        };
        (self.chunks, m)
    }

    /// The layer records' keys, for [`TerrainLayers::ensure`] / [`TerrainLayers::lend`].
    pub fn layer_keys(&self) -> impl Iterator<Item = Sym> + '_ {
        self.layers.iter().flatten().copied()
    }

    /// Copies the layers' textures out of `bag` into the arrays (decoding the ones it lacks); a terrain is built
    /// without them so that no layer is held for the length of a level build.
    pub fn compose(&mut self, data: &GameData, bag: &mut LayerBag) {
        self.colors.reserve_exact(self.layers.len() * layer_bytes());
        self.normals
            .reserve_exact(self.layers.len() * layer_bytes());
        for (i, key) in self.layers.iter().enumerate() {
            let fallback;
            let tex = match key {
                Some(k) => layer_textures(data, bag, *k),
                None => {
                    fallback = LayerTex::fallback();
                    &fallback
                }
            };
            self.colors.extend_from_slice(&tex.color);
            self.normals.extend_from_slice(&tex.normal);
            self.params.layers[i] =
                Vec4::new(if tex.snow { 1.0 } else { 0.0 }, tex.spec_power, 0.0, 0.0);
        }
    }
}

/// The bytes of one layer's color (or normal) texture with its mips.
const fn layer_bytes() -> usize {
    let (mut size, mut total) = (LAYER_SIZE as usize, 0);
    while size > 0 {
        total += size * size * 4;
        size /= 2;
    }
    total
}

// `i` indexes the layer list, the layer table and the mask bit together. `high`: the terrain quality
// ([`super::grass::GrassQuality`]), for the grass blades.
#[allow(clippy::needless_range_loop)] // indexes several parallel grids
pub fn build(
    t: &Terrain,
    data: &GameData,
    high: bool,
) -> anvil_platform::error::Result<TerrainCpu> {
    let (w, h) = (t.width as usize, t.height as usize);
    let hgt = |x: usize, z: usize| t.heights[z.min(h - 1) * w + x.min(w - 1)];
    // TerrainRT normal (`TerrainRT::ComputeNormal`): (h[x−1]−h[x+1], 2, h[z−1]−h[z+1]), doubled at edges. From the
    // level's heights, so the chunks' shared edge vertices match.
    let normal = |x: usize, z: usize| {
        let mut dx = hgt(x.saturating_sub(1), z) - hgt(x + 1, z);
        if x == 0 || x == w - 1 {
            dx *= 2.0;
        }
        let mut dz = hgt(x, z.saturating_sub(1)) - hgt(x, z + 1);
        if z == 0 || z == h - 1 {
            dz *= 2.0;
        }
        Vec3::new(dx, 2.0, dz).normalize().to_array()
    };
    // Terrain holes: a vertex is invisible when bit 0 of its first layer-mask
    // byte is clear (Engine.dll `TerrainRT::IsInvisible`); a cell
    // is left out when its own (lowest x, lowest z) corner is (the
    // TerrainRT index builders `TerrainRT::BuildIndices` / `TerrainRT::BuildBlockIndices` test only that
    // vertex), revealing water, caves and set pieces below.
    let bpv = t.layers.len() / 8 + 1;
    let visible = |x: usize, z: usize| {
        t.layer_mask
            .get((z * w + x) * bpv)
            .is_none_or(|m| m & 1 != 0)
    };
    // Mesh chunks of CHUNK × CHUNK blocks, terrain-local like the single grid; at most 37 × 37
    // vertices, so 16-bit indices.
    let span = CHUNK * BLOCK;
    let mut chunks = Vec::new();
    let mut mesh_scratch = anvil_scene::mesh::MeshScratch::default();
    for z0 in (0..h - 1).step_by(span) {
        let z1 = (z0 + span).min(h - 1);
        for x0 in (0..w - 1).step_by(span) {
            let x1 = (x0 + span).min(w - 1);
            let row = (x1 - x0 + 1) as u16;
            let mut idx = Vec::with_capacity((x1 - x0) * (z1 - z0) * 6);
            for z in z0..z1 {
                for x in x0..x1 {
                    if !visible(x, z) {
                        continue;
                    }
                    let i = (z - z0) as u16 * row + (x - x0) as u16;
                    let (a, b, c, d) = (i, i + 1, i + row, i + row + 1);
                    // Counter-clockwise seen from +Y.
                    idx.extend_from_slice(&[a, c, b, b, c, d]);
                }
            }
            if idx.is_empty() {
                continue;
            }
            let n = (x1 - x0 + 1) * (z1 - z0 + 1);
            let mut positions = Vec::with_capacity(n);
            let mut normals = Vec::with_capacity(n);
            let mut uvs = Vec::with_capacity(n);
            for z in z0..=z1 {
                for x in x0..=x1 {
                    positions.push([x as f32, hgt(x, z), z as f32]);
                    normals.push(normal(x, z));
                    uvs.push([x as f32, z as f32]);
                }
            }
            let mut mesh = Mesh {
                positions,
                normals,
                uv0: uvs,
                indices: Indices::U16(idx),
                ..Mesh::new()
            };
            // Opaque and depth-tested: the triangle order is free. The vertices only hole cells use drop out.
            mesh.optimize(true, &mut mesh_scratch);
            chunks.push(TerrainChunk {
                mesh,
                blocks: terrain_blocks(t, x0..x1, z0..z1),
            });
        }
    }

    let n = t.layers.len().clamp(1, MAX_LAYERS);
    let (cw, ch) = (w - 1, h - 1);
    let stride = t.layer_mask.len() / (w * h).max(1);
    let mut opacity = Vec::with_capacity(n * cw * ch * 2);
    let layers = [Vec4::ZERO; MAX_LAYERS];
    let mut keys = Vec::with_capacity(n);
    for i in 0..n {
        let layer = t.layers.get(i);
        keys.push(layer.map(|l| Sym::new(&l.name)));
        let bit = i + 1;
        for z in 0..ch {
            for x in 0..cw {
                let wt = match layer.and_then(|l| l.weights.as_ref()) {
                    Some(wts) if i > 0 => wts.get(z * cw + x).copied().unwrap_or(0),
                    _ => 255,
                };
                let v = (z * w + x) * stride;
                let present = stride == 0
                    || (t.layer_mask.get(v).is_some_and(|m| m & 1 != 0)
                        && t.layer_mask
                            .get(v + bit / 8)
                            .is_some_and(|m| m & (1 << (bit % 8)) != 0));
                opacity.push(wt);
                opacity.push(if present { 255 } else { 0 });
            }
        }
    }
    let opacity_img = array_image(
        cw as u32,
        ch as u32,
        n as u32,
        TextureFormat::Rg8Unorm,
        opacity,
        1,
    );
    Ok(TerrainCpu {
        chunks,
        grass: super::grass::build(t, data, high),
        layers: keys,
        colors: Vec::new(),
        normals: Vec::new(),
        opacity: opacity_img,
        params: TerrainParams {
            origin: Vec4::new(0.0, 0.0, 0.0, n as f32),
            grid: Vec4::new(cw as f32, ch as f32, 0.0, 0.0),
            layers,
        },
    })
}

fn array_image(
    w: u32,
    h: u32,
    layers: u32,
    format: TextureFormat,
    data: Vec<u8>,
    mips: u32,
) -> Image {
    let mut image = Image::layered(w, h, layers, mips, format, data);
    image.view = TextureViewDimension::D2Array;
    image
}

/// `TerrainType`'s `specularPower` when the record has none.
const TERRAIN_SPECULAR_POWER: f32 = 10.0;

pub struct LayerTex {
    color: Vec<u8>,
    normal: Vec<u8>,
    snow: bool,
    spec_power: f32,
}

impl LayerTex {
    fn fallback() -> Self {
        Self {
            color: solid([255, 0, 255, 255]),
            normal: solid([128, 128, 255, 0]),
            snow: false,
            spec_power: TERRAIN_SPECULAR_POWER,
        }
    }
}

/// The `TerrainType` records of a terrain's layers, as [`TerrainLayers::lend`] keys them.
pub fn layer_keys(t: &Terrain) -> ArrayVec<Sym, MAX_LAYERS> {
    t.layers
        .iter()
        .take(MAX_LAYERS)
        .map(|l| Sym::new(&l.name))
        .collect()
}

/// The decoded layer textures by `TerrainType` record, owned here. A level build decodes none: its layers are
/// started once each ([`TerrainLayers::ensure`], one decode job per record however many levels need it), and a
/// built level takes its layers from the store when all are in ([`TerrainLayers::lend`]), copies them into its
/// arrays ([`TerrainCpu::compose`]) and hands them back ([`TerrainLayers::restore`]): no layer is shared between
/// threads. The main-menu scene instead lends to its build job, which decodes what is stored nowhere. The last
/// [`LAYERS_WARM`] layers used stay decoded.
///
/// PORT: the engine frees a released resource 5 s after its last use; this keeps a count-bounded recent set instead.
#[derive(Default)]
pub struct TerrainLayers {
    slots: Vec<LayerSlot>,
    /// Layers being decoded ([`TerrainLayers::ensure`]).
    loading: Vec<(Sym, anvil_tasks::Job<LayerTex>)>,
    clock: u64,
    /// Bumped by [`TerrainLayers::clear`]: a bag lent before it is dropped on its return.
    epoch: u32,
}
anvil_ecs::resources!(TerrainLayers);

struct LayerSlot {
    key: Sym,
    /// `None` while lent to `lender`.
    tex: Option<LayerTex>,
    used: u64,
    lender: u32,
}

/// The layers one build works with, by value ([`TerrainLayers`]).
#[derive(Default)]
pub struct LayerBag {
    epoch: u32,
    lender: u32,
    layers: Vec<(Sym, LayerTex)>,
}

const LAYERS_WARM: usize = 48;

impl TerrainLayers {
    pub fn clear(&mut self) {
        self.slots.clear();
        self.loading.clear();
        self.epoch += 1;
    }

    pub fn count(&self) -> usize {
        self.slots.iter().filter(|s| s.tex.is_some()).count()
    }

    /// Starts the decode of each of `keys` that is neither stored, lent nor already decoding.
    pub fn ensure(&mut self, data: &GameData, keys: &[Sym]) {
        for &key in keys {
            self.clock += 1;
            if let Some(s) = self.slots.iter_mut().find(|s| s.key == key) {
                s.used = self.clock;
            } else if !self.loading.iter().any(|(k, _)| *k == key) {
                let data = *data;
                self.loading.push((
                    key,
                    anvil_tasks::Job::spawn(move || decode_layer(&data, key)),
                ));
            }
        }
    }

    /// Files the finished decodes.
    pub fn poll(&mut self) {
        let mut i = 0;
        while i < self.loading.len() {
            let Some(tex) = self.loading[i].1.poll() else {
                i += 1;
                continue;
            };
            let (key, _) = self.loading.swap_remove(i);
            self.clock += 1;
            self.slots.push(LayerSlot {
                key,
                tex: Some(tex),
                used: self.clock,
                lender: 0,
            });
        }
        self.evict();
    }

    /// Whether every one of `keys` is stored.
    pub fn ready(&self, keys: impl IntoIterator<Item = Sym>) -> bool {
        keys.into_iter()
            .all(|k| self.slots.iter().any(|s| s.key == k && s.tex.is_some()))
    }

    /// Moves the stored layers among `keys` into a bag for build `lender`.
    pub fn lend(&mut self, keys: &[Sym], lender: u32) -> LayerBag {
        let mut bag = LayerBag {
            epoch: self.epoch,
            lender,
            layers: Vec::with_capacity(keys.len()),
        };
        for s in &mut self.slots {
            if keys.contains(&s.key)
                && let Some(tex) = s.tex.take()
            {
                s.lender = lender;
                bag.layers.push((s.key, tex));
            }
        }
        bag
    }

    /// Takes back the layers of a finished build, the ones it decoded too.
    pub fn restore(&mut self, bag: LayerBag) {
        if bag.epoch != self.epoch {
            return;
        }
        for (key, tex) in bag.layers {
            self.clock += 1;
            let used = self.clock;
            match self.slots.iter_mut().find(|s| s.key == key) {
                Some(s) if s.tex.is_none() && s.lender == bag.lender => {
                    s.tex = Some(tex);
                    s.used = used;
                }
                Some(_) => {}
                None => self.slots.push(LayerSlot {
                    key,
                    tex: Some(tex),
                    used,
                    lender: bag.lender,
                }),
            }
        }
        self.evict();
    }

    fn evict(&mut self) {
        while self.count() > LAYERS_WARM {
            let oldest = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.tex.is_some())
                .min_by_key(|(_, s)| s.used)
                .map_or(0, |(i, _)| i);
            self.slots.swap_remove(oldest);
        }
    }

    /// Every build was dropped (the world was replaced): nothing is lent any more.
    pub fn cancel_all(&mut self) {
        self.slots.retain(|s| s.tex.is_some());
    }
}

fn load_tex(data: &GameData, path: &str) -> anvil_platform::error::Result<Vec<u8>> {
    let tex = Tex::parse_owned(data.vfs.read(path)?)?;
    let dds = &tex.frames[0];
    let rgba = dds.decode_rgba8(0)?;
    Ok(with_mips(
        resample(rgba, dds.width, dds.height, LAYER_SIZE),
        LAYER_SIZE,
    ))
}

/// The decoded layer of `key` in `bag`: the one lent to this build, else decoded here and kept in the bag.
fn layer_textures<'a>(data: &GameData, bag: &'a mut LayerBag, key: Sym) -> &'a LayerTex {
    if let Some(i) = bag.layers.iter().position(|(k, _)| *k == key) {
        return &bag.layers[i].1;
    }
    bag.layers.push((key, decode_layer(data, key)));
    &bag.layers[bag.layers.len() - 1].1
}

fn decode_layer(data: &GameData, key: Sym) -> LayerTex {
    let rec = data.db.get(key.as_str());
    let s = |k: &str| rec.and_then(|r| r.str(k));
    let color = s("TextureFileName1")
        .ok_or_else(|| anvil_platform::err!("no TextureFileName1"))
        .and_then(|p| load_tex(data, p));
    let normal = s("BumpMapFileName1").map(|p| load_tex(data, p));
    LayerTex {
        color: color.unwrap_or_else(|e| {
            warn!("terrain layer ", key, ": ", e);
            solid([255, 0, 255, 255])
        }),
        normal: match normal {
            Some(Ok(n)) => n,
            _ => solid([128, 128, 255, 0]),
        },
        snow: s("ShaderFileName").is_some_and(|p| {
            p.as_bytes()
                .windows(4)
                .any(|w| w.eq_ignore_ascii_case(b"snow"))
        }),
        spec_power: rec
            .and_then(|r| r.f32("specularPower"))
            .unwrap_or(TERRAIN_SPECULAR_POWER)
            .max(1e-3),
    }
}

fn solid(c: [u8; 4]) -> Vec<u8> {
    let base: Vec<u8> = core::iter::repeat_n(c, (LAYER_SIZE * LAYER_SIZE) as usize)
        .flatten()
        .collect();
    with_mips(base, LAYER_SIZE)
}

/// Bilinear resample of `src` (`w`×`h` RGBA8) to `size`²; at `size`² already the samples land on the texels, so
/// `src` comes back as it is.
fn resample(src: Vec<u8>, w: u32, h: u32, size: u32) -> Vec<u8> {
    if w == size && h == size {
        return src;
    }
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        let fy = ((y as f32 + 0.5) * h as f32 / size as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let (y0, ty) = (fy.floor() as u32, fy.fract());
        let y1 = (y0 + 1).min(h - 1);
        for x in 0..size {
            let fx = ((x as f32 + 0.5) * w as f32 / size as f32 - 0.5).clamp(0.0, (w - 1) as f32);
            let (x0, tx) = (fx.floor() as u32, fx.fract());
            let x1 = (x0 + 1).min(w - 1);
            for c in 0..4 {
                let p = |xx: u32, yy: u32| src[((yy * w + xx) * 4 + c) as usize] as f32;
                let a = p(x0, y0) * (1.0 - tx) + p(x1, y0) * tx;
                let b = p(x0, y1) * (1.0 - tx) + p(x1, y1) * tx;
                out[((y * size + x) * 4 + c) as usize] = (a * (1.0 - ty) + b * ty).round() as u8;
            }
        }
    }
    out
}

/// `out` (a `size`² RGBA8 level) followed by its box-filtered mips down to 1², each built from the one before.
fn with_mips(mut out: Vec<u8>, size: u32) -> Vec<u8> {
    let mut total = 0;
    let mut s = size as usize;
    while s > 0 {
        total += s * s * 4;
        s /= 2;
    }
    out.reserve_exact(total - out.len());
    let mut src = 0;
    let mut s = size;
    while s > 1 {
        let n = s / 2;
        let dst = out.len();
        out.resize(dst + (n * n * 4) as usize, 0);
        let (prev, next) = out.split_at_mut(dst);
        let level = &prev[src..];
        for y in 0..n {
            for x in 0..n {
                for c in 0..4 {
                    let p = |xx: u32, yy: u32| level[((yy * s + xx) * 4 + c) as usize] as u32;
                    let sum = p(2 * x, 2 * y)
                        + p(2 * x + 1, 2 * y)
                        + p(2 * x, 2 * y + 1)
                        + p(2 * x + 1, 2 * y + 1);
                    next[((y * n + x) * 4 + c) as usize] = sum.div_ceil(4) as u8;
                }
            }
        }
        src = dst;
        s = n;
    }
    out
}
