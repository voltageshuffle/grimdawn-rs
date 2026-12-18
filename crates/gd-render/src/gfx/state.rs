//! Pipeline state the drawers share: the engine's blend factors, a single colour target, the reverse-Z depth test.

use anvil_platform::vec::Vec;

use anvil_gfx::gpu;
use anvil_scene::assets::{AssetEvent, AssetId, AssetTable};

/// The target's alpha is kept (the glow view's outline mask rides it).
pub(super) const KEEP_ALPHA: gpu::BlendComponent = gpu::BlendComponent {
    src_factor: gpu::vk::BlendFactor::ZERO,
    dst_factor: gpu::vk::BlendFactor::ONE,
    operation: gpu::vk::BlendOp::ADD,
};

/// `One / OneMinusSrcAlpha` on the alpha channel.
pub(super) const OVER_ALPHA: gpu::BlendComponent = gpu::BlendComponent {
    src_factor: gpu::vk::BlendFactor::ONE,
    dst_factor: gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
    operation: gpu::vk::BlendOp::ADD,
};

pub(super) fn blend(
    src: gpu::vk::BlendFactor,
    dst: gpu::vk::BlendFactor,
    alpha: gpu::BlendComponent,
) -> gpu::BlendState {
    gpu::BlendState {
        color: gpu::BlendComponent {
            src_factor: src,
            dst_factor: dst,
            operation: gpu::vk::BlendOp::ADD,
        },
        alpha,
    }
}

/// `SrcAlpha / OneMinusSrcAlpha` colour.
pub(super) fn src_alpha(alpha: gpu::BlendComponent) -> gpu::BlendState {
    blend(
        gpu::vk::BlendFactor::SRC_ALPHA,
        gpu::vk::BlendFactor::ONE_MINUS_SRC_ALPHA,
        alpha,
    )
}

pub(super) fn target(
    format: gpu::TextureFormat,
    blend: Option<gpu::BlendState>,
) -> [Option<gpu::ColorTargetState>; 1] {
    [Some(gpu::ColorTargetState {
        format,
        blend,
        write_mask: gpu::ColorWrites::ALL,
    })]
}

pub(super) fn depth(
    format: gpu::TextureFormat,
    compare: gpu::vk::CompareOp,
    write: bool,
) -> gpu::DepthStencilState {
    gpu::DepthStencilState {
        format,
        depth_write_enabled: write,
        depth_compare: compare,
        bias: gpu::DepthBiasState::default(),
    }
}

/// Triangle list.
pub(super) fn prim(
    cull_mode: gpu::vk::CullModeFlags,
    front_face: gpu::vk::FrontFace,
) -> gpu::PrimitiveState {
    gpu::PrimitiveState {
        topology: gpu::vk::PrimitiveTopology::TRIANGLE_LIST,
        cull_mode,
        front_face,
    }
}

/// The game's cull state: 1 front, 2 back, else none.
pub(super) fn cull(v: u8) -> gpu::vk::CullModeFlags {
    match v {
        1 => gpu::vk::CullModeFlags::FRONT,
        2 => gpu::vk::CullModeFlags::BACK,
        _ => gpu::vk::CullModeFlags::NONE,
    }
}

/// A 2D texture of `usage` (sizes clamp to 1) and its default view.
pub(super) fn texture(
    gfx: &gpu::Device,
    label: &'static str,
    width: u32,
    height: u32,
    format: gpu::TextureFormat,
    usage: gpu::TextureUsages,
) -> (gpu::Texture, gpu::TextureView) {
    let tex = gfx.create_texture(&texture_desc(label, width, height, format, usage));
    (
        tex,
        gfx.create_view(tex, &gpu::TextureViewDescriptor::default()),
    )
}

/// As [`texture`], contents undefined: the first pass clears or writes all of it.
pub(super) fn texture_undefined(
    gfx: &gpu::Device,
    label: &'static str,
    width: u32,
    height: u32,
    format: gpu::TextureFormat,
    usage: gpu::TextureUsages,
) -> (gpu::Texture, gpu::TextureView) {
    let tex = gfx.create_texture_undefined(&texture_desc(label, width, height, format, usage));
    (
        tex,
        gfx.create_view(tex, &gpu::TextureViewDescriptor::default()),
    )
}

fn texture_desc(
    label: &'static str,
    width: u32,
    height: u32,
    format: gpu::TextureFormat,
    usage: gpu::TextureUsages,
) -> gpu::TextureDescriptor<'static> {
    gpu::TextureDescriptor {
        label: Some(label),
        size: gpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        format,
        usage,
    }
}

