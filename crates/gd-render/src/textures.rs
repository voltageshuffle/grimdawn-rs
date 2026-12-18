//! `.tex` → `Image`, cached by path. BC blocks are uploaded as-is.
//!
//! The engine creates every texture UNORM and lights in gamma space: every texture uploads UNORM
//! and is sampled raw (the stored gamma bytes), no sRGB storage or sRGB views anywhere.
use crate::gfx::weather_ribbon::RibbonMaterial;
use crate::prelude::*;
use anvil_scene::image::ImageSampler;
use anvil_scene::image::{TextureFormat, TextureViewDimension};
use gd_formats::sym::{Sym, SymTable};
use gd_formats::tex::{Dds, PixelFormat, Tex};
use gd_game_core::data::GameData;

/// Asset handles by interned path ([`Sym`]), one slot per name, held weakly: a hit recovers a strong handle while the asset lives, so an asset
/// goes when its last user drops it (PORT: no timed unload) — unless it is one of the last
/// [`gd_game_core::weak_cache::RECENT`] handed out. `X`: facts kept with the asset (a flipbook's frame count). A file
/// that failed to load stays failed until [`WeakHandles::clear`].
pub struct WeakHandles<A: Asset, X: Copy = ()> {
    slots: SymTable<Slot<A, X>>,
    recent: gd_game_core::weak_cache::Recent<Held<A>>,
}

enum Slot<A: Asset, X> {
    Failed,
    Loaded(WeakHandle<A>, X),
}

struct Held<A: Asset>(Handle<A>);

impl<A: Asset> Clone for Held<A> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<A: Asset> gd_game_core::weak_cache::Shared for Held<A> {
    fn id(&self) -> usize {
        anvil_platform::collections::hash_one(self.0.id()) as usize
    }
}

impl<A: Asset, X: Copy> Default for WeakHandles<A, X> {
    fn default() -> Self {
        Self {
            slots: SymTable::new(),
            recent: Default::default(),
        }
    }
}

impl<A: Asset, X: Copy> WeakHandles<A, X> {
    pub fn live(&self) -> usize {
        self.slots
            .values()
            .iter()
            .filter(|v| matches!(v, Slot::Loaded(w, _) if w.is_alive()))
            .count()
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        self.recent.clear();
    }

    /// `Some(handle)` for a live entry (kept warm), `Some(None)` for a failed load, `None` when never loaded or gone.
    pub fn get(&mut self, key: Sym) -> Option<Option<(Handle<A>, X)>> {
        match self.slots.get(key)? {
            Slot::Failed => Some(None),
            Slot::Loaded(w, x) => {
                let h = w.upgrade()?;
                self.recent.keep(&Held(h.clone()));
                Some(Some((h, *x)))
            }
        }
    }

    /// Records the asset loaded for `key` (`None`: the load failed); a loaded one is kept warm.
    pub fn insert(&mut self, key: Sym, value: Option<(&Handle<A>, X)>) {
        if let Some((h, _)) = value {
            self.recent.keep(&Held(h.clone()));
        }
        self.slots.insert(
            key,
            match value {
                Some((h, x)) => Slot::Loaded(h.downgrade(), x),
                None => Slot::Failed,
            },
        );
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Data,
    Gray,
    Gray75,
    Cube,
}

#[derive(Default)]
pub struct Textures {
    cache: [WeakHandles<Image, u8>; 4],
    /// Ribbon materials by texture, one table for each blend ([`Textures::ribbon_material`]).
    ribbons: [WeakHandles<RibbonMaterial>; 2],
    loading: Vec<anvil_tasks::Job<(Sym, Option<(Image, u8)>)>>,
    /// By [`Sym::index`]: a decode of that name is running.
    in_flight: Vec<bool>,
    fresh: gd_game_core::weak_cache::Fresh<Handle<Image>>,
}
anvil_ecs::resources!(Textures);

pub struct TexturePlugin;

impl Textures {
    pub fn count(&self) -> usize {
        self.cache.iter().map(WeakHandles::live).sum()
    }

    pub fn clear(&mut self) {
        self.cache.iter_mut().for_each(WeakHandles::clear);
        self.ribbons.iter_mut().for_each(WeakHandles::clear);
        self.loading.clear();
        self.in_flight.clear();
        self.fresh.clear();
    }

