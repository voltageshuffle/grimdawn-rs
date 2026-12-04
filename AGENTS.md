# Grim Dawn → Rust / Bevy port

A playable re-implementation of Grim Dawn (base game + all expansions + the Crucible) that runs on the
original install's data. Not wanted: gamepad, multiplayer, voice chat, Steam achievements, cloud saves.

## Priorities
1. **Plays like Grim Dawn.** Gameplay rules (stats, damage, skills, loot, quests, saves) follow the real game:
   read the stock data, and decompile (`docs/reverse-engineering.md`) when the data alone doesn't say.
2. **Our engine, our structure.** We may refactor systems and differ slightly from the real game when it buys
   performance, modularity or simpler code (in that order). Write a deliberate difference into the module doc
   comment. How the code is written is governed by "Performance and data-oriented design" below.
3. **Looks like Grim Dawn, not a pixel copy.** Visuals only need to read as the same game. Don't spend hours
   matching the real game's shots, don't take long series of comparison screenshots, and never trade
   performance for parity. If our version looks better, that's fine.

## Performance and data-oriented design
Speed is the tiebreaker for every design choice, ahead of safety, idiom, generality and API polish. The
player-visible rules (priority 1, and the pinned combat order in `docs/architecture.md`) still decide *what* is
computed; this section decides *how*. Between two designs that behave the same, take the faster; if they are
equally fast, take the simpler. Never take the slower one because it is safer, more idiomatic or more reusable.
- **Data first.** Start from the data: what it is, how many, what reads it, in what order. Then write the loop.
  Flat `Vec` / arrays / slices, struct-of-arrays where passes touch a few fields, `u32` indices and handles
  instead of pointers, `Box`, `Rc`, `Arc`, `RefCell` or `HashMap<String, _>`. Split hot and cold fields; keep
  components small; a system walks dense storage linearly and does one job.
- **Specialise.** Write the code for the one data shape it serves. No generic frameworks, trait hierarchies,
  `dyn` dispatch, builders, config knobs or abstraction layers "for later". Dispatch on enums with tables or
  `match`, not vtables. A few small purpose-built loops beat one flexible slow one; duplicating a short hot loop
  is fine. Simplicity and modularity are kept by small modules and the crate layering, not by indirection.
- **Work once, early.** Resolve names, paths and ids to indices, parse, sort and bake tables at load or on
  change, never per frame or per entity. No string keys, string compares or formatting on a runtime path. Do not
  compute what can be skipped: change detection, dirty flags, `run_if`, early-outs, spatial grids, culling.
- **No allocation on hot paths.** Per-frame, per-entity, per-vertex and per-asset-load code does not allocate,
  clone, `collect`, `format!` or build `String`s. Borrow and slice instead of copying; reuse buffers (`Local<Vec>`
  and `clear()`, scratch arenas, frame-lifetime pools); `with_capacity` when the size is known; fixed-size arrays
  for small bounded sets. Copy data only when it makes the next pass faster, and say so.
- **Safety is not a goal.** `unsafe`, `get_unchecked`, `MaybeUninit`, raw pointers, `transmute` / byte casts of
  plain-old-data, `from_utf8_unchecked`, `unwrap_unchecked` and `unreachable_unchecked` are all fine wherever they
  remove a check, a copy, an init or a branch. Do not add bounds checks, `Option` / `Result` plumbing, `assert!`
  or defensive clamps for states that cannot occur: state the invariant in one line and `debug_assert!` it (free in
  release). Use iterators, `chunks_exact` or unchecked indexing in hot loops, whichever generates the better code.
  Validate only at the boundary where untrusted bytes enter (file / mod parsing, once at load), as the existing
  fail-closed caps in `gd-formats` do.
- **Layout and codegen.** Assume x86-64-v3: write loops the compiler can vectorise (SoA, no early exits in the body,
  branchless selects) and use `glam` / explicit SIMD where a profile or the loop shape says it pays. Mind cache
  lines: `#[repr(C)]` / explicit packing and field order for hot structs, alignment for GPU-visible data, no
  needless padding. Prefer `#[inline]` on tiny hot functions and `#[cold]` on slow paths. Use the workspace's
  fast hashers and `gd_formats::collections`, never the default SipHash. Do not parallelise where ordering is
  pinned; elsewhere split work over disjoint data with Bevy's parallel executor or `gd_platform::thread::scope`.
- **Measure, but do not pessimise by default.** Take the obvious win without a profile. Anything non-obvious
  (SIMD, a custom structure, an `unsafe` trick) is justified by a throwaway micro-benchmark or frame-time number
  on a scaled-down input, quoted in the commit message. Cold code (startup, menus, one-shot setup) stays plain and
  short: effort goes where the per-frame and per-entity work is.
