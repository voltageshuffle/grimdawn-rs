# Reverse engineering

Use when stock data doesn't answer a gameplay question; not for visual parity.

## Setup
- Work only in the provided IDA databases: `re/<version>/idb/*.i64` (`Grim Dawn.exe`, `Engine.dll`, `Game.dll`, `Widget.dll`; gitignored, shared: never close another agent's instance, `dsm.list()` first). `GD_RE_DIR` in `local.env` is the current version's folder.
- Exports are MSVC-mangled `GAME::` C++, so most classes/methods are named.
- Where things are: gameplay (combat, skills, AI, items, saves) in **Game.dll**; formats, rendering, animation, world in **Engine.dll**; UI layout/drawing in **Grim Dawn.exe**.
- Updates: `updating.md`.

## Rules
- Check module doc comments before opening IDA.
- Query narrowly: one function per call, output capped. Write long decompiles to a scratch file and grep it.
- Findings go into the implementing module's doc comment.

## Citing the game
Comments hold behavior; build-specific locations live in `re/<version>/symbols.tsv` (tracked), so an update changes the table, never the comments.
- Cite **names only**: never addresses, IDA auto-names (`sub_…`), or in-memory offsets/vtable/option indices. File-format offsets (`gd-formats`) stay.
  - Functions: `` `Class::Method` `` (demangled, no `GAME::`). Unnamed ones get a name of ours in that form (`Skill::RefreshBuffDuration`).
  - Members: `` `Class.member` `` (ours, camelCase). Vtable slots: the virtual's name. Options: the option's own name.
- Table columns (tab-separated): `name  kind  module  value  origin`. `kind`: `fn`, `global`, `field`, `vslot`, `opt`. `value`: address, `+offset` (bytes; `+n*4`/`+n*8` element index as the decompile writes it, `+a..+b` range, `+a/+b` alternatives) or index. `origin`: `export`, `idb`, or `ours` (ours are applied to the IDA database too).
- A new citation adds its row. `scripts/check-re-refs` fails on addresses in `crates/` and lists cited names missing from the table.
