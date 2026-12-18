# Grim Dawn → Rust port

A playable re-implementation of Grim Dawn (base game + all expansions + the Crucible) running on the original install's data. Not wanted: gamepad, multiplayer, voice chat, Steam achievements, cloud saves.

Engine: **Anvil**, the git submodule `engine/` (https://github.com/voltageshuffle/anvil; its README / AGENTS.md are the reference). Engine changes are made in `engine/` with its own commits and checks (`docs/running.md`, "Updating Anvil"): commit and push the engine first, then commit the game with the new pointer. Never work around the engine inside a game crate; fix it in Anvil.

## Priorities
1. **Plays like Grim Dawn.** Rules (stats, damage, skills, loot, quests, saves) follow the real game: read the stock data, decompile (`docs/reverse-engineering.md`) when data doesn't say.
2. **Our engine, our structure.** Deviate slightly when it buys performance, modularity or simpler code (in that order); write the deviation into the module doc comment.
3. **Looks like Grim Dawn, not a pixel copy.** No long screenshot-comparison series; never trade performance for parity.

## Performance and data-oriented design
Speed is the tiebreaker, ahead of safety, idiom, generality and API polish. Player-visible rules (and the pinned combat order in `docs/architecture.md`) decide *what* is computed; this decides *how*. Same behavior: take the faster; equally fast: the simpler.
- **Data first.** Flat `Vec`/arrays/slices, SoA where passes touch few fields, `u32` indices/handles instead of pointers, `Box`, `Rc`, `Arc`, `RefCell` or `HashMap<String, _>`. Split hot/cold fields; small components; systems walk dense storage in one job.
- **Specialise.** No generic frameworks, trait hierarchies, `dyn`, builders, config knobs or layers "for later". Dispatch with enums, tables, `match`. Duplicating a short hot loop is fine.
- **Work once, early.** Resolve names/paths/ids to indices, parse, sort, bake at load or on change, never per frame/entity. No string keys, compares or formatting on runtime paths. Skip work: change detection, dirty flags, `run_if`, early-outs, grids, culling.
- **No allocation on hot paths** (per-frame, per-entity, per-vertex, per-asset-load): no clone, `collect`, `format!`, `String`. Borrow; reuse buffers (`Local<Vec>` + `clear()`, arenas, pools); `with_capacity`; fixed arrays for small sets.
- **Safety is not a goal.** `unsafe`, `get_unchecked`, `MaybeUninit`, transmute/byte casts of POD, `*_unchecked` are fine wherever they remove a check, copy, init or branch. No defensive checks, `Option`/`Result` plumbing or clamps for impossible states: state the invariant in one line and `debug_assert!` it. Validate only where untrusted bytes enter (file/mod parsing, once at load; `gd-formats` fail-closed caps).
- **Layout and codegen.** x86-64-v3: vectorisable loops (SoA, no early exits, branchless selects), `anvil_scene::math` / SIMD where it pays (intrinsics from `anvil_platform::arch`: safe, immediates as const generics, no `core::arch`). `#[repr(C)]`, field order, alignment for GPU data; `#[inline]` tiny hot fns, `#[cold]` slow paths. Maps and sets from `anvil_platform::collections`, the table picked by its keys and use (its module doc), with a one-line reason at the declaration. Parallelise disjoint data inside systems (`par_iter`, task-pool scopes, `anvil_platform::thread::scope`; systems themselves run in order on one thread), not where order is pinned.
- **Measure the non-obvious.** Take obvious wins unprofiled; SIMD, custom structures and `unsafe` tricks need a throwaway micro-benchmark or frame-time number, quoted in the commit message. Cold code stays plain.
- **Clippy and style yield to speed:** `#[allow(...)]` with a one-line reason. No safety-only error types/wrappers/newtypes on hot paths.

## Rules
- **Layering:** Anvil (`anvil-*`, submodule `engine/`, excluded workspace dir; path deps declared once in root `[workspace.dependencies]`) names no game crate. Game chain: `gd-formats` → `gd-rules` → {`gd-sim` ‖ `gd-story`} → `gd-game-core` → {`gd-game-actors` → `gd-game` ‖ `gd-render` → `gd-ui-kit`} → {`gd-ui` ‖ `gd-world` ‖ `gd-audio`} → `grimdawn`; `gd-tools` holds the CLIs. A crate uses only crates before it.
- **One source per value.** Raw state lives once; each derived value comes from one function or system. Never cache a copy; a second writer is the bug.
- **The UI only reads** (`ui::view::collect` → `HudValues`, gameplay components). UI/input send messages; gd-game applies the rules. UI never mutates `Inventory`, `Stash` or `PlayerProgress`.
- **Session state is resources**, never process globals. Sessions end in process (`crates/grimdawn/src/exit/mod.rs`): new session state needs its reset there; a `Local` caching session data takes `NewSession`. Test hooks come from `Res<Hooks>`, never `std::env`, exist only with the `dev` feature, and every hook read is `#[cfg(feature = "dev")]`.
- **Text and logging.** No `core::fmt` anywhere (our `core` has no `Display`, `Debug`, `{:?}`, `write!` or `assert_eq!`): text goes through `anvil_platform::fmt` (`Fmt` into a `Sink`; `format!`/`fmt!`/log/`err!` macros take pieces, `format!("hp ", hp, "/", max)`). Text that is only read (a lookup key, a label) is `&text!(..)` on the stack, never `&format!(..)`; numbers write straight into the sink, never through `to_string()`. Enums print through `name()`, ids through their index. Log macros compile out of release: nothing the player needs goes only to the log. Panic and assert messages are never printed (our `core` traps): write none.
- **No std, no alloc, no third-party crates.** `core` and `compiler_builtins` are the engine's own (`anvil-core`, `anvil-builtins`; every crate depends on both under those names, see `anvil-core`'s module doc): Rust's are never linked. Add what code needs to them, specialised; a link error names a missing library call (`anvil-builtins`). No 128-bit division or 128-bit int/float conversion; containers come from `anvil-platform`. Every crate, binary, build script and test is `#![no_std]`; binaries and build scripts are `no_main` on `anvil_platform::entry!`, tests run on `anvil_platform::test` (`#[test_case]`, crate boilerplate in its module doc). No `extern crate std`, not even in tests (it breaks the link); libraries set `[lib] doctest = false`. OS access (files, env, processes, threads, time, printing) goes through `anvil-platform`, scalar float math through `anvil_platform::math::Float`.
- **Baseline.** x86-64-v3 (AVX2, FMA, BMI1/2). Every profile, tests included, uses `panic = abort`, and every panic in our `core` is one trap: nothing may rely on a panic message.
- **Checks are assumptions in shipped builds.** `cargo linux` / `cargo windows` (`--cfg anvil_unchecked`) delete every failed-check path: bounds, `unwrap`, `expect`, `assert!`, `panic!`, `unreachable!`, division by zero are undefined behaviour there, so they state invariants only. A failure a correct program can meet (I/O, the GPU, allocation, install/mod/save data not yet validated) uses `or_abort()` or `anvil_platform::process::abort()`, which end the process in every build. Tests, development builds and build scripts keep the traps.
- **Build/run** with `cargo dev-build` / `cargo dev` (enable `dev`); no plain `cargo build -p grimdawn` while developing (release: `docs/running.md`).
- **`cargo clippy --workspace --all-targets` stays clean.**
- **No machine-specific paths in tracked files**: they live in gitignored `local.env` (template `local.env.example`).
- **No new tests by default.** Verify with a throwaway check (deleted afterwards) or a game run. Add tests only on request or for save format changes. Never a regression test for one bug/record/edge case. Tests read nothing outside the repo except the install (`GD_ROOT`) and need no GPU, window or audio; `#[ignore]`d parity tools in `real_saves` may use the paths their env vars name (`docs/parity.md`).

