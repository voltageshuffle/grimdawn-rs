//! Compiles the port's shaders to SPIR-V at build time (`anvil-shader-build` does the work; its doc has the pipeline).
//!
//! Shaders are Slang (`src/gfx/shaders/*.slang`), one entry module per [`ENTRY_MODULES`] item and flag combination the
//! renderer can ask for. Library modules (`gd_shadow`, `gd_post_common`, and anvil-gfx's `anvil_bindless`, `anvil_view`,
//! `anvil_mesh`, which are imported from the directory anvil-gfx publishes as `DEP_ANVIL_GFX_SHADERS`) are only imported.
//! [`LAYOUTS`] maps the shader-visible structs (push constants, arena records) to their Rust mirrors.

use anvil_shader_build::{Entry, entry};
use std::path::{Path, PathBuf};

/// The Rust mirror of every shader-visible struct: `(Slang struct name, Rust path)`. Each listed struct must
/// appear in some module's reflection, and its size and field offsets must match (see `shader_layouts.rs`).
/// Rust fields need `pub(super)` visibility at least (the assertions live in `gfx::shader`); the engine's structs are `anvil_gfx` ones whose fields are `pub`.
const LAYOUTS: &[(&str, &str)] = &[
    ("TonemapPush", "crate::gfx::tonemap::TonemapPush"),
    ("NoisePush", "crate::gfx::water_noise::NoisePush"),
    ("NoiseState", "crate::gfx::water_noise::NoiseState"),
    ("BlurParams", "crate::gfx::glow::BlurParams"),
    ("BlurPush", "crate::gfx::glow::BlurPush"),
    ("CompositePush", "crate::gfx::glow::CompositePush"),
    ("PostPush", "crate::gfx::post::PostPush"),
    ("PostSettings", "crate::gfx::post::PostSettings"),
    ("SceneEffects", "crate::gfx::post::SceneEffects"),
    ("WaterPush", "crate::gfx::water::WaterPush"),
    ("WaterMaterial", "crate::gfx::water::WaterMaterialRecord"),
    ("WaterParams", "crate::gfx::water::WaterParams"),
    ("LavaPush", "crate::gfx::lava::LavaPush"),
    ("LavaMaterial", "crate::gfx::lava::LavaMaterialRecord"),
    ("LavaParams", "crate::gfx::lava::LavaParams"),
    ("DrawData", "anvil_gfx::view::DrawData"),
    ("View", "anvil_gfx::view::ViewUniform"),
    ("DollRig", "anvil_gfx::view::DollRig"),
    ("Globals", "anvil_gfx::view::Globals"),
    ("CastPush", "crate::gfx::shadow_cast::CastPush"),
    ("CastDraw", "crate::gfx::shadow_cast::CastDraw"),
    ("CastMaterial", "crate::gfx::shadow_cast::CastMaterial"),
    ("GdParams", "crate::render::material::GdParams"),
    ("DistortPush", "crate::gfx::distort::DistortPush"),
    (
        "DistortMeshMaterial",
        "crate::gfx::distort::DistortMeshMaterial",
    ),
    ("MeshParams", "crate::gfx::distort::MeshParams"),
    (
        "DistortParticleDraw",
        "crate::gfx::distort::DistortParticleDraw",
    ),
    ("FxPush", "crate::gfx::fx::FxPush"),
    ("FxRecord", "crate::gfx::fx::FxRecord"),
    ("WeatherPush", "crate::gfx::weather_ribbon::WeatherPush"),
    ("WeatherDraw", "crate::gfx::weather_ribbon::WeatherDraw"),
    ("RipplePush", "crate::gfx::ripple::RipplePush"),
    ("TerrainPush", "crate::gfx::terrain::TerrainPush"),
    ("TerrainMaterial", "crate::gfx::terrain::TerrainMaterial"),
    ("TerrainParams", "crate::render::terrain::TerrainParams"),
    ("DecalPush", "crate::gfx::decal::DecalPush"),
    ("DecalMaterial", "crate::gfx::decal::DecalGpuMaterial"),
    ("DecalParams", "crate::gfx::decal::DecalGpuParams"),
    ("EnvmapPush", "crate::gfx::envmap::EnvmapPush"),
    ("EnvmapMaterial", "crate::gfx::envmap::EnvmapGpuMaterial"),
    ("WorldMaterial", "crate::gfx::world::WorldMaterial"),
    ("WorldPush", "crate::gfx::world::WorldPush"),
    // LAYOUTS-END
];

const ENTRY_MODULES: &[Entry] = &[
    entry("gd_decal", &[]),
    entry("gd_distort_mesh", &["GD_WIND", "GD_TANGENTS", "SKINNED"]),
    entry("gd_distort_particles", &[]),
    entry("gd_envmap", &[]),
    entry("gd_fx", &[]),
    entry("gd_glow", &[]),
    entry("gd_glow_blur", &[]),
    entry("gd_lava", &[]),
    entry("gd_post_bloom", &[]),
    entry("gd_post_finish", &[]),
    entry("gd_post_fxaa", &[]),
    entry("gd_ripple", &[]),
    Entry {
        name: "gd_shadow_cast",
        flags: &["SKINNED", "POINT", "ALPHA_TEST", "DISSOLVE"],
        // CastVariant::for_map strips dissolve from sun maps.
        impossible: |on| !on[1] && on[3],
    },
    entry("gd_terrain_port", &["VERTEX_TANGENTS"]),
    entry("gd_tonemap", &[]),
    entry("gd_water", &[]),
    entry("gd_water_noise", &[]),
    entry("gd_weather_ribbon", &[]),
    Entry {
        name: "gd_world",
        flags: &[
            "SKINNED",
            "GD_TAGGED",
            "GD_BLENDED",
            "GD_FADE_DEPTH",
            "GD_FADE_COLOUR",
            "GD_RARE",
            "GD_DOLL",
        ],
        // fade_states makes depth unblended and colour blended, with only one fade pass.
        impossible: |on| (on[3] && (on[2] || on[4])) || (on[4] && !on[2]),
    },
];

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir");
    let shaders = Path::new(&manifest).join("src/gfx/shaders");
    let gfx =
        PathBuf::from(std::env::var("DEP_ANVIL_GFX_SHADERS").expect("anvil-gfx shader directory"));
    println!("cargo:rerun-if-changed=build.rs");
    anvil_shader_build::build(&shaders, &[gfx], ENTRY_MODULES, LAYOUTS);
}
