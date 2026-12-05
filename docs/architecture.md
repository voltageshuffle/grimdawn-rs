# Architecture

Layering, crate contents and coding rules: `AGENTS.md`. This file holds only cross-cutting conventions; module doc comments hold the rest.

## Engine conventions
- Every crate names the Anvil crates it uses and exposes a `prelude` module. Engine internals (ECS, window, Vulkan layer, shaders, app shell): https://github.com/voltageshuffle/anvil (README / AGENTS.md).
- gd-audio reads the map through `gd_game_core::save::MapLayout` and the menu through `gd_game_core::backdrop::MenuBackdrop`, so it never waits on gd-world.
- vfs merge order: base → gdx1 → gdx2 → gdx3 → mod.
- Rendering is gamma-space with UNORM textures sampled raw, no sRGB decode/re-encode anywhere (details: `gd_render::gfx` module doc).


## State and data flow
- **One source per value.** Raw state lives once; per-entity state lives in components, not resource maps.
  Derived values come from one function or system and readers query the component. `SkillTrees` and
  `GameEngineRules` are built once per mounted database on `GameData` and dropped when the mod changes —
  mount first, then invalidate, with a mount generation stamp so a concurrent reader cannot cache new-mod
  data under a stale mod key.
- **Requests.** UI and input decide what a click means and write a message; a gd-game system applies it.
  Where the UI keeps state of its own, gd-game answers with a message. Gameplay tells presentation through
  messages too. The UI never mutates `Inventory` / `Stash` / `PlayerProgress`.
- **Dressing seam.** gd-game spawns data components; grimdawn adds models and effects on `Added<…>`.
- **Stable entities.** The player survives equipment changes; only the render body is rebuilt.
- **Streaming despawns in `Last`.** Unloaded levels and what lives in them get `levels::Unload`;
  `levels::despawn_unloaded` removes them after the frame's commands.
- **Asset lifetime.** Nothing is evicted on a timer: an asset goes when its last holder drops it. Path-keyed
  weak caches (`gd_game_core::weak_cache`, `gd_render::textures::WeakHandles`) find a live value again;
  `Recent` rings keep the last used ones warm. After a level unload or session end the binary returns the
  allocator's free pages.
- **Crucible and Shattered Realm.** The Crucible is a mod mounted over the install; `Choice::survival` is the
  single source of "this session is a Crucible" — systems never look at the overlay to decide gameplay. The
  Shattered Realm is regions of the world map driven by `gd_story::endless` and `gd-game/src/endless.rs`.
  A start whose save's `map.dat` names a different mod is refused (`Choice::mod_mismatch`); the Crucible is
  exempt.
- **Determinism.** Gameplay draws only from `gd_game_core::rng` (seeded per `TestGame`) or `gd_sim::combat::Rng`,
  never a `fastrand` global generator. `anvil_platform::collections` maps iterate in insertion-dependent order: sort where order
  matters.

## Data layout and hot paths
The rules are in `AGENTS.md` ("Performance and data-oriented design"); this is how they land in the ECS.
- **Components are data, systems are passes.** A component holds the few fields one pass reads; rarely read
  fields go in a separate component or a side table indexed by a `u32` id. Marker components and `Without<..>`
  filters pick the entities a pass touches, so no pass branches on a flag it could have been filtered by.
- **Ids, not names.** Records, skills, items and sounds are resolved to dense ids when the database is mounted
  (`GameData`); the per-frame code indexes tables with them. A `String` or path in a component is a load-time
  key, not something compared per frame.
- **Scratch memory is reused.** A system that needs a temporary buffer keeps it in a `Local` and `clear()`s it
  (clear it on `NewSession` if it holds session data); frame-lifetime data goes in a pool owned by the system that
  fills it, not in fresh `Vec`s.
- **Skip, then batch.** `Changed<..>` / `Added<..>`, `run_if`, per-reader spatial grids and culling decide what
  runs; what runs does so over contiguous slices, instanced or batched on the GPU side, with uploads written
  straight into the mapped staging memory.
