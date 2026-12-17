# Running and testing

## Local settings
Copy `local.env.example` to `local.env` (gitignored), set `GD_ROOT` to the install (the folder holding `database/database.arz`). Then `source local.env` or prefix commands with `scripts/with-env`. `cargo dev -- --game-dir <path>` also works.

## Running
- `cargo dev`: build with the `dev` feature (hooks, screenshots, test scenes); `cargo dev-build` only builds. Dependencies and hot crates (gd-formats, gd-sim, gd-rules, gd-audio, gd-render) build at opt-level 3.
- Shipped build: `cargo dist` on Linux, `cargo dist-windows` on Windows, the release workflow's exact command (`.cargo/config.toml`: the `dist` profiles hold every flag). Every build targets the host triple and rebuilds core for `immediate-abort` (`-Zbuild-std`; nothing links `alloc`): output in `target/<host triple>/<profile>/`. Needs nightly with `rust-src`, `slangc` 2026.18+ (`PATH` or `SLANGC`), and on Linux `mold`. `--release` is the same optimisation without the shipped flags, buildable by plain cargo (tools, quick runs).
- Versioning: one semver in `[workspace.package] version` (root `Cargo.toml`), unrelated to the game's. Release: bump, commit, tag `v<version>`, push the tag; the workflow builds Linux and Windows and publishes notes from `scripts/release-notes` (game version from `[workspace.metadata.grimdawn] game-version`, then commits since the previous tag).
- Saves go to `$XDG_DATA_HOME/grimdawn-rs/save` (`%APPDATA%\grimdawn-rs\save`); `dev` builds take `GD_SAVE_DIR`. The Vulkan pipeline cache is `$XDG_CACHE_HOME/grimdawn-rs/pipelines.bin` (`%LOCALAPPDATA%\grimdawn-rs\pipelines.bin`), written on exit when new pipelines were built; delete it freely. Next to it, `meshes/` holds the load-time mesh optimisation results (one file per model, keyed by content, written the first time a mesh is loaded; `crates/gd-render/src/mesh_cache.rs`); nothing prunes it, delete the folder to clear it. Nothing else is cached on disk.
- Rendering alternatives are compile-time features: gd-render's (`shadow-*`, `world-*`, `aa-*`, `post-merged`, `glow-blur-kawase`, `fx-instanced-quads`, `reflection-*`, `hdr-r11g11b10`, `lights-tiled`, all off by default; list and exclusions in `crates/gd-render/Cargo.toml`) and anvil-gfx's (`frames3`, `packed-vertex`, `sync-timeline`, off; `upload-rebar`, `skin-affine`, on through gd-render). Pick them per build, e.g. `cargo dev --features gd-render/world-zprepass,anvil-gfx/frames3`.

## Mods
A mod is `<install>/mods/<name>/`: `resources/*.arc` plus `database/<name>.arz`. Start it from the menu's custom-game picker or the `GD_MOD` / `GD_MOD_MAP` hooks. Limits: only `resources/*.arc` mount (loose files refused); one mod at a time; mod Lua is sandbox-budgeted. Tools read mods without extraction: `gd-rec --mod <name> --diff`, `gd-story --mod <name>`, `gd-map <archive.arc>:<entry>`.

## Hooks
`GD_*` environment variables script a `dev` run (character, start position, fighting, dialogs, windows, `GD_SHOT=<jpg>` screenshot-and-exit, ...). The list with syntax is the field docs of `crates/gd-game-core/src/hooks.rs`. Other builds, tests included, have no hook code.

