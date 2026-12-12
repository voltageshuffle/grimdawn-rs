# Architecture

Layering, crates and coding rules: `AGENTS.md`. This file holds cross-cutting conventions; module doc comments hold the rest.

## Engine conventions
- Every crate names the Anvil crates it uses and exposes a `prelude` module. Engine internals: the Anvil repo.
- gd-audio reads the map via `gd_game_core::save::MapLayout` and the menu via `gd_game_core::backdrop::MenuBackdrop`, so it never waits on gd-world.
- vfs merge order: base → gdx1 → gdx2 → gdx3 → mod.
- Rendering is gamma-space, UNORM textures sampled raw, no sRGB decode/encode (`gd_render::gfx` module doc).

## State and data flow
- **One source per value.** Per-entity state lives in components, not resource maps; readers query the component. `SkillTrees` and `GameEngineRules` are built lazily once per `GameData` (one per mounted database); a mod change replaces `GameData` and drops them.
- **Requests.** UI/input write a message; a gd-game system applies it. Gameplay tells presentation through messages too.
- **Dressing seam.** gd-game spawns data components; grimdawn adds models and effects on `Added<…>`.
- **Stable entities.** The player survives equipment changes; only the render body is rebuilt.
- **Streaming despawns in `Last`.** Unloaded levels and their contents get `levels::Unload`; `levels::despawn_unloaded` removes them after the frame's commands.
- **Asset lifetime.** No timer eviction: an asset goes when its last holder drops it. Path-keyed weak caches (`gd_game_core::weak_cache`, `gd_render::textures::WeakHandles`) refind live values; `Recent` rings keep the last used warm. After level unload or session end the binary returns free allocator pages.
- **Crucible and Shattered Realm.** The Crucible is a mod mounted over the install; `Choice::survival` is the single source of "this is a Crucible session" (systems never inspect the overlay). The Shattered Realm is world-map regions driven by `gd_story::endless` and `gd-game/src/endless.rs`. A save whose `map.dat` names a different mod is refused (`Choice::mod_mismatch`); the Crucible is exempt.
- **Determinism.** Gameplay draws only from `gd_game_core::rng` (seeded per `TestGame`) or `gd_rules::Rng`, never a `fastrand` global. `anvil_platform::collections` maps iterate in insertion-dependent order: sort where order matters.

## Data layout and hot paths
`AGENTS.md`'s performance rules, applied to the ECS:
- **Components are data, systems are passes.** A component holds the few fields one pass reads; rare fields go in a separate component or a `u32`-indexed side table. Markers and `Without<..>` filters select entities; no pass branches on a flag a filter could handle.
- **Ids, not names.** Records, skills, items, sounds resolve to dense ids at mount (`GameData`). A `String`/path in a component is a load-time key.
- **Scratch memory** is a `Local` + `clear()`; frame-lifetime data goes in a pool owned by its filling system.
- **Skip, then batch.** `Changed`/`Added`, `run_if`, spatial grids and culling decide what runs; what runs goes over contiguous slices, instanced/batched on the GPU, uploads written straight into mapped staging memory.

## App phases, gating and session lifecycle
- `gd_ui::state::session::AppState { Menu, Loading, InGame }`; the binary mirrors session resources into it. gd-game has no states. Data loads at startup.
- **Gating.** Every HUD, window and tooltip system is in `gd_ui_kit::UiPlaySet` (or one child set, never both). A gd-game system needing a session resource takes plain `Res` with `run_if(resource_exists::<..>)`; `Option<Res<..>>` only for genuinely optional data, with a comment.
- **Ordering** uses public sets (`InventorySet`, `PlayerSet`, `StoryStage`, ...). A set nobody is in orders nothing, silently: check its `.in_set(..)` exists.
- **Session end** runs in process (`crates/grimdawn/src/exit/mod.rs` + `gd_game::session::end_session_state`): despawn session entities, remove/reset session resources (UI layouts included), restart the menu. `exit/tests.rs::every_registered_resource_is_reset_or_kept` enforces that new session state is reset or kept; add new game crates to its CRATES and scan list (engine `anvil_*` resources are not listed). A `Local` caching session data takes `NewSession` and clears when `begun()`. Never despawn `IsResource` entities.
- **Hooks.** `GD_*` variables are parsed once into `Hooks` (`gd_game_core::hooks`), `dev` feature only: every read is `#[cfg(feature = "dev")]` (hook-only system and its `add_systems`, a dev overlay system `.after()` the production one, or a `hooks` param plus branch). Use `try_despawn` / `try_insert` on entities another system may remove the same frame.

## UI
- `gd_ui::rebuild` builds the HUD in root groups, each with a signature holding only what changes layout, never per-frame values: bars, numbers, cooldowns animate in place. Windows read UI scale at build. Dragging and scrolling move a container; they don't rebuild.
- Reuse shared blocks: gd-ui-kit widgets / tip / confirm / layout helpers, gd-ui window chrome, rollovers, item tooltips.
- Adaptive layout: columns of rows placed from measured text (`gd_ui_kit::layout`); buttons grow to their label. FNTD (ja/ko/zh/vi) fonts use real TrueType metrics and wrap CJK-aware; single-line text never wraps.
- One Esc dispatcher (`gd_ui::esc_dispatcher`) closes the frontmost modal/focus entry and consumes the press, or opens the game menu when none; input systems that swallow the keyboard leave Escape for it. Buttons activate on left press. Window open/close behavior: `WindowPolicy` table (`gd_ui::window`).

## Invariants worth keeping
- **Combat parity.** Combat f32 operation order and RNG draw order are pinned. Check against gd-sim `tests/sim/stats_db.rs`, gd-game `tests/game/determinism.rs` and seeded `TestGame` hashes. Never edit a test to make it pass. Don't parallelise casting systems (shared components and thread-local RNG order).
- **Keep:** pooled particle materials, backgrounded streaming, `Without<Dressed>` markers, fail-closed gd-formats parsing with LZ4/dimension caps.
- **Lua quirks to keep** (don't "fix"): `Character.Turn` is a no-op (glue passes ms=0), `Player.GetPlayerName` returns "", `Object.Cache/Release` are headless no-ops, overload dispatch stays lenient.
