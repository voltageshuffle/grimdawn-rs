//! Compiles the Lua 5.1.5 C sources (`lua-src`) that `src/vm` binds, and links them.

fn main() {
    lua_src::Build::new()
        .build(lua_src::Lua51)
        .print_cargo_metadata();
    // Lua's math library and number formatting use libm; the Linux linker does not add it on its own.
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "linux") {
        println!("cargo:rustc-link-lib=m");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