    /// The ribbon material of the texture `key`, alpha-blended or `additive`: one per look, shared by every trail and
    /// beam that draws with it (held weakly like the textures).
    pub fn ribbon_material(
        &mut self,
        data: &GameData,
        key: Sym,
        additive: bool,
        images: &mut Assets<Image>,
        materials: &mut Assets<RibbonMaterial>,
    ) -> Handle<RibbonMaterial> {
        if let Some(Some((h, ()))) = self.ribbons[additive as usize].get(key) {
            return h;
        }
        let img = self.get(data, key, images);
        let h = materials.add(RibbonMaterial::new(img, additive));
        self.ribbons[additive as usize].insert(key, Some((&h, ())));
        h
    }

    /// Whether [`Textures::get`] of `path` costs nothing (loaded, or failed before). Otherwise its decode starts in
    /// the background and this is false.
    pub fn ready(&mut self, data: &GameData, key: Sym) -> bool {
        self.load(data, key).is_some()
    }

    /// [`Self::ready`] that also hands out a decoded texture's strong handle into `held`, so a caller waiting on
    /// several textures keeps the ones already in from being dropped before the last one arrives.
    pub fn ready_held(&mut self, data: &GameData, key: Sym, held: &mut Vec<Handle<Image>>) -> bool {
        match self.load(data, key) {
            Some(h) => {
                held.extend(h);
                true
            }
            None => false,
        }
    }

    /// The texture once decoded (`Some(None)`: it failed), else `None` with its background decode started.
    fn load(&mut self, data: &GameData, key: Sym) -> Option<Option<Handle<Image>>> {
        let kind = Kind::Data;
        if let Some(h) = self.hit(kind, key) {
            return Some(h.map(|(h, _)| h));
        }
        if key.index() >= self.in_flight.len() {
            self.in_flight
                .resize(Sym::count().max(key.index() + 1), false);
        }
        if !core::mem::replace(&mut self.in_flight[key.index()], true) {
            let data = *data;
            self.loading.push(anvil_tasks::Job::spawn(move || {
                let name = key.as_str();
                let img = decode(&data, name)
                    .inspect_err(|e| warn!("texture ", name, ": ", e))
                    .ok();
                (key, img)
            }));
        }
        None
    }

    fn hit(&mut self, kind: Kind, key: Sym) -> Option<Option<(Handle<Image>, u8)>> {
        self.cache[kind as usize].get(key)
    }

    fn insert(&mut self, kind: Kind, key: Sym, h: Option<(&Handle<Image>, u8)>) {
        self.cache[kind as usize].insert(key, h);
    }

    /// The first frame desaturated to its luma (alpha kept): the UI's
    /// `desaturate` style (PORT: Rec. 601 luma in gamma space).
    pub fn get_gray(
        &mut self,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
    ) -> Option<Handle<Image>> {
        self.shaded(Kind::Gray, data, key, images, |p| {
            let l = (0.299f32 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32)
                .round()
                .min(255.0) as u8;
            p[..3].fill(l);
        })
    }

    /// The first frame through the UI's `grayscale75` shader (`basictexture.ssh` `psGrayscale75`, ps_1_1): rgb =
    /// `0.25 * rgb + 0.75 * luma` with luma = `0.2126 R + 0.7152 G + 0.0722 B` (alpha kept; the shader's texel × vertex
    /// colour, white here), in gamma space.
    pub fn get_gray75(
        &mut self,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
    ) -> Option<Handle<Image>> {
        self.shaded(Kind::Gray75, data, key, images, |p| {
            let l = 0.2126f32 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32;
            for c in &mut p[..3] {
                *c = (0.25 * *c as f32 + 0.75 * l).round().min(255.0) as u8;
            }
        })
    }