## Layout
|Crate|Holds|
|---|---|
|`gd-formats`|ARC, ARZ, maps, meshes, textures, saves; `vfs` merges base + expansions + mods; inventory grid types|
|`gd-rules`|ECS-free primitives for gd-sim/gd-story: `expr`, `mode`, `faction`, `Rng`|
|`gd-sim`|ECS-free rules: stats, combat, actor profiles, skills, items, nav, equip, proxy/setpiece|
|`gd-story`|Lua host (quests, dialogs, own Lua 5.1 VM `vm`), Shattered Realm generation (`endless`)|
|`gd-game-core`|Components, resources, messages, pure resolvers, SystemSets (no systems)|
|`gd-game-actors`|Headless actor systems: movement, nav, combat, monster AI, skills/casting, afflictions, pets, player profile|
|`gd-game`|Headless gameplay systems over gd-game-actors: world objects, loot, items, story, saves; `GameLogicPlugin`; `testing::TestGame`|
|`gd-render`|Drawers and frame graph (`gfx`, Slang shaders via `build.rs`), models, characters, FX, decals, water, camera|
|`gd-ui-kit`|Record-driven widget builder, fonts, chrome, confirm boxes, key bindings, UI materials|
|`gd-ui`|In-game windows and HUD, rebuild hub, Esc dispatcher, paper-doll builders, shared presentation `state`|
|`gd-world`|Background level parsing/streaming, lingering levels, decoration animation|
|`gd-audio`|Music, ambience, sound paks, emitters, voices, sound cache|
|`grimdawn`|Binary: cursor, menu scene, audio/world/menu-coupled windows, dressing entities with models/effects|
|`gd-tools`|CLIs: `gd-tools` (arc/arz), `gd-map`, `gd-mesh`, `gd-nav`, `gd-pfx`, `gd-rec`, `gd-save`, `gd-story`, `gd-tex`|

Module doc comments are the reference for formats and rules: read them before re-deriving anything.

## Docs
|Task|Read|
|---|---|
|Any code change|this file + module docs of touched files|
|Systems, states, gating, requests, session lifecycle, UI rebuilds|`docs/architecture.md`|
|Running, tests, hooks, Anvil updates|`docs/running.md`|
|Decompiling|`docs/reverse-engineering.md`|
|Stats parity harness|`docs/parity.md`|
|New game version|`docs/updating.md`|

Keep docs short and current: no changelogs or Done lists. Detail goes in module doc comments.

## Working efficiently
- Filter command output (`docs/running.md`, "Cheap output"). Test only the touched crate while working; run `cargo test --workspace` and clippy once before committing.
- Prefer headless gd-game / gd-sim checks over game runs. Screenshots only to see something works; downscale and crop.
- Agents: only for parallel, disjoint work, each owning its files. No worktrees.
- Final reports: what changed, where, test result.