- **Unchecked is allowed where the data is ours.** Indices produced by the baked tables, entity queries that
  cannot miss and parsed offsets already checked at load are used unchecked in hot code, with a `debug_assert!`
  stating the invariant. Only bytes straight from a file or mod are validated, once.

## App phases, gating and session lifecycle
- `gd_ui::state::session::AppState { Menu, Loading, InGame }`; the binary mirrors the session resources into
  it. gd-game has no states. Data loads at startup.
- **Gating.** Every HUD, window and tooltip system is in `gd_ui_kit::UiPlaySet` (or one child set, never
  both). A gd-game system that needs a session resource takes a plain `Res` and is registered with
  `run_if(resource_exists::<..>)`; `Option<Res<..>>` only for genuinely optional data, with a comment.
- **Ordering** goes through public sets (`InventorySet`, `PlayerSet`, `StoryStage`, ...). A set nobody is in
  orders nothing, silently — check that its `.in_set(..)` exists.
- **Session end** runs in process (`grimdawn/src/exit/mod.rs` + `gd_game::session::end_session_state`):
  despawn the session's entities, remove or reset the session resources (including the UI layouts), then the
  menu starts again. New session state needs its reset there; the exit test enumerates every registered
  resource. A `Local` caching session data takes `NewSession` and clears itself when `begun()`. Never despawn
  `IsResource` entities.
- **Hooks.** `GD_*` variables are parsed once into `Hooks` (`gd_game_core::hooks`), which exists only with the
  `dev` feature: every hook read is `#[cfg(feature = "dev")]` (a hook-only system and its `add_systems` line, a
  dev overlay system `.after()` the production one it overrides, or a `hooks` param plus its branch), so a
  release build has none. Use `try_despawn` / `try_insert` on entities another
  system may have removed the same frame.

## UI
- `gd_ui::rebuild` builds the HUD in root groups, each with a signature. A signature holds only what changes
  the layout, never a per-frame value: bars, numbers and cooldowns animate in place. Windows read the UI
  scale when built, not per frame. Dragging and scrolling move a container; they don't rebuild.
- Reuse the shared blocks instead of copying: gd-ui-kit's widgets / tip / confirm / layout helpers and
  gd-ui's window chrome, rollovers and item tooltips.
- Adaptive layout: pages are columns of rows placed from measured text (`gd_ui_kit::layout`); buttons grow to
  fit their label. FNTD (ja/ko/zh/vi) fonts measure with real TrueType metrics and wrap CJK-aware;
  single-line text never word-wraps.
- One Esc dispatcher (`gd_ui::esc_dispatcher`) walks the open modals and the focus stack, closes the
  frontmost and consumes the press, and opens the game menu when none is open; input systems that swallow
  the keyboard leave Escape for it. Buttons activate on a left press. Window open/close behaviour lives in
  the `WindowPolicy` table (`gd_ui::window`).

## Invariants worth keeping
- **Combat parity.** Combat f32 operation order and RNG draw order are pinned. Check changes against gd-sim
  `tests/sim/stats_db.rs`, gd-game `tests/game/determinism.rs` and seeded `TestGame` state hashes. Never edit a
  test to make it pass. Do not parallelise the casting systems: they mutate the same components on the same
  entities and share the thread-local RNG draw order.
- **Keep.** Pooled particle materials, backgrounded streaming, `Without<Dressed>` markers, fail-closed gd-formats
  parsing with LZ4/dimension caps.
- **Lua quirks to keep** (do not "fix"): `Character.Turn` is a no-op (the glue passes ms=0),
  `Player.GetPlayerName` returns "", `Object.Cache/Release` are headless no-ops, overload dispatch stays lenient.
- **Session reset.** `exit/tests.rs::every_registered_resource_is_reset_or_kept` enforces that new session state
  is reset or kept in `grimdawn/src/exit/mod.rs`; add new game crates to its CRATES and scan list (the engine's `anvil_*` resources are not listed: it has no session).
