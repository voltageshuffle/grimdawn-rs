//! The render adapters the options window's Video tab lists: `device` (int 7). Index i is entry i of the
//! list (0-based, no Default row), sorted best-first ([`enumerate`]) so `device` 0 is the GPU the renderer
//! would pick itself. An out-of-range index falls back to that default adapter.
//!
//! PORT: the engine lists the D3D adapters (`OptionsWindow::Load`); the port lists its **Vulkan** adapters
//! only — Vulkan is the port's single backend on Linux and Windows. The choice applies at the next launch
//! only (`main` passes the adapter name to `GfxPlugin`).
use crate::prelude::*;
use anvil_gfx::gpu::AdapterKind;

pub struct RenderAdapter {
    pub name: String,
}

pub struct RenderAdapters {
    pub entries: Vec<RenderAdapter>,
}
anvil_ecs::resources!(RenderAdapters);

impl RenderAdapters {
    pub fn refresh(&mut self) {
        self.entries = enumerate();
    }
}

/// The host's Vulkan adapters, best first and stable across launches: by device type (software last),
/// then name. Identical names deduped.
pub fn enumerate() -> Vec<RenderAdapter> {
    let mut infos = anvil_gfx::gpu::enumerate_adapters();
    infos.sort_by(|a, b| (type_rank(a.kind), &a.name).cmp(&(type_rank(b.kind), &b.name)));
    let mut entries: Vec<RenderAdapter> = infos
        .into_iter()
        .map(|info| RenderAdapter { name: info.name })
        .collect();
    entries.dedup_by(|a, b| a.name == b.name);
    entries
}

fn type_rank(kind: AdapterKind) -> u8 {
    match kind {
        AdapterKind::Discrete => 0,
        AdapterKind::Integrated => 1,
        AdapterKind::Virtual => 2,
        AdapterKind::Other => 3,
        AdapterKind::Cpu => 4,
    }
}