    /// A texture's first frame with `f` applied to each RGBA texel, cached under `kind`.
    fn shaded(
        &mut self,
        kind: Kind,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
        f: impl Fn(&mut [u8; 4]),
    ) -> Option<Handle<Image>> {
        if let Some(h) = self.hit(kind, key) {
            return h.map(|(h, _)| h);
        }
        let h = data
            .vfs
            .read(key.as_str())
            .ok()
            .and_then(|b| Tex::parse_owned(b).ok())
            .and_then(|t| {
                let fr = t.frames.first()?;
                let mut px = fr.decode_rgba8(0).ok()?;
                px.as_chunks_mut::<4>().0.iter_mut().for_each(f);
                Some(images.add(Image::new(
                    fr.width,
                    fr.height,
                    TextureFormat::Rgba8Unorm,
                    px,
                )))
            });
        self.insert(kind, key, h.as_ref().map(|h| (h, 0)));
        h
    }
}

impl Plugin for TexturePlugin {
    fn build(&self, app: &mut App) {
        app.init_default::<Textures>()
            .add_systems(First, collect_texture_loads);
    }
}

fn collect_texture_loads(
    mut textures: ResMut<Textures>,
    mut images: ResMut<Assets<Image>>,
    fast: Option<Res<crate::model::LoadFast>>,
) {
    textures.fresh.tick();
    if textures.loading.is_empty() {
        return;
    }
    let textures = &mut *textures;
    let deadline = anvil_platform::time::Instant::now() + crate::model::finish_budget(fast);
    let mut done = 0;
    let mut i = 0;
    while i < textures.loading.len() {
        // The rest stay queued (finished tasks keep their result) for the next frame.
        if done > 0 && anvil_platform::time::Instant::now() >= deadline {
            break;
        }
        let Some((key, img)) = textures.loading[i].poll() else {
            i += 1;
            continue;
        };
        drop(textures.loading.swap_remove(i));
        textures.in_flight[key.index()] = false;
        done += 1;
        textures.put(key, img, &mut images);
        if let Some(Some((h, _))) = textures.hit(Kind::Data, key) {
            textures.fresh.hold(h);
        }
    }
}

/// The decoded image and its [`min_alpha`].
pub fn decode(data: &GameData, key: &str) -> anvil_platform::error::Result<(Image, u8)> {
    data.vfs
        .read(key)
        .and_then(Tex::parse_owned)
        .and_then(|mut t| dds_to_image(t.frames.swap_remove(0)))
        .map(|img| {
            let a = min_alpha(&img);
            (img, a)
        })
}

impl Textures {
    pub fn get(
        &mut self,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
    ) -> Option<Handle<Image>> {
        self.get_with(data, key, images, true).map(|(h, _)| h)
    }

    /// [`Textures::get`] with the texture's minimum alpha ([`min_alpha`]).
    pub fn get_alpha(
        &mut self,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
    ) -> Option<(Handle<Image>, u8)> {
        self.get_with(data, key, images, true)
    }

    /// [`Textures::get`] of a texture path stored inside a `.msh` material. Stock meshes keep their authoring-time
    /// paths (`Sandbox/...`, folders since renamed) and the records that use them replace the textures
    /// (`baseTexture` / `bumpTexture`). The engine's resource loader logs the miss
    /// ("Couldn't load resource ... (file not found)") and goes on with the default texture, as the port
    /// does (white), so a miss here is only a debug line.
    pub fn get_embedded(
        &mut self,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
    ) -> Option<Handle<Image>> {
        self.get_with(data, key, images, false).map(|(h, _)| h)
    }

    /// [`Textures::get_embedded`] with the texture's minimum alpha ([`min_alpha`]).
    pub fn get_embedded_alpha(
        &mut self,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
    ) -> Option<(Handle<Image>, u8)> {
        self.get_with(data, key, images, false)
    }

    fn get_with(
        &mut self,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
        warn_miss: bool,
    ) -> Option<(Handle<Image>, u8)> {
        let kind = Kind::Data;
        if let Some(h) = self.hit(kind, key) {
            return h;
        }
        let img = decode(data, key.as_str()).inspect_err(|e| {
            if warn_miss {
                warn!("texture ", key, ": ", e);
            } else {
                debug!("texture ", key, ": ", e);
            }
        });
        let h = img.ok().map(|(img, a)| (images.add(img), a));
        self.insert(kind, key, h.as_ref().map(|(h, a)| (h, *a)));
        h
    }

    pub fn cached(&mut self, key: Sym) -> bool {
        self.hit(Kind::Data, key).is_some()
    }

