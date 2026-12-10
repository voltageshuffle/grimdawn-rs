# Updating to a new game version

The port runs on the install's data, so most of a patch arrives for free. The work is finding the few rules that
changed in the binary, and checking which of them we actually share. Work in this order; each step narrows the
next.

## 1. Install side by side
The reference build is GOG's (no DRM wrapper: every binary analyses as shipped). Get the installers from the
GOG library, then extract the base game and every DLC installer, base first, into one folder; each DLC writes
into the same tree:
```sh
for exe in setup_grim_dawn_<version>*.exe setup_grim_dawn_-_*.exe; do innoextract --gog -m -s -d <games>/gog_gd_<version> "$exe"; done
```
Then analyse `x64/{Grim Dawn.exe, Engine.dll, Game.dll, Widget.dll}` (32-bit copies sit beside the install
root; ignore them). `app/`, `commonappdata/`, `__redist/` and the `goggame-*` files are GOG packaging.

One folder per version (`gog_gd_1_3_1_2`), one RE subfolder per version (`<re>/gog_1_3_1_2`). Point `GD_ROOT` and
`GD_RE_DIR` in `local.env` at the new ones. **Keep the previous version until the port is done** — every step
below compares against it. Delete it afterwards.

Check a database is fully analysed before trusting it: a healthy `Grim Dawn.exe` has ~15.6k functions,
`Game.dll` ~31k, `Engine.dll` ~14k, `Widget.dll` ~0.5k.

## 2. Diff the records
```sh
scripts/with-env cargo run --release -p gd-tools --bin gd-rec -- \
  "$GD_ROOT" --diff <old install> > "$GD_RE_DIR/notes/records-diff-<old>.txt"
```
Triage the diff, not the patch notes:
- **New field names on existing records** — the only part that can need code. Grep each name in `crates/`;
  a name we never read is a candidate. (1.3.1.2: `correctParticles`, `removeOnUnload`.)
- **`class:` changes** — a record moving to a class we may not handle on that path. (1.3.1.2: a pet heal
  `Skill_BuffOther` → `Skill_BuffRadius`, a boss projectile → `Skill_AttackProjectileBurst`.)
- **Added / removed records** — usually content. Removed ones are often empty stubs.
- Everything else is values in fields we already read: no work.

## 3. Get the real change list from the binaries
The patch notes describe intent; the changed functions describe what happened. Dump both versions' functions
and pair them:
```sh
# per version, per module — on a COPY of the .i64, never one another agent has open
DUMP_OUT=<dir>/<version>/Game.dll.jsonl idat -A -Sscripts/re-features.py <copy>.i64
scripts/re-match <dir> <old> <new> --symbols re/<old>/symbols.tsv re/<new>/symbols.tsv
```
`re-match` anchors on names both builds export, then grows the pairing by instruction hash, size, strings and
the call graph. It writes:
- **`changed.tsv`** — the functions whose code differs. This is the update's work list.
- **`unmatched.tsv`** — old functions with no counterpart.
- the new **`symbols.tsv`**, with `fn` / `global` rows re-addressed. Rows it cannot place keep `?`; place those
  by hand from callers, strings and constants. `field` / `vslot` rows are checked against the offsets the paired,
  unchanged functions use (the owning class's methods first); a moved one is re-addressed, a conflicting one
  becomes `?`. **`offsets.tsv`** lists the moved, conflicting and majority-only rows to review. Option rows
  carry over unchecked: diff `Options::Options` between the builds.

Sanity-check the matcher on a build pair you already know: hide a fifth of the names the old database has and
see how many it re-finds correctly.

Then write our names into the new databases so the decompiles read like the comments:
```sh
MODULE=Game.dll TABLE=re/<new>/symbols.tsv idat -A -Sscripts/re-apply-names.py <re>/<new>/idb/Game.dll.i64
```
Run modules one at a time. The script must not call `save_database` itself: `idat -A` already saves on exit,
and saving twice corrupts the `.i64`.

## 4. Decide what we actually share
**Their bug is not necessarily our bug.** Our engine is structured differently; a fix to their plumbing may have no
counterpart here. For each changed function, read the old and new decompile, then find our equivalent and ask
whether the wrong behaviour is reachable. Write the answer down either way.

Only port what is reachable. A new visual field is not worth a renderer change unless our version looks wrong
(`AGENTS.md`, priority 3).

## 5. Verify and finish
- `scripts/with-env scripts/check-re-refs` against **both** tables: no addresses left in comments, no cited
  name missing from the table.
- `cargo clippy --workspace --all-targets`, then `scripts/with-env cargo test --workspace` on the new data.
- Stats: run the real-game harness on the whole spec and refresh the `real_parity` values (`docs/parity.md`, "A new
  game version").
- Bump `game-version` under `[workspace.metadata.grimdawn]` in the root `Cargo.toml` and the version in `README.md`:
  release titles and notes name it, and `scripts/release-notes` refuses to run while the two differ.
- New findings go in the implementing module's doc comment; new names go in the table
  (`docs/reverse-engineering.md`, "Citing the game"). A function new in this version gets a `gone` row in the
  old table.
