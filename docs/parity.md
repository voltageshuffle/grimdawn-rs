# Parity with the real game's stats

- **`real_parity` test** (`crates/gd-game/tests/game/real_parity.rs`, in `cargo test`): a few characters with the values the real game showed (`real_parity.tsv`). It builds them over `GD_ROOT` (skipped without), runs our pipeline and fails on any differing sheet row. Stat rewrites must keep it green.
- **Harness** (`re/harness/`): reads the real game's sheet for generated characters from the running game, to find differences and refresh the test's values after an update.

## How the harness reads
The game runs under Proton with `re/harness/gdhook` (a `winmm.dll` proxy, inert unless `GDHOOK_PORT` is set; commands in `gdhook/src/lib.rs`). Per save, `hookrun.py`:
1. installs the save into a copy of your Proton prefix (`<GD_WINE_PREFIX>-h<i>`; your own saves are never touched) and selects it in `save/playmenu.cpn`;
2. launches, starts the character through the menu's start state, waits for the world;
3. focuses the window briefly (toggled auras are cast only by the focus-driven player controller);
4. reads `raw` (exact attribute/life/energy/OA/DA floats) and `sheet` (all values of the three sheet pages), then quits.

Windows use a separate Hyprland workspace; two instances run side by side (~12 s per save). Only weapon set I is generated and read. P00 (level 1, nothing equipped) shows Average Item Level 1 in the game because the story's starting necklace is equipped at start.

## Setup
- Linux + Hyprland, Python 3, Rust target `x86_64-pc-windows-msvc`.
- Game installed for Wine with a Proton prefix that has started a character once; `GD_ROOT`, `GD_WINE_PREFIX`, `GD_PROTON` in `local.env`. Output goes to `${GD_PARITY_DIR:-$PWD/parity}` (gitignored).
- Build the hook once: `cd re/harness/gdhook && cargo build --release`.

## Workflow
```sh
source local.env
W=${GD_PARITY_DIR:-$PWD/parity}
# 1. Tables the spec is written from
GD_GEN_EXPORT=$W/db cargo test -p gd-game --test game real_saves::export_tables -- --ignored
# 2. The spec (edit re/harness/mk.py; final_builds.txt holds hand-made builds)
python3 re/harness/mk.py                          # -> $W/spec.txt
# 3. Saves and our sheet for each
GD_GEN=$W/spec.txt GD_GEN_OUT=$W/out cargo test -p gd-game --test game real_saves::generate -- --ignored
# 4. The real game's sheet for each
python3 re/harness/hookrun.py --instances 2       # -> $W/real/<id>.json
# 5. Differences (exit 0: all match)
python3 re/harness/hookcompare.py compare
```
A difference is a bug until the decompile says otherwise. `GD_GEN_DEBUG=1` on step 3 prints requirements and detached items.

## Refreshing pinned values
After a confirmed fix or game update (redo steps 3 and 4 first):
```sh
python3 re/harness/expected.py                    # -> $W/expected_cases.tsv
GD_PARITY_CASES=$W/expected_cases.tsv \
  cargo test -p gd-game --test game real_saves::expected -- --ignored --nocapture
```
`expected.py` writes the game's value for every sheet row we have (except attack-timing rows: DPS, attacks per second) and lists where ours differs; the test writes `real_parity.tsv`, and `real_parity` fails on those differences until fixed. Cases: `CASES` in `expected.py`.

## A new game version
- `gdhook/src/lib.rs`: every `RVA_*` is a 1.3.1.2 address named after its function/global (`re/<version>/symbols.tsv`); re-find each (docs/updating.md), plus the noted field offsets.
- `field_map.json` (page-1 values by offset): regenerate, read a few matching saves, `python3 re/harness/hookcompare.py learn <ids>`.
- Rerun the workflow on the whole spec and refresh pinned values.
