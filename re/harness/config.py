"""Paths and machine settings of the real-game harness (docs/parity.md). Machine values come from `local.env`."""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
# Scratch for everything the harness writes (gitignored `parity/` by default): exported tables (db/), the spec,
# the generated saves with our sheets (out/), the real-game readings (real/), logs.
WORK = os.environ.get('GD_PARITY_DIR') or os.path.join(REPO, 'parity')
DB = os.path.join(WORK, 'db')
SPEC = os.path.join(WORK, 'spec.txt')
OUT = os.path.join(WORK, 'out')
REAL = os.path.join(WORK, 'real')
LOGS = os.path.join(WORK, 'logs')


def env(name):
    v = os.environ.get(name)
    if not v:
        raise SystemExit(f'{name} is not set (local.env, docs/parity.md)')
    return v


def game_dir():
    """The Grim Dawn install the harness launches (the folder holding `Grim Dawn.exe`)."""
    return env('GD_ROOT')


def proton_dir():
    """The Proton build that runs the game (the folder holding `proton`)."""
    return env('GD_PROTON')


def base_prefix():
    """The game's Proton prefix (the folder holding `pfx/`). The harness only copies it: instance `i` runs in
    `<prefix>-h<i>`, so the player's own saves and settings are never touched."""
    return env('GD_WINE_PREFIX')


USER_WS = int(os.environ.get('GD_HARNESS_USER_WS', '1'))  # Hyprland workspace the focus returns to
GAME_WS = int(os.environ.get('GD_HARNESS_GAME_WS', '9'))  # Hyprland workspace the game windows live on
