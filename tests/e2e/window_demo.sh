#!/usr/bin/env bash
# Drives examples/window_demo in a headless sway and checks mapping, drawing,
# key events, fullscreen, and keyboard leave. Leaves the user's session alone.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
dir=${WINDOW_E2E_DIR:-$(readlink -f "$(dirname "$0")/../..")/target/e2e/window}
rm -rf "$dir"
mkdir -p "$dir"

cargo build -q --manifest-path "$root/Cargo.toml" --example window_demo
demo="$root/target/debug/examples/window_demo"

pids=()
cleanup() {
    for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
    [[ -n ${sway_pid:-} ]] && kill "$sway_pid" 2>/dev/null || true
    wait 2>/dev/null || true
    [[ -n ${KEEP:-} ]] || rm -rf "$dir"
}
trap cleanup EXIT

fail() {
    echo "FAIL: $*"
    exit 1
}

wait_for() {
    local what=$1
    shift
    for _ in $(seq 100); do
        if "$@"; then return 0; fi
        sleep 0.1
    done
    fail "timed out waiting for $what"
}

printf 'output HEADLESS-1 resolution 1280x800 scale %s\n' "${SCALE:-1}" >"$dir/sway.conf"
before=$(ls "$XDG_RUNTIME_DIR" | grep -x 'wayland-[0-9]*' || true)
env -u SWAYSOCK -u WAYLAND_DISPLAY -u DISPLAY WLR_BACKENDS=headless \
    WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
    setsid sway -c "$dir/sway.conf" >"$dir/sway.log" 2>&1 </dev/null &
sway_pid=$!

new_socket() {
    socket=$(comm -13 <(echo "$before") <(ls "$XDG_RUNTIME_DIR" | grep -x 'wayland-[0-9]*' || true) | head -n1)
    ipc="$XDG_RUNTIME_DIR/sway-ipc.$UID.$sway_pid.sock"
    [[ -n $socket && -S $ipc ]]
}
wait_for "sway sockets" new_socket
echo "sway pid $sway_pid, display $socket, ipc $ipc"

export WAYLAND_DISPLAY=$socket
unset DISPLAY
tree() { swaymsg -s "$ipc" -t get_tree; }
views() { tree | jq -c '[.. | objects | select(.app_id? == "imvr")]'; }

"$demo" >"$dir/first.log" 2>&1 &
pids+=($!)
wait_for "first window" bash -c "[[ \$(swaymsg -s '$ipc' -t get_tree | jq '[.. | objects | select(.app_id? == \"imvr\")] | length') == 1 ]]"
echo "mapped: $(views | jq -c '.[0] | {app_id, name, focused, fullscreen_mode, rect}')"

wait_for "first frame" grep -q '^Redraw\|Resized' "$dir/first.log"
sleep 0.3
center=$(views | jq -r '.[0].rect | "\(.x + (.width / 2 | floor)),\(.y + (.height / 2 | floor))"')
grim -g "$center 1x1" -t ppm "$dir/pixel.ppm"
pixel=$(tail -c 3 "$dir/pixel.ppm" | od -An -tu1 | xargs)
echo "pixel at window center $center, RGB: $pixel"
[[ $pixel == "255 0 0" ]] || fail "expected red center pixel"

fullscreen_mode() { views | jq '.[0].fullscreen_mode'; }

wtype -s 300 a -s 100 -M ctrl x -m ctrl -s 100 -M shift -k Left -m shift \
    -s 100 -k Return -s 300 f -s 1500 f -s 30000 &
wtype_pid=$!
pids+=("$wtype_pid")
wait_for "fullscreen on" bash -c "[[ \$(swaymsg -s '$ipc' -t get_tree | jq '[.. | objects | select(.app_id? == \"imvr\")][0].fullscreen_mode') == 1 ]]"
echo "fullscreen on: fullscreen_mode=$(fullscreen_mode) rect=$(views | jq -c '.[0].rect')"
wait_for "fullscreen off" bash -c "[[ \$(swaymsg -s '$ipc' -t get_tree | jq '[.. | objects | select(.app_id? == \"imvr\")][0].fullscreen_mode') == 0 ]]"
echo "fullscreen off: fullscreen_mode=$(fullscreen_mode) rect=$(views | jq -c '.[0].rect')"

"$demo" >"$dir/second.log" 2>&1 &
pids+=($!)
wait_for "second window" bash -c "[[ \$(swaymsg -s '$ipc' -t get_tree | jq '[.. | objects | select(.app_id? == \"imvr\")] | length') == 2 ]]"
wait_for "keyboard leave" grep -q '^KeyboardLeft' "$dir/first.log"
echo "after second window, focused per window: $(views | jq -c '[.[] | {id, focused}]')"
first_id=$(views | jq '.[0].id')
swaymsg -s "$ipc" "[con_id=$first_id] focus" >/dev/null
wait_for "keyboard re-enter" bash -c "[[ \$(grep -c '^KeyboardEntered' '$dir/first.log') == 2 ]]"
echo "after refocus, focused per window: $(views | jq -c '[.[] | {id, focused}]')"

echo "--- first window events ---"
cat "$dir/first.log"

grep -q 'KeyPressed(KeyPress { keycode: [0-9]*, keysym: "a", text: "a", modifiers: Modifiers { ctrl: false, alt: false, shift: false }' "$dir/first.log" || fail "a press"
grep -q 'keysym: "x", .*ctrl: true' "$dir/first.log" || fail "ctrl+x press"
grep -q 'keysym: "Left", .*shift: true' "$dir/first.log" || fail "shift+Left press"
grep -q 'keysym: "Return"' "$dir/first.log" || fail "Return press"
grep -q '^KeyReleased' "$dir/first.log" || fail "key release"
[[ $(grep -c '^KeyboardLeft' "$dir/first.log") == 1 ]] || fail "one keyboard leave"
echo "PASS"