- **Clippy and style yield to speed.** If a clippy lint or a style rule pushes a hot path onto slower code,
  `#[allow(...)]` it with a one-line reason; clippy stays clean that way. Do not add error types, wrappers or
  newtypes whose only job is safety if they cost cycles or code size on a hot path.

## Rules
- **Layering:** `gd-formats` → `gd-rules` → {`gd-sim` ∥ `gd-story`} → `gd-game-core` → {`gd-game` ∥ `gd-render` → `gd-ui-kit`} → {`gd-ui` ∥ `gd-world` ∥ `gd-audio`} → `grimdawn`. `gd-scene` is a leaf below `gd-game-core`: it names no workspace crate, and gd-game-core and every crate above it (gd-game, gd-render, gd-ui-kit, gd-ui, gd-world, gd-audio, grimdawn) may use it. `gd-platform`, `gd-window` and `gd-vk` are leaves outside the chain: `gd-platform` (OS primitives: time, threads, locks, dylib, fs, env, allocator, ...) and `gd-vk` (generated Vulkan bindings) name no workspace crate, `gd-window` names only `gd-platform`; any crate may use them. A lower crate never uses a higher one. Gameplay goes in gd-game, pure maths and rules in gd-sim / gd-rules.
- **One source per value.** Raw state lives once. Each derived value comes from one function or system.
  Never cache a copy: a table or component that exactly one function or system produces is the source, a second
  writer of the same value is the bug.
- **The UI only reads.** `ui::view::collect` → `HudValues` and the gameplay components. UI and input send
  requests as messages, and gd-game applies the rules. A UI system never mutates `Inventory`, `Stash` or
  `PlayerProgress`.
- **Session state is resources** (`GameMode`, `AltarState`, `Choice`, `DroppedEpics`, ...), never process
  globals. A session ends in process (`grimdawn/src/exit/mod.rs`): new session state needs its reset there. A
  `Local` that caches session data takes `NewSession`. Test hooks come from `Res<Hooks>`, never `std::env`, and
  exist only with the `dev` feature: gate every hook read with `#[cfg(feature = "dev")]`.
- **Logging and `{:?}`.** Logging (`info!`, `warn!`, `error!`, ...) exists only in dev builds: a release compiles
  every log macro out, so nothing the player needs may go only to the log. `{:?}` / `{:#?}` only in log, panic and
  assert text, never in game logic, UI text, keys, sort keys, entity names or error messages: use Display or an
  explicit `name()`, so the code works under `-Zfmt-debug=none` too.
- **No std.** Every crate except `gd-tools` and build scripts is `#![no_std]` (the `grimdawn` binary is `no_main` with its own entry point, panic handler and allocator), and no feature may link std: OS access (files, paths, env, time, threads, allocator, stderr) goes through `gd-platform`, scalar float maths through `gd_platform::math::Float`. `#[cfg(test)] extern crate std;` is fine for unit tests.
- **Baseline CPU and panics.** The baseline is x86-64-v3 (`.cargo/config.toml` and the release workflow), so code may assume AVX2, FMA and BMI1/2. Release builds use `panic = immediate-abort`: every panic aborts at once with no message, so nothing the player needs may rely on a panic message.
- **Bevy:** only its no_std-capable crates (app, ecs, platform, tasks, ...), built without their `std` feature. Never `bevy_math`, `bevy_color`, `bevy_shape`, `bevy_asset`, `bevy_reflect`, `bevy_transform`, `bevy_time`, `bevy_input`, `bevy_window`, `bevy_camera`, `bevy_image`, `bevy_light`, `bevy_mesh`, `bevy_log`, `bevy_winit` or the umbrella `bevy`; nothing derives Reflect. `bevy_platform`, `bevy_tasks` and `bevy_ecs` are vendored under `vendor/` (`[patch.crates-io]`, every change marked `// GD-PATCH:`).
- **Build and run** with `cargo dev-build` / `cargo dev` (they enable the `dev` feature), never plain
  `cargo build -p grimdawn`.
- **`cargo clippy --workspace --all-targets` stays clean.**
- **No machine-specific paths in tracked files.** Paths to the install, saves or RE files live in the
  gitignored `local.env` (template `local.env.example`).
- **No new tests by default.** A bug fix or feature gets no test: verify it with a throwaway check (deleted
  afterwards) or a game run. Add a test only when the user asks, or for a save format change (data-loss risk).
  Never a regression test for one bug, one record or one edge case. Tests read nothing outside the repo except
  the game install (`GD_ROOT`), and need no GPU, window or audio device.