Recipes:
- Crucible: `GD_MENU=1 GD_MENU_CRUCIBLE=1 GD_MENU_PICK=0`, or directly `GD_SURVIVAL=a` (arena a..j).
- Shattered Realm full loop: `GD_GOD=1 GD_START=-3425,6975 GD_STORY_TALK=npc_dungeon_01a,npc_dungeon_02 GD_DIALOG_CLICK=0,0,1@2 GD_USE_DOOR=dungeonentrance@12,totreasureroom,endlessdungeon_exit GD_WALK_TO=445,1920 GD_KILL_ALL=8 GD_USE_EXIT_GATE=1 GD_USE_BUFF_SHRINE=1 GD_OPEN_CHESTS=1`; a floor: `GD_ENDLESS_FLOOR=<record>`.
- Test arena: `GD_TESTWORLD=1` (`GD_ARENA_MONSTERS=<record>[*n];…`).
- Where am I: `GD_LOG_POS=1` logs the player position and camera as `GD_START=x,y,z GD_CAM_YAW=<deg> GD_CAM_DIST=<d>`, ready to pass back.
- Stress: `GD_STRESS=<n>`; real world: `GD_SAVE=<player.gdc> GD_GOD GD_AUTO_FIGHT=40 GD_STRESS=300 GD_FPS=1 GD_SHOT_SECS=90`.
- Frame-time benchmark: `scripts/bench [scene...]` (profiling build, 3 runs per scene, medians in `target/bench/summary.txt`; scenes and measurement: `grimdawn/src/dev/bench.rs`, `GD_BENCH`). Stress: `horde-<n>` (`grimdawn/src/dev/horde.rs`). Under Hyprland the script fullscreens the window with `hyprctl`. `FEATURES=gd-render/<name>` benches a rendering alternative; `SYS=1` prints per-system CPU times instead (`target/bench/<scene>-systime.txt`); `SAVE=<character>` runs `world` where that character of yours spawns; a `GD_LOG_POS` line in the environment (`GD_START`, `GD_CAM_YAW`, `GD_CAM_DIST`) moves it to that spot and view.
- Leaks: `GD_EXIT_CYCLES=<n>` (+ `GD_SAVE`); memory: `GD_MEM_LOG=5`, `GD_MEM_TOUR=12@6`, `GD_MEM_EXIT=160`.

## Tests
- `cargo test --workspace` (needs `GD_ROOT`; `GD_SKIP_DATA_TESTS=1` skips install-reading tests). One binary: `cargo test -p gd-game --test game -- <module>::`, `-p gd-game --test crucible`, `-p gd-sim --test sim`, `-p gd-formats --test formats`.
- Headless gameplay: `gd_game::testing::TestGame` (real data, fixed 16 ms frames, single-threaded, seeded RNG; `new_character`, `spawn_player`, `spawn_monster`, `run_until`, `steps`).
- Tests share one process: never set environment variables. Files go in `gd_formats::testdata::TempDir`.

## Cheap output
- Tests: `cargo test -q -p <crate> 2>&1 | grep -E '^test result|FAILED|^error'`; rerun a failure with `--exact --nocapture` (`immediate-abort`: a failing assertion prints no message). The runner (`anvil_platform::test`) runs each test binary's tests in shard processes and restarts a shard after a test aborts, so one failure never hides the rest.
- Build/lint: `cargo dev-build 2>&1 | grep -E '^(error|warning)' -A5 | head -80`; `cargo clippy --workspace --all-targets --message-format short 2>&1 | grep -E '^(error|warning)' | sort -u`, again with `-p grimdawn -p gd-game --all-targets --features dev`.
- Game logs (dev builds, stderr; `RUST_LOG=warn,gd_game::loot=info`: a bare level plus per-module levels, `anvil_platform::log`): redirect to a file, then grep.

## Updating Anvil
The engine (https://github.com/voltageshuffle/anvil) is the submodule `engine/`. Clone with `--recurse-submodules` (existing checkout: `git submodule update --init`).
1. Edit in `engine/`, run its checks there (`cargo check|clippy --workspace --all-targets --all-features`, `cargo test --workspace --all-features`; `engine/AGENTS.md`), commit and push with `git -C engine ...`.
2. Commit the new pointer in the game (`git add engine`). Never commit a game change that needs an unpushed engine commit.
3. Engine changes made elsewhere: `git -C engine pull`, then commit the pointer.