/// A material's GPU record buffer, its device address and what it last held; `checked` is the [`Stamps::frame`]
/// its record was last resolved at.
struct MaterialBuffer<R> {
    buffer: gpu::Buffer,
    address: u64,
    record: R,
    checked: u64,
}

/// One drawer's material record buffers, dense by asset slot. A buffer lives until its material is pruned, not
/// until a frame stops drawing it.
pub(super) struct MaterialTable<M, R> {
    table: AssetTable<M, MaterialBuffer<R>>,
    /// The ids `table` holds (it cannot be walked), for pruning.
    ids: Vec<AssetId<M>>,
    /// The [`Stamps::frame`] of the last [`Self::prune_removed`] that pruned.
    pruned: u64,
}

impl<M, R> Default for MaterialTable<M, R> {
    fn default() -> Self {
        Self {
            table: AssetTable::default(),
            ids: Vec::new(),
            pruned: 0,
        }
    }
}

impl<M, R: anvil_platform::pod::Pod> MaterialTable<M, R> {
    /// Destroys the buffers of the materials `live` denies. Before the frame's first [`Self::upload`]: a removed
    /// asset's slot may be reused.
    pub(super) fn prune(&mut self, gfx: &gpu::Device, live: impl Fn(AssetId<M>) -> bool) {
        let table = &mut self.table;
        self.ids.retain(|&id| {
            let live = live(id);
            if !live && let Some(m) = table.remove(id) {
                gfx.destroy_buffer(m.buffer);
            }
            live
        });
    }

    /// [`Self::prune`] when a material was removed since the last one ([`Stamps::removed`]).
    pub(super) fn prune_removed(
        &mut self,
        gfx: &gpu::Device,
        stamps: &Stamps<M>,
        live: impl Fn(AssetId<M>) -> bool,
    ) {
        if stamps.removed() > self.pruned {
            self.pruned = stamps.frame();
            self.prune(gfx, live);
        }
    }

    /// The address of `id`'s record if it still holds ([`Stamps::is_fresh`]).
    #[inline]
    pub(super) fn fresh(&self, stamps: &Stamps<M>, id: AssetId<M>) -> Option<u64> {
        self.table
            .get(id)
            .filter(|m| stamps.is_fresh(id, m.checked))
            .map(|m| m.address)
    }

    /// Creates the buffer for `id`'s `record`, or rewrites it if the record changed; returns its device address.
    pub(super) fn upload(
        &mut self,
        gfx: &gpu::Device,
        label: &'static str,
        id: AssetId<M>,
        record: R,
        checked: u64,
    ) -> u64 {
        if let Some(cached) = self.table.get_mut(id) {
            if anvil_platform::pod::bytes_of(&cached.record)
                != anvil_platform::pod::bytes_of(&record)
            {
                gfx.write_buffer(cached.buffer, 0, anvil_platform::pod::bytes_of(&record));
                cached.record = record;
            }
            cached.checked = checked;
            return cached.address;
        }
        let buffer = gfx.create_buffer_init(&gpu::BufferInitDescriptor {
            label: Some(label),
            contents: anvil_platform::pod::bytes_of(&record),
            usage: gpu::BufferUsages::COPY_DST,
        });
        let address = gfx.buffer_address(buffer);
        self.table.insert(
            id,
            MaterialBuffer {
                buffer,
                address,
                record,
                checked,
            },
        );
        self.ids.push(id);
        address
    }

    /// Destroys `id`'s buffer, if any (its record cannot be resolved now).
    #[cold]
    pub(super) fn remove(&mut self, gfx: &gpu::Device, id: AssetId<M>) {
        if let Some(m) = self.table.remove(id) {
            gfx.destroy_buffer(m.buffer);
            self.ids.retain(|&held| held != id);
        }
    }

    /// Destroys every buffer.
    pub(super) fn clear(&mut self, gfx: &gpu::Device) {
        for id in self.ids.drain(..) {
            if let Some(m) = self.table.remove(id) {
                gfx.destroy_buffer(m.buffer);
            }
        }
    }
}

/// When each material of one asset type last changed, in the renderer's frames: a cached record resolved at frame
/// `checked` is stale iff `checked < stamp`. A change is a `Modified` event (the asset type is tracked
/// [`anvil_scene::assets::Tracking::All`]) or a texture created, recreated or removed (the textures' `generation`:
/// any material's texture indices may differ). A mutator must run before `AssetFlushSystems`, else its event is
/// published a frame after the frame that drew it.
pub struct Stamps<M> {
    frame: u64,
    /// The frame of the latest texture change: every material.
    textures: u64,
    textures_generation: u64,
    /// The frame of the latest `Removed` event: a drawer prunes its per-material buffers only after one.
    removed: u64,
    modified: AssetTable<M, u64>,
}