    /// Files an image decoded elsewhere ([`decode`], `None`: it failed) for `key`, unless it is loaded already.
    pub fn put(&mut self, key: Sym, img: Option<(Image, u8)>, images: &mut Assets<Image>) {
        let kind = Kind::Data;
        if self.hit(kind, key).is_some() {
            return;
        }
        let h = img.map(|(img, a)| (images.add(img), a));
        self.insert(kind, key, h.as_ref().map(|(h, a)| (h, *a)));
    }
}

impl Textures {
    /// A cube map (`.tex` with 6 faces, D3D face order +X −X +Y −Y +Z −Z, the
    /// same as Vulkan's), every stored mip, UNORM; `None` if it is not a cube.
    pub fn get_cube(
        &mut self,
        data: &GameData,
        key: Sym,
        images: &mut Assets<Image>,
    ) -> Option<Handle<Image>> {
        if let Some(h) = self.hit(Kind::Cube, key) {
            return h.map(|(h, _)| h);
        }
        let h = data
            .vfs
            .read(key.as_str())
            .ok()
            .and_then(|b| Tex::parse_owned(b).ok())
            .and_then(|t| {
                let dds = t.frames.into_iter().next()?;
                let format = match dds.format {
                    PixelFormat::Bc1 => TextureFormat::Bc1RgbaUnorm,
                    PixelFormat::Bc2 => TextureFormat::Bc2RgbaUnorm,
                    PixelFormat::Bc3 => TextureFormat::Bc3RgbaUnorm,
                    PixelFormat::Bgra8 | PixelFormat::Bgrx8 => TextureFormat::Bgra8Unorm,
                    _ => return None,
                };
                if dds.faces != 6 || dds.width % 4 != 0 {
                    return None;
                }
                let mut img =
                    Image::layered(dds.width, dds.height, 6, dds.mip_levels, format, dds.data);
                img.view = TextureViewDimension::Cube;
                Some(images.add(img))
            });
        if h.is_none() {
            warn!("cube texture ", key, ": not a usable cube map");
        }
        self.insert(Kind::Cube, key, h.as_ref().map(|h| (h, 0)));
        h
    }
}

/// The `anisotropicFiltering` option (`GraphicsEngine::UpdateFromOptions`: the literal level, 1 to 16). PORT: read at
/// load, so textures already loaded keep theirs.
static ANISOTROPY: anvil_platform::sync::atomic::AtomicU32 =
    anvil_platform::sync::atomic::AtomicU32::new(8);

pub fn set_anisotropy(level: i32) {
    ANISOTROPY.store(
        level.clamp(1, 16) as u32,
        anvil_platform::sync::atomic::Ordering::Relaxed,
    );
}

/// The `textureQuality` option (`GraphicsEngine::UpdateFromOptions`: `GraphicsEngine.textureReduction`): the number of
/// top mips a mipmapped texture skips. PORT: read at load, so textures already loaded keep theirs (the engine unloads
/// all resources on a change); the per-directory reduction (`SetDirectoryTextureReduction`) is not ported.
static TEXTURE_REDUCTION: anvil_platform::sync::atomic::AtomicU32 =
    anvil_platform::sync::atomic::AtomicU32::new(0);

/// Mips dropped for a `textureQuality` text (UpdateFromOptions: low 2, medium 1, high and above 0; the option
/// parser's "anything else is medium" applies).
pub fn texture_reduction(quality: &str) -> u32 {
    match quality {
        "low" => 2,
        "high" | "very high" | "ultra" => 0,
        _ => 1,
    }
}

pub fn set_texture_quality(quality: &str) {
    TEXTURE_REDUCTION.store(
        texture_reduction(quality),
        anvil_platform::sync::atomic::Ordering::Relaxed,
    );
}

/// Top mips to skip for a texture of `mips` levels: the global reduction, never past the last level (a texture without
/// a mip chain keeps its only level), and not when the reduced size would break the 4 x 4 block grid of BC formats.
fn skipped_mips(width: u32, height: u32, mips: u32, reduction: u32, block: bool) -> u32 {
    let mut skip = reduction.min(mips.saturating_sub(1));
    while skip > 0 && block && ((width >> skip) % 4 != 0 || (height >> skip) % 4 != 0) {
        skip -= 1;
    }
    skip
}

/// The image of `dds`'s first face; a format uploaded as stored keeps `dds`'s buffer (no copy).
pub fn dds_to_image(dds: Dds) -> anvil_platform::error::Result<Image> {
    let bc_ok = dds.width % 4 == 0 && dds.height % 4 == 0;
    // Only the formats uploaded as they are skip mips; the CPU-decoded ones keep their top level.
    let is_bc = matches!(
        dds.format,
        PixelFormat::Bc1 | PixelFormat::Bc2 | PixelFormat::Bc3
    );
    let raw = (is_bc && bc_ok) || matches!(dds.format, PixelFormat::Bgra8 | PixelFormat::Bgrx8);
    let skip = if raw {
        skipped_mips(
            dds.width,
            dds.height,
            dds.mip_levels,
            TEXTURE_REDUCTION.load(anvil_platform::sync::atomic::Ordering::Relaxed),
            is_bc,
        )
    } else {
        0
    };
    let (width, height) = dds.level_dims(skip);
    let left = dds.mip_levels - skip;
    let stored = dds.format;
    let (format, bytes, mips) = match stored {
        PixelFormat::Bc1 if bc_ok => (TextureFormat::Bc1RgbaUnorm, face0(dds, skip), left),
        PixelFormat::Bc2 if bc_ok => (TextureFormat::Bc2RgbaUnorm, face0(dds, skip), left),
        PixelFormat::Bc3 if bc_ok => (TextureFormat::Bc3RgbaUnorm, face0(dds, skip), left),
        PixelFormat::Bgra8 | PixelFormat::Bgrx8 => {
            (TextureFormat::Bgra8Unorm, face0(dds, skip), left)
        }
        _ => {
            // Odd-sized BC, SNORM bump maps, A8: decoded on the CPU, every stored level (one allocation): the bump
            // maps need their mips, or minified normal taps thrash the texture cache and shimmer.
            let total: usize = (0..dds.mip_levels)
                .map(|l| {
                    let (w, h) = dds.level_dims(l);
                    (w * h) as usize * 4
                })
                .sum();
            let mut rgba = vec![0u8; total];
            let mut at = 0;
            for l in 0..dds.mip_levels {
                let (w, h) = dds.level_dims(l);
                let n = (w * h) as usize * 4;
                dds.decode_level_rgba8_into(0, l, &mut rgba[at..at + n])?;
                at += n;
            }
            (TextureFormat::Rgba8Unorm, rgba, dds.mip_levels)
        }
    };
    let mut img = Image::layered(width, height, 1, mips, format, bytes);
    img.sampler = ImageSampler {
        anisotropy: if mips > 1 {
            ANISOTROPY.load(anvil_platform::sync::atomic::Ordering::Relaxed) as u16
        } else {
            1
        },
        ..ImageSampler::REPEAT
    };
    Ok(img)
}

/// The minimum alpha over every uploaded byte of `img`, as the sampler would see it (BC blocks are read from their
/// endpoints and indices). Fail closed: 0 for no data or a format not handled.
pub fn min_alpha(img: &Image) -> u8 {
    let Some(data) = img.data.as_deref() else {
        return 0;
    };
    match img.format {
        TextureFormat::Bc1RgbaUnorm => {
            for b in data.as_chunks::<8>().0 {
                let c0 = u16::from_le_bytes([b[0], b[1]]);
                let c1 = u16::from_le_bytes([b[2], b[3]]);
                if c0 <= c1 {
                    let idx = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                    // Any 2-bit index equal to 3: both bits set.
                    if idx & (idx >> 1) & 0x5555_5555 != 0 {
                        return 0;
                    }
                }
            }
            255
        }
        TextureFormat::Bc2RgbaUnorm => {
            let mut m = 15u8;
            for b in data.as_chunks::<16>().0 {
                for &x in &b[..8] {
                    m = m.min(x & 15).min(x >> 4);
                }
            }
            m * 17
        }
        TextureFormat::Bc3RgbaUnorm => {
            let mut m = 255u32;
            for b in data.as_chunks::<16>().0 {
                let (a0, a1) = (u32::from(b[0]), u32::from(b[1]));
                let mut bits = 0u64;
                for (i, &x) in b[2..8].iter().enumerate() {
                    bits |= u64::from(x) << (8 * i);
                }
                for i in 0..16 {
                    let k = ((bits >> (3 * i)) & 7) as u32;
                    let p = if a0 > a1 {
                        match k {
                            0 => a0,
                            1 => a1,
                            _ => ((8 - k) * a0 + (k - 1) * a1) / 7,
                        }
                    } else {
                        match k {
                            0 => a0,
                            1 => a1,
                            6 => 0,
                            7 => 255,
                            _ => ((6 - k) * a0 + (k - 1) * a1) / 5,
                        }
                    };
                    m = m.min(p);
                }
            }
            m as u8
        }
        TextureFormat::Bgra8Unorm | TextureFormat::Rgba8Unorm => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[3])
            .min()
            .unwrap_or(255),
        _ => 0,
    }
}

/// Face 0's levels from `skip` on: `dds`'s own buffer when nothing is skipped, else a copy of the kept levels (the
/// skipped top levels' capacity is not held).
fn face0(dds: Dds, skip: u32) -> Vec<u8> {
    let start = dds.level_range(0, skip).start;
    let end = dds.level_range(0, dds.mip_levels - 1).end;
    if start != 0 {
        return dds.data[start..end].to_vec();
    }
    let mut data = dds.data;
    assert!(end <= data.len());
    data.truncate(end);
    data
}
