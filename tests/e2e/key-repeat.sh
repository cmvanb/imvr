#!/usr/bin/env bash
# Key repeat scenarios: a tap while lagging, focus loss while a key is held,
# and a normal hold, checked in a headless sway.
# Usage: tests/e2e/key-repeat.sh <viewer binary>
# Exits nonzero if any scenario fails.
set -u
here=$(dirname "$(readlink -f "$0")")
source "$here/lib.sh"
bin=$(readlink -f "$(command -v "$1")")
failures=0

e2e_start_sway || exit 2
trap e2e_stop_sway EXIT
e2e_make_images 300

# A frozen client receives press and release in one batch, as when a
# fullscreen redraw or a slow decode makes the viewer lag.
e2e_launch "$bin" || exit 2
WAYLAND_DISPLAY=$display wtype -s 1000 j -s 1000 j &
sleep 1.6
kill -STOP "$viewer_pid"
sleep 0.8
kill -CONT "$viewer_pid"
wait $!
e2e_expect_stable "tap while lagging"
e2e_kill_viewer

# The key is held while focus moves to another window, so the release
# goes elsewhere.
e2e_launch "$bin" || exit 2
WAYLAND_DISPLAY=$display wtype -s 300 -P j -s 4000 &
typist=$!
sleep 1.5
(cd "$e2e_root/imgs" && exec env -u DISPLAY WAYLAND_DISPLAY="$display" imvr_config="$e2e_root/config" \
    "$bin" img001.png > /dev/null 2>&1) &
other=$!
sleep 1
e2e_expect_stable "focus leaves while key is held"
kill "$other" "$typist" 2> /dev/null
e2e_kill_viewer

# Holding a key still repeats, and the repeat stops at release.
e2e_launch "$bin" || exit 2
start=$(e2e_index)
WAYLAND_DISPLAY=$display wtype -s 300 -P j -s 1500 -p j
held=$(e2e_index)
if [ "$((held - start))" -ge 10 ]; then
    echo "PASS hold repeats: index went from $start to $held"
else
    echo "FAIL hold repeats: index went from $start to $held, expected at least 10 steps"
    failures=$((failures + 1))
fi
e2e_expect_stable "release stops repeat"
e2e_kill_viewer

exit "$failures"
