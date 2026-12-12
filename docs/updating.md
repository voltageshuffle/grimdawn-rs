# Updating to a new game version

The port runs on the install's data, so most of a patch arrives free. The work is finding the few binary rules that changed and which of them we share. Each step narrows the next.

## 1. Install side by side
Reference build is GOG's (no DRM wrapper). Extract the base installer and every DLC installer, base first, into one folder:
```sh
for exe in setup_grim_dawn_<version>*.exe setup_grim_dawn_-_*.exe; do innoextract --gog -m -s -d <games>/gog_gd_<version> "$exe"; done
```
Analyse `x64/{Grim Dawn.exe, Engine.dll, Game.dll, Widget.dll}` (ignore the 32-bit copies and GOG packaging). One install folder and one RE subfolder per version; point `GD_ROOT` and `GD_RE_DIR` in `local.env` at the new ones. **Keep the previous version until the port is done**, then delete it.

Check databases are fully analysed: ~15.6k functions in `Grim Dawn.exe`, ~31k `Game.dll`, ~14k `Engine.dll`, ~0.5k `Widget.dll`.

## 2. Diff the records
```sh
scripts/with-env cargo run --release -p gd-tools --bin gd-rec -- \
  "$GD_ROOT" --diff <old install> > records-diff-<old>.txt
```
- **New field names on existing records**: the only part that can need code. Grep each in `crates/`; a name we never read is a candidate.
- **`class:` changes**: a record moving to a class we may not handle on that path.
- **Added/removed records**: usually content; removed ones are often empty stubs.
- Everything else is values in fields we read: no work.

## 3. Real change list from the binaries
```sh
# per version, per module, on a COPY of the .i64, never one another agent has open
DUMP_OUT=<dir>/<version>/Game.dll.jsonl idat -A -Sscripts/re-features.py <copy>.i64
scripts/re-match <dir> <old> <new> --symbols re/<old>/symbols.tsv re/<new>/symbols.tsv
```
`re-match` anchors on names both builds export, then grows the pairing by instruction hash, size, strings and call graph. It writes:
- **`changed.tsv`**: functions whose code differs, the update's work list.
- **`unmatched.tsv`**: old functions with no counterpart.
- the new **`symbols.tsv`**; unplaceable rows keep `?` (place by hand from callers, strings, constants). `field`/`vslot` rows are checked against offsets used by paired unchanged functions; **`offsets.tsv`** lists moved, conflicting and majority-only rows to review. Option rows carry over unchecked: diff `Options::Options`.

Then apply our names to the new databases, one module at a time:
```sh
MODULE=Game.dll TABLE=re/<new>/symbols.tsv idat -A -Sscripts/re-apply-names.py <re>/<new>/idb/Game.dll.i64
```
The script must not call `save_database`: `idat -A` saves on exit, and saving twice corrupts the `.i64`.

## 4. Decide what we share
Their bug is not necessarily ours. For each changed function, read old and new decompile, find our equivalent, and ask whether the wrong behavior is reachable here; write the answer down either way. Port only what is reachable; a new visual field isn't worth a renderer change unless ours looks wrong.

## 5. Verify and finish
- `scripts/with-env scripts/check-re-refs` against **both** tables.
- `cargo clippy --workspace --all-targets`, then `scripts/with-env cargo test --workspace` on the new data.
- Stats: rerun the harness on the whole spec and refresh `real_parity` values (`docs/parity.md`).
- Bump `game-version` under `[workspace.metadata.grimdawn]` in the root `Cargo.toml` and the version in `README.md` (`scripts/release-notes` refuses to run while they differ).
- Findings go in module doc comments; new names in the table (`docs/reverse-engineering.md`). A function new in this version gets a `gone` row in the old table.
