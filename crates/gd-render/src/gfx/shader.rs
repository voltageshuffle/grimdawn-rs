//! The Grim Dawn shaders, compiled from Slang by `build.rs` into this crate's table; [`anvil_gfx::shader`] holds the
//! `Shader` type and the lookup.

use anvil_gfx::shader::Shader;
use anvil_platform::string::String;

include!(concat!(env!("OUT_DIR"), "/shaders.rs"));

// The compile-time check that every shader-visible struct has the same size and field offsets as its Rust mirror
// (`build.rs`, `LAYOUTS`).
include!(concat!(env!("OUT_DIR"), "/shader_layouts.rs"));

/// Entry module `name` with the given flags, from this crate's table (the engine's own, `ui`, is
/// [`anvil_gfx::shader::get`]).
pub fn get(name: &str, flags: &[(&str, bool)]) -> Result<&'static Shader, String> {
    anvil_gfx::shader::find(SHADERS, name, flags)
}
