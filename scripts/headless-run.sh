#!/usr/bin/env bash
# Run a command (default: cargo dev) in a private headless sway, so the game keeps getting frames.
# GD_HEADLESS_ID=<name>: separate session. `--stop` / GD_HEADLESS_STOP=1: end it.
# Sessions are reused while the owner ($PPID, pid+starttime) lives, reaped once it dies.
set -euo pipefail
id=${GD_HEADLESS_ID:+-$GD_HEADLESS_ID}
files() { echo "/tmp/gd-headless$1-pid /tmp/gd-headless$1-display /tmp/gd-headless$1-owner /tmp/gd-sway-headless$1.conf /tmp/gd-sway-headless$1.log"; }
read -r pidfile state ownerfile conf log <<< "$(files "$id")"
run=${XDG_RUNTIME_DIR:?}
sockets() { (cd "$run" && for s in wayland-[0-9]*; do [ -S "$s" ] && stat -c '%n:%i' "$s"; done) | sort || true; }
starttime() { local s; { s=$(< "/proc/$1/stat"); } 2>/dev/null || return 1; s=${s##*) }; set -- $s; echo "${20}"; }
sway_pid() {
  local p; p=$(cat "$1" 2>/dev/null) && [ -n "$p" ] || return 1
  [[ $(tr '\0' ' ' < "/proc/$p/cmdline" 2>/dev/null) == "sway "* ]] && echo "$p"
}
gone() { [ ! -d "/proc/$1" ] || grep -q '^State:\s*Z' "/proc/$1/status" 2>/dev/null; }
stop_session() {
  local p
  if p=$(sway_pid "/tmp/gd-headless$1-pid"); then
    kill "$p" 2>/dev/null || true
    for _ in {1..30}; do gone "$p" && break; sleep 0.1; done
    gone "$p" || kill -9 "$p" 2>/dev/null || true
  fi
  rm -f $(files "$1")
}
if [ "${1:-}" = --stop ] || [ "${GD_HEADLESS_STOP:-}" = 1 ]; then stop_session "$id"; exit 0; fi
for pf in /tmp/gd-headless*-pid; do
  [ -f "$pf" ] || continue
  sfx=${pf#/tmp/gd-headless}; sfx=${sfx%-pid}; of=/tmp/gd-headless$sfx-owner
  [ -f "$of" ] || continue
  opid=0 ost=; { read -r opid ost < "$of"; } 2>/dev/null || true
  [ "${opid:-0}" -gt 0 ] 2>/dev/null && [ -n "${ost:-}" ] && [ "$(starttime "$opid" || true)" = "$ost" ] && continue
  stop_session "$sfx"
done
alive() { [ -f "$state" ] && sway_pid "$pidfile" >/dev/null && [ -S "$run/$(< "$state")" ]; }
if ! alive; then
  before=$(sockets)
  printf 'output * mode 1920x1080\ndefault_border none\ndefault_floating_border none\n' > "$conf"
  WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER_ALLOW_SOFTWARE=1 WAYLAND_DISPLAY= \
    setsid sway --unsupported-gpu -c "$conf" > "$log" 2>&1 &
  echo $! > "$pidfile"
  for _ in {1..50}; do
    new=$(comm -13 <(echo "$before") <(sockets) | head -1 || true)
    [ -n "$new" ] && { echo "${new%%:*}" > "$state"; break; }
    sleep 0.2
  done
  alive || { echo "headless sway did not start (see $log)" >&2; exit 1; }
fi
[ -f "$ownerfile" ] || echo "$PPID $(starttime "$PPID")" > "$ownerfile"
export WAYLAND_DISPLAY=$(< "$state")
# A headless window gets no frame callbacks, so vsync would stall it: run with an options file that turns it off
# (the video options apply to `GD_SHOT` runs like any other). An explicit GD_OPTIONS wins.
if [ -z "${GD_OPTIONS:-}" ]; then
  GD_OPTIONS=/tmp/gd-headless$id-options.txt
  echo 'syncToRefresh             = false' > "$GD_OPTIONS"
  export GD_OPTIONS
fi
[ "$#" -gt 0 ] || set -- cargo dev
exec "$@"