## Layout
| Crate | Holds |
|---|---|
| `gd-platform` | OS primitives without std (Linux, Windows): monotonic / wall time, threads (`thread::scope`), futex `Mutex` / `Parker`, `PerThread` slots, `LocalKey`, `dylib`, `fs`, `path`, `env`, `process`, `io` (stderr), `heap` (the global allocator), `math` (`Float`), the Ctrl-C flag |
| `gd-window` | The window layer: one window on Wayland / X11 / Win32, key / mouse events, monitors, cursors; system libraries opened at runtime |
| `gd-vk` | Generated Vulkan 1.3 bindings (subset in `subset.txt`, generated by `gd-tools`' `gd-vkgen` from vk.xml) |
| `gd-formats` | File formats (ARC, ARZ, maps, meshes, textures, saves, ...); `vfs` merges base + expansions + mods; the inventory grid types |
| `gd-rules` | Bevy-free primitives shared by gd-sim and gd-story: `expr` (equations), `mode`, `faction`, `Rng` |
| `gd-sim` | Engine rules without Bevy: stats, combat, actor profiles, skills, items, nav, equip, proxy / setpiece |
| `gd-story` | Story / Lua host (quests, dialogs) and Shattered Realm (`endless`) generation; its own Lua 5.1 binding (`vm`) over `lua-src` |
| `gd-game-core` | Gameplay data: components, resources, messages, pure resolvers, SystemSets (no systems) |
| `gd-game` | Headless gameplay ECS systems (`GameLogicPlugin`); `testing::TestGame` harness |
| `gd-scene` | Scene data over the no_std-capable Bevy crates and glam: `Transform` / `GlobalTransform` with their propagation, the fixed-layout `Mesh`, `Image`, `Camera` / `Projection`, lights, skinning, visibility and culling volumes, the `Window` / monitor state, `math` (glam plus `Dir3`, `Ray3d`, `Rect`, `ViewFrustum`), `color` (`Color`) and `ScenePlugin` |
| `gd-render` | The look over gd-game-core: our own Vulkan 1.3 renderer (`gfx`, with the `gpu` layer over gd-vk; Slang shaders compiled to SPIR-V by `build.rs`), models, characters, FX, decals, water, camera |
| `gd-ui-kit` | Shared UI kit over gd-game-core + gd-render: the record-driven widget builder, fonts, chrome, confirm boxes, key bindings, the input state (`input`), additive / masked UI materials |
| `gd-ui` | The in-game UI windows and HUD over gd-ui-kit + gd-game + gd-render: the movable window clusters, the rebuild hub, the Esc dispatcher, the paper-doll builders, and the presentation state (`state`) the binary's input systems share |
| `gd-world` | World streaming over gd-game + gd-render: levels parsed in the background and spawned a slice per frame, lingering unloaded levels, decoration animation |
| `gd-audio` | Sound over gd-game: area music / ambience, sound paks, emitters, voices, the port's own mixer and output devices |
| `grimdawn` | The binary: the window shell (`shell`: app runner over gd-window, dev logger), input, the menu scene, the audio / world / menu-scene-coupled windows (options, localmap, survival, credits, mainmenu, ...), dressing gameplay entities with models / effects |
| `gd-tools` | CLIs: `gd-tools` (arc / arz), `gd-map`, `gd-mesh`, `gd-nav`, `gd-pfx`, `gd-rec` (merged records), `gd-save`, `gd-story`, `gd-tex` |

Module doc comments are the reference for formats and rules: read them before re-deriving anything.

## Docs
| Task | Read |
|---|---|
| Any code change | this file + the module docs of the files you touch |
| New systems, states, gating, requests, session lifecycle, UI rebuilds | `docs/architecture.md` |
| Running the game, tests, hooks, smoke runs | `docs/running.md` |
| Decompiling the real game | `docs/reverse-engineering.md` |
| Porting to a new game version | `docs/updating.md` |
| Local, untracked notes (read if present) | `AGENTS.local.md` |

Keep docs short and current: no changelogs or Done lists (commit messages carry the history). Engine detail
goes in the module doc comment, not in `docs/`.

## Working efficiently
- Filter command output (`docs/running.md`, "Cheap output"). While working, test only the crate you touched.
  Run `cargo test --workspace` and clippy once, before committing.
- Prefer headless gd-game / gd-sim checks over game runs. Take a screenshot only to see that something works,
  then downscale and crop it.
- Agents: only for parallel, disjoint work. Each one owns its own files. No worktrees.
- Final reports: what changed, where, and the test result.
