#!/usr/bin/env bash
# Real-game harness launcher (docs/parity.md): Grim Dawn through Proton in one harness prefix, the gdhook winmm proxy
# armed on a TCP port.
#   run_instance.sh <prefix dir (holds pfx/)> <hook port>
# Needs GD_ROOT (the install) and GD_PROTON (the Proton build) from local.env.
set -eu
PREFIX="$1"
PORT="$2"
: "${GD_ROOT:?GD_ROOT is not set (local.env)}"
: "${GD_PROTON:?GD_PROTON is not set (local.env)}"
export STEAM_COMPAT_DATA_PATH="$PREFIX"
export STEAM_COMPAT_CLIENT_INSTALL_PATH="${STEAM_COMPAT_CLIENT_INSTALL_PATH:-$HOME/.steam/steam}"
export SteamAppId=0 SteamGameId=0
export PROTON_LOG=0
export GDHOOK_PORT="$PORT"
export WINEDLLOVERRIDES="winmm=n,b${WINEDLLOVERRIDES:+;$WINEDLLOVERRIDES}"
cd "$GD_ROOT"
exec "$GD_PROTON/proton" run "$GD_ROOT/Grim Dawn.exe"