impl<M> Default for Stamps<M> {
    fn default() -> Self {
        Self {
            frame: 0,
            textures: 0,
            textures_generation: 0,
            removed: 0,
            modified: AssetTable::default(),
        }
    }
}

impl<M> Stamps<M> {
    /// Starts the next frame and stamps the materials `events` (the latest flush's) modified; once per frame, before
    /// any drawer resolves a material.
    pub(super) fn begin_frame(&mut self, events: &[AssetEvent<M>]) {
        self.frame += 1;
        for event in events {
            match *event {
                AssetEvent::Modified { id } => {
                    self.modified.insert(id, self.frame);
                }
                AssetEvent::Removed { .. } => self.removed = self.frame,
                _ => {}
            }
        }
    }

    /// Stamps every material when `generation` (the textures') moved; after the frame's texture upload.
    pub(super) fn sync_textures(&mut self, generation: u64) {
        if generation != self.textures_generation {
            self.textures_generation = generation;
            self.textures = self.frame;
        }
    }

    /// The current frame: what a drawer stores in `checked` when it resolves a material.
    pub(super) fn frame(&self) -> u64 {
        self.frame
    }

    /// The frame of the latest removal: a drawer holding per-material buffers prunes when this passes its last prune.
    pub(super) fn removed(&self) -> u64 {
        self.removed
    }

    /// Whether a record resolved at frame `checked` still holds for `id`.
    #[inline]
    pub(super) fn is_fresh(&self, id: AssetId<M>, checked: u64) -> bool {
        checked >= self.textures && self.modified.get(id).is_none_or(|&at| checked >= at)
    }
}

/// [`Stamps`] of the four material types the cached-record drawers draw.
#[derive(Default)]
pub struct MaterialStamps {
    pub(super) world: Stamps<crate::render::material::GdMaterial>,
    pub(super) terrain: Stamps<crate::render::terrain::GdTerrainMaterial>,
    pub(super) decal: Stamps<crate::decal::DecalMaterial>,
    pub(super) envmap: Stamps<crate::render::envmap::EnvmapMaterial>,
}

impl MaterialStamps {
    /// The frame's start: [`Stamps::begin_frame`] of each type.
    pub(super) fn begin_frame(
        &mut self,
        world: &[AssetEvent<crate::render::material::GdMaterial>],
        terrain: &[AssetEvent<crate::render::terrain::GdTerrainMaterial>],
        decal: &[AssetEvent<crate::decal::DecalMaterial>],
        envmap: &[AssetEvent<crate::render::envmap::EnvmapMaterial>],
    ) {
        self.world.begin_frame(world);
        self.terrain.begin_frame(terrain);
        self.decal.begin_frame(decal);
        self.envmap.begin_frame(envmap);
    }

    pub(super) fn sync_textures(&mut self, generation: u64) {
        self.world.sync_textures(generation);
        self.terrain.sync_textures(generation);
        self.decal.sync_textures(generation);
        self.envmap.sync_textures(generation);
    }
}

/// A pass over the scene target `target` and its `depth` (always stored, written): the colour `load`, the depth
/// `depth_load`, `reads` the textures the pass samples.
pub(super) fn begin_scene<'e>(
    encoder: &'e mut gpu::CommandEncoder,
    reads: &[gpu::Texture],
    target: gpu::TextureView,
    load: gpu::Load<[f32; 4]>,
    depth: gpu::TextureView,
    depth_load: gpu::Load<f32>,
) -> gpu::RenderPass<'e> {
    encoder.begin_rendering(&gpu::Rendering {
        reads,
        colors: &[gpu::Attachment {
            view: target,
            load,
            store: true,
        }],
        depth: Some(gpu::DepthAttachment {
            view: depth,
            load: depth_load,
            store: true,
            read_only: false,
        }),
    })
}

/// [`begin_scene`] for a drawer that never writes depth (blended overlays over the opaque scene): the depth is a
/// read-only attachment, so a shader of the same pass may sample it (soft edges, fog depth) with no depth copy.
pub(super) fn begin_overlay<'e>(
    encoder: &'e mut gpu::CommandEncoder,
    reads: &[gpu::Texture],
    target: gpu::TextureView,
    load: gpu::Load<[f32; 4]>,
    depth: gpu::TextureView,
) -> gpu::RenderPass<'e> {
    encoder.begin_rendering(&gpu::Rendering {
        reads,
        colors: &[gpu::Attachment {
            view: target,
            load,
            store: true,
        }],
        depth: Some(gpu::DepthAttachment {
            view: depth,
            load: gpu::Load::Load,
            store: false,
            read_only: true,
        }),
    })
}
