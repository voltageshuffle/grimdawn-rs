//! Compiles the port's shaders to SPIR-V at build time (`anvil-shader-build` does the work; its doc has the pipeline).
//!
//! Shaders are Slang (`src/gfx/shaders/*.slang`), one entry module per [`ENTRY_MODULES`] item and flag combination the
//! renderer can ask for. Library modules (`gd_shadow`, `gd_post_common`, and anvil-gfx's `anvil_bindless`, `anvil_view`,
//! `anvil_mesh`, which are imported from the directory anvil-gfx publishes as `DEP_ANVIL_GFX_SHADERS`) are only imported.
//! [`LAYOUTS`] maps the shader-visible structs (push constants, arena records) to their Rust mirrors.

use anvil_shader_build::{Entry, entry};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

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
        flags: &["SKINNED", "POINT", "ALPHA_TEST", "DISSOLVE", "WIND"],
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
            "GD_DISCARD",
            "GD_DEPTH_ONLY",
        ],
        // fade_states makes depth unblended and colour blended, with only one fade pass. Blended and faded variants
        // always discard (`world::discards`). `GD_DEPTH_ONLY` (feature `world-zprepass`) is the plain opaque prepass:
        // skinned or not, rare or not, always the discarding module (a material without a discard draws it
        // vertex-only).
        impossible: |on| {
            (on[3] && (on[2] || on[4]))
                || (on[4] && !on[2])
                || ((on[2] || on[3] || on[4]) && !on[7])
                || (on[8]
                    && (std::env::var_os("CARGO_FEATURE_WORLD_ZPREPASS").is_none()
                        || !on[7]
                        || on[1]
                        || on[2]
                        || on[3]
                        || on[4]
                        || on[6]))
        },
    },
];

/// The modules a Cargo feature adds, as `(feature env var, entry)`, and their shader-visible structs' mirrors. Without
/// the feature neither the module nor the Rust structs exist.
const FEATURE_ENTRIES: &[(&str, Entry)] = &[
    (
        "CARGO_FEATURE_WORLD_GPU_DRIVEN",
        entry("gd_world_cull", &[]),
    ),
    (
        "CARGO_FEATURE_RECEIVER_DEPTH_COMPUTE",
        entry("gd_receiver_depth", &[]),
    ),
];
const FEATURE_LAYOUTS: &[(&str, &str, &str)] = &[
    (
        "CARGO_FEATURE_WORLD_GPU_DRIVEN",
        "CullRecord",
        "crate::gfx::world::CullRecord",
    ),
    (
        "CARGO_FEATURE_WORLD_GPU_DRIVEN",
        "CullPush",
        "crate::gfx::world::CullPush",
    ),
    (
        "CARGO_FEATURE_RECEIVER_DEPTH_COMPUTE",
        "ReceiverDepthPush",
        "crate::gfx::receiver_depth::ReceiverDepthPush",
    ),
];

/// Compile-time algorithm choices: `(Cargo feature env var, shader define)`. Each enabled feature sets its define to
/// 1 in every variant; the Rust side switches on the same feature with `cfg`. The features and which ones exclude
/// each other are listed in `Cargo.toml`.
const FEATURE_DEFINES: &[(&str, &str)] = &[
    ("CARGO_FEATURE_SHADOW_PCF1", "GD_SHADOW_PCF1"),
    ("CARGO_FEATURE_SHADOW_PCF3X3", "GD_SHADOW_PCF3X3"),
    ("CARGO_FEATURE_SHADOW_PCF_VOGEL", "GD_SHADOW_PCF_VOGEL"),
    ("CARGO_FEATURE_SHADOW_SLOPE_BIAS", "GD_SHADOW_SLOPE_BIAS"),
    ("CARGO_FEATURE_SHADOW_CSM", "GD_SHADOW_CSM"),
    ("CARGO_FEATURE_AA_FXAA_FAST", "GD_AA_FXAA_FAST"),
    ("CARGO_FEATURE_POST_MERGED", "GD_POST_MERGED"),
    ("CARGO_FEATURE_FX_INSTANCED_QUADS", "GD_FX_INSTANCED"),
    ("CARGO_FEATURE_GLOW_BLUR_KAWASE", "GD_GLOW_KAWASE"),
    ("CARGO_FEATURE_LIGHTS_TILED", "GD_LIGHTS_TILED"),
];

fn on(feature: &str) -> bool {
    std::env::var_os(feature).is_some()
}

/// [`ENTRY_MODULES`] and the modules of the enabled features (`build` wants one `'static` slice).
static ENTRIES: LazyLock<Vec<Entry>> = LazyLock::new(|| {
    let copy = |e: &Entry| Entry {
        name: e.name,
        flags: e.flags,
        impossible: e.impossible,
    };
    let mut entries: Vec<Entry> = ENTRY_MODULES.iter().map(copy).collect();
    entries.extend(
        FEATURE_ENTRIES
            .iter()
            .filter(|(feature, _)| on(feature))
            .map(|(_, e)| copy(e)),
    );
    entries
});

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir");
    let shaders = Path::new(&manifest).join("src/gfx/shaders");
    let gfx =
        PathBuf::from(std::env::var("DEP_ANVIL_GFX_SHADERS").expect("anvil-gfx shader directory"));
    println!("cargo:rerun-if-changed=build.rs");
    let mut defines: Vec<&str> = FEATURE_DEFINES
        .iter()
        .filter(|(feature, _)| std::env::var_os(feature).is_some())
        .map(|&(_, define)| define)
        .collect();
    // anvil-gfx's `skin-affine` feature: the shared `anvil_mesh` module reads 3x4 bones, as the palettes written here.
    if on("DEP_ANVIL_GFX_SKIN_AFFINE") {
        defines.push("ANVIL_SKIN_AFFINE");
    }
    let mut layouts: Vec<(&str, &str)> = LAYOUTS.to_vec();
    layouts.extend(
        FEATURE_LAYOUTS
            .iter()
            .filter(|(f, ..)| on(f))
            .map(|&(_, s, r)| (s, r)),
    );
    anvil_shader_build::build(&shaders, &[gfx], &ENTRIES, &layouts, &defines);
}
