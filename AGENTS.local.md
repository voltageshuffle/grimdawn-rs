# Local notes (untracked)
- A covered or hidden Wayland window gets no frames, so the game stalls behind other windows. For unattended
  runs, use `scripts/headless-run.sh [command]` (own headless sway session; `--stop` ends it,
  `GD_HEADLESS_ID=<name>` for a separate one).
- Untracked `grimdawn` binary and `vk-validation` in the repo root are the user's: leave them.
- Run tests with `source local.env` first (data tests panic without `GD_ROOT`).
