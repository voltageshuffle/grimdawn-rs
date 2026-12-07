# grimdawn-rs

A re-implementation of Grim Dawn (base game, all expansions, the Crucible) in Rust on its own no_std engine ([Anvil](https://github.com/voltageshuffle/anvil), a separate repo): own
Vulkan 1.3 renderer, window, audio and Lua host, with its own forked ECS only. It runs on the data from your own copy of
the game; the repo holds no assets.

**1.2.3** — built on Anvil 0.2.3: faster shadows, ambient occlusion and distortion in busy areas such as Kurnhold; `GD_SHOT` runs follow the video options.
Targets Grim Dawn **1.3.1.2**. Other game versions may have different data and rules, and may not work.

## Goals
1. **Plays like Grim Dawn.** Stats, damage, skills, loot, quests and saves follow the original rules.
2. **Our own engine.** Data-oriented and performance-first; differences from the original are documented in module doc comments.
3. **Looks like Grim Dawn.** It reads as the same game; it is not a pixel copy.

## Status
Playable single-player end to end: campaign, all three expansions, the Crucible and the Shattered Realm, custom games (mods), quests and story through the Lua host, saving and loading.
Out of scope: gamepad, multiplayer, voice chat, Steam achievements, cloud saves.
Saves use the original encodings (`.gdc`, `.gdd`, `.fow`, `.gst`, `map.dat`), so characters move between the port and the real game.

## Features beyond the engine
- `showFPS` overlay and `maxFPS` frame limiter.
- [Item styles](#item-styles): user rules (Grim Raynbow-like) that recolour, tag or hide item names.

## Playing
You need Grim Dawn **1.3.1.2** installed (Steam or GOG, with whichever expansions you own). The port never
writes into the game's folder.

### System requirements
- Linux x86-64 or Windows x86-64.
- A CPU with AVX2 (Intel Haswell, 2013 or newer; AMD Excavator 2015 or Zen, 2017 or newer).
- A GPU with a Vulkan 1.3 driver that supports descriptor indexing (update-after-bind, partially bound) and buffer device address (any current desktop driver).
- Linux: Wayland (`libwayland-client`) or X11 (`libxcb`, `libxkbcommon`), and the Vulkan loader (`libvulkan`).
  Sound goes through PipeWire, or ALSA when PipeWire is missing. The port opens all of these at runtime.

### From a GitHub release
1. Download `grimdawn-rs-windows-x86_64.zip` or `grimdawn-rs-linux-x86_64.tar.gz` from the
   [Releases](../../releases) page and unpack it.
2. Either copy `grimdawn.exe` (Windows) / `grimdawn` (Linux) **into your Grim Dawn folder**, the one that holds
   `database/database.arz`, and start it from there; or keep it anywhere and tell it where the game is:
   ```sh
   grimdawn --game-dir "C:\Program Files (x86)\Steam\steamapps\common\Grim Dawn"   # Windows
   ./grimdawn --game-dir "$HOME/.local/share/Steam/steamapps/common/Grim Dawn"      # Linux
   ```
   Without `--game-dir` the port looks in the folder of the executable, then in the folder you start it from.
   If neither holds the game it exits with "no Grim Dawn install found", naming the folders it tried.

Windows: the build is unsigned, so SmartScreen may warn ("More info" → "Run anyway"). Linux: the build needs
glibc 2.39 or newer (Ubuntu 24.04, Fedora 40, any current Arch) and runs on Wayland or X11; if the file lost its
execute bit, `chmod +x grimdawn`.

### Where the game usually is
|Store / launcher|Typical folder|
|---|---|
|Steam, Windows|`C:\Program Files (x86)\Steam\steamapps\common\Grim Dawn`|
|Steam, Windows, other library|`D:\SteamLibrary\steamapps\common\Grim Dawn`|
|GOG Galaxy, Windows|`C:\Program Files (x86)\GOG Galaxy\Games\Grim Dawn`|
|GOG offline installer, Windows|`C:\GOG Games\Grim Dawn`|
|Steam, Linux (Proton)|`~/.local/share/Steam/steamapps/common/Grim Dawn`|
|Steam, Linux, Flatpak|`~/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Grim Dawn`|
|Heroic (GOG), Linux|`~/Games/Heroic/Grim Dawn`|

On Steam you can also right-click Grim Dawn → Manage → Browse local files to open the folder.

### Saves and settings
The port keeps its own folder, separate from the real game's: `%APPDATA%\grimdawn-rs` on Windows,
`~/.local/share/grimdawn-rs` on Linux (`$XDG_DATA_HOME/grimdawn-rs` if set). Characters are in `save/`, options
and key bindings in `Settings/`. The save files use the game's formats, so a character folder can be copied
between the port and the real game.

### Item styles
The loot filter window (O) has an **Item Styles** page: rules that recolour item names and add a short tag
(for example `[BP]` on blueprints), on ground labels and in tooltips, so valuable drops stand out; a rule can also
hide a label. The first rule that matches an item wins; **Load Preset** gives a ready-made colour scheme. The rules
are global (all characters) and live in `Settings/itemstyles.txt` in the port's folder, one rule per line, which
you can also edit by hand (a bad line is skipped; no file means the stock look; saving
from the window keeps your `#` comment lines, moved to the top, and turns a skipped line into a `# skipped:` comment):
```
# conditions: rarity= type= set= mi= doublerare= ascended= level=MIN-MAX name="..."
# style: color=#RRGGBB prefix="..." | suffix="..." hide
type=blueprint color=#3fc8ff prefix="[BP]"
rarity=epic,legendary set=yes color=#33ff99 suffix="[Set]"
rarity=common type=weapon,armor level=-40 hide
name="aether" color=#00ffff
```
Types: `weapon offhand armor accessory component relic blueprint augment consumable material quest lore other`;
rarities: `common magic rare epic legendary`. The word `any` alone is a rule that matches everything and changes
nothing. A hide rule only hides more than the loot filter's checkboxes, and
holding "Show Items (No Filter)" still shows everything.

### Building it yourself
The workspace needs nightly Rust (the root `Cargo.toml` enables `panic-immediate-abort`), and targets
`x86-64-v3` (AVX2). Release builds also use `-Zbuild-std`; the exact command is in
[`release.yml`](.github/workflows/release.yml), the profiles in [`.cargo/config.toml`](.cargo/config.toml).
1. Install Rust with [rustup](https://rustup.rs) and the nightly toolchain with `rust-src`
   (`rustup toolchain install nightly --component rust-src`, then `rustup default nightly`).
   - Windows: rustup asks for the Visual Studio C++ Build Tools; install them when it does.
   - Linux: a C compiler and linker (e.g. `build-essential`, or `base-devel` on Arch); the Lua sources are
     compiled by the build. No development packages are needed: the window, audio and Vulkan libraries are
     opened at runtime. The release workflow also uses `mold`.
   - The shaders are Slang: install `slangc` 2026.18 or newer ([releases](https://github.com/shader-slang/slang/releases))
     and put it on `PATH`, or set `SLANGC` to its path (see `local.env.example`).
2. Build and run:
   ```sh
   git clone --recurse-submodules https://github.com/voltageshuffle/grimdawn-rs
   cd grimdawn-rs
   cargo run -p grimdawn --release -- --game-dir "/path/to/Grim Dawn"
   ```
   The finished program is `target/release/grimdawn` (`grimdawn.exe` on Windows); copy it like a release
   download above.

## Development
```sh
cp local.env.example local.env   # set GD_ROOT to your Grim Dawn install
scripts/with-env cargo dev       # build and run with the `dev` feature (hooks); `cargo dev-build` only builds
```

Tests: `scripts/with-env cargo test --workspace` (`GD_SKIP_DATA_TESTS=1` skips the tests that read the install).
`dev` builds add `GD_*` scripting hooks, the headless `TestGame` harness drives gameplay tests, and `gd-tools` inspects game data and mods.

- [`AGENTS.md`](AGENTS.md): contributor rules, layering, crate contents
- [`docs/architecture.md`](docs/architecture.md): state flow, gating, session lifecycle, UI conventions
- [`docs/running.md`](docs/running.md): running the game, mods, test hooks, tests, releases
- [`docs/reverse-engineering.md`](docs/reverse-engineering.md): decompiling the original game
- [`docs/updating.md`](docs/updating.md): porting to a new game version
- [`docs/known-differences.md`](docs/known-differences.md): known differences from the original game

## AI notice
This port is developed primarily by AI coding agents (large language models) under human direction: the
code, documentation and commit messages are AI-written, reviewed and tested against the original game's
data and decompilation rather than taken from model memory. The human maintainer sets the goals, reviews
the work and owns the repository.

## Legal
This is a fan project. It is not affiliated with Crate Entertainment. Grim Dawn and its assets belong to
their owners.

The code is licensed under the [MIT License](LICENSE). That covers this repository only, not Grim Dawn's
data, which you need from your own copy of the game.
