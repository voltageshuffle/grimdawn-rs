# Parity with the real game's stats

Two layers keep the character sheet equal to the real game's:

- **`real_parity` test** (`crates/gd-game/tests/game/real_parity.rs`, runs with `cargo test`): a few characters and
  the values the real game showed for them (`real_parity.tsv`, written by a tool). It builds them over the install
  (`GD_ROOT`; skipped without it), runs our production pipeline and fails on any sheet row that differs. Rewriting
  the stat code (an optimisation, a refactor) must keep it green.
- **Harness** (`re/harness/`): reads the real game's sheet for any number of generated characters, straight from the
  running game. It finds differences, and refreshes the test's values after a game update.

## What the harness reads

The real game runs under Proton with `re/harness/gdhook` (a `winmm.dll` proxy the game loads itself through
`WINEDLLOVERRIDES`; it does nothing unless `GDHOOK_PORT` is set). Its command server runs on the game's main thread
(`gdhook/src/lib.rs` lists the commands). Per save, `hookrun.py`:

1. installs the save into a copy of your Proton prefix (`<GD_WINE_PREFIX>-h<i>`, made on first use: your own saves and
   settings are never touched), selects it and its difficulty in `save/playmenu.cpn`, and sets
   `windowPosition = 0 0` / `inactiveUpdateRate = 60` in that copy's `options.txt`;
2. launches, starts the character through the main menu's own start state (no cursor or keyboard), waits until the
   player is in the world and releases the post-load restoration hold;
3. focuses the window for a few seconds: toggled skills (auras) are only cast by the input-driven player controller,
   which runs only while the game window has focus;
4. reads `raw` (exact attribute / life / energy / OA / DA floats) and `sheet` (every value of the three sheet pages,
   as drawn), then quits through the game.

Windows live on a separate Hyprland workspace and the focus returns to yours after each step (one instance holds the
focus at a time). Two instances run side by side (about 12 s per save).

Only weapon set I is generated and read. P00 (a level-1 character with nothing equipped) shows Average Item Level 1
in the game: the story's starting necklace is equipped when the game starts, which our generator computes before.

## Setup

- Linux with Hyprland, Python 3, the Rust target `x86_64-pc-windows-msvc` (`rustup target add`; links with `rust-lld`).
- The game installed for Wine (`GD_ROOT`), its Proton prefix with a character started once (`save/playmenu.cpn` must
  exist), and the Proton build: `GD_ROOT`, `GD_WINE_PREFIX`, `GD_PROTON` in `local.env` (`local.env.example`).
- Scratch output goes to `${GD_PARITY_DIR:-$PWD/parity}` (`parity/` is gitignored).
- Build the hook once: `cd re/harness/gdhook && cargo build --release`. The runner copies it next to `Grim Dawn.exe`
  for a batch and removes it afterwards.

## Workflow

```sh
source local.env
W=${GD_PARITY_DIR:-$PWD/parity}
# 1. Tables the spec is written from (items, affixes, skills, devotions)
GD_GEN_EXPORT=$W/db cargo test -p gd-game --test game real_saves::export_tables -- --ignored
# 2. The spec: the characters to check (edit re/harness/mk.py; final_builds.txt holds hand-made full builds)
python3 re/harness/mk.py                          # -> $W/spec.txt
# 3. The saves and our sheet for each
GD_GEN=$W/spec.txt GD_GEN_OUT=$W/out cargo test -p gd-game --test game real_saves::generate -- --ignored
# 4. The real game's sheet for each (all saves of $W/out, or the ids given)
python3 re/harness/hookrun.py --instances 2       # -> $W/real/<id>.json
# 5. Differences (exit 0: every save matches)
python3 re/harness/hookcompare.py compare
```

A difference is a bug until the decompile says otherwise (docs/reverse-engineering.md). `GD_GEN_DEBUG=1` on step 3
prints the player's and each worn item's requirements and which items are detached.

## Refreshing the pinned values

After a fix the game confirms, or a game update (read the cases' saves in the new game first, steps 3 and 4):

```sh
W=${GD_PARITY_DIR:-$PWD/parity}
python3 re/harness/expected.py                    # cases from $W/spec.txt + $W/real -> $W/expected_cases.tsv
GD_PARITY_CASES=$W/expected_cases.tsv \
  cargo test -p gd-game --test game real_saves::expected -- --ignored --nocapture
```

`expected.py` writes the game's value for every sheet row our sheet has (leaving out the rows that depend on attack
animation timing: DPS, attacks per second), and lists the rows where ours differs. The tool writes `real_parity.tsv`
and lists the same differences over the install: `real_parity` fails on them until the rules are fixed. The case
list is `CASES` in `expected.py`.

## A new game version

- `gdhook/src/lib.rs`: every `RVA_*` constant is an address of the 1.3.1.2 build, named after the function or global it
  is (`re/<version>/symbols.tsv`, exports). Find each again (docs/updating.md), as well as the object field offsets
  noted next to them.
- `field_map.json`: the page-1 values are found by offset in the page objects. Regenerate and read a few saves that
  match, then `python3 re/harness/hookcompare.py learn <ids>`.
- Then run the workflow on the whole spec and refresh the pinned values.
