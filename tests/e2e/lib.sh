#!/usr/bin/env bash
# Shared helpers for end-to-end tests in a headless sway.

e2e_root=${E2E_DIR:-$(readlink -f "$(dirname "${BASH_SOURCE[0]}")/../..")/target/e2e}

e2e_start_sway() {
    mkdir -p "$e2e_root"
    printf 'output HEADLESS-1 resolution 1280x800\n' > "$e2e_root/sway.conf"
    local before
    before=$(ls "$XDG_RUNTIME_DIR" | grep -x 'wayland-[0-9]*')
    env -u SWAYSOCK -u WAYLAND_DISPLAY -u DISPLAY \
        WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
        setsid sway -c "$e2e_root/sway.conf" > "$e2e_root/sway.log" 2>&1 < /dev/null &
    sway_pid=$!
    local i
    for i in $(seq 50); do
        sway_sock=$XDG_RUNTIME_DIR/sway-ipc.$UID.$sway_pid.sock
        [ -S "$sway_sock" ] && break
        sleep 0.1
    done
    sleep 0.5
    display=$(comm -13 <(echo "$before") <(ls "$XDG_RUNTIME_DIR" | grep -x 'wayland-[0-9]*'))
    [ -n "$display" ] || { echo "sway did not start" >&2; return 1; }
}

e2e_stop_sway() {
    kill "$sway_pid" 2> /dev/null
    wait "$sway_pid" 2> /dev/null
}

# Writes N small PNGs into $e2e_root/imgs.
e2e_make_images() {
    local n=$1
    mkdir -p "$e2e_root/imgs"
    local i
    for i in $(seq -w 1 "$n"); do
        [ -f "$e2e_root/imgs/img$i.png" ] && continue
        magick -size 64x64 xc:"hsl($((10#$i % 360)),80%,50%)" "$e2e_root/imgs/img$i.png"
    done
}

# Launches a viewer on the image directory with a config that binds j to next.
e2e_launch() {
    local bin=$1
    printf '[options]\nsuppress_default_binds = true\n[binds]\nj = next\nq = quit\n' > "$e2e_root/config"
    (cd "$e2e_root/imgs" && exec env -u DISPLAY WAYLAND_DISPLAY="$display" imvr_config="$e2e_root/config" \
        "$bin" . > "$e2e_root/viewer.log" 2>&1) &
    viewer_pid=$!
    local i
    for i in $(seq 50); do
        [ -n "$(e2e_index)" ] && return 0
        sleep 0.1
    done
    echo "viewer window did not appear" >&2
    return 1
}

# Prints the 1-based image index from the viewer's window title, as in "[3/300]".
e2e_index() {
    swaymsg -s "$sway_sock" -t get_tree \
        | jq -r ".. | objects | select(.pid? == $viewer_pid) | .name" \
        | grep -o '\[[0-9]*/' | tr -d '[/'
}

e2e_kill_viewer() {
    kill "$viewer_pid" 2> /dev/null
    wait "$viewer_pid" 2> /dev/null
}

# Passes if the index stays put for two seconds with no input.
e2e_expect_stable() {
    local name=$1 a b
    sleep 1
    a=$(e2e_index)
    sleep 2
    b=$(e2e_index)
    if [ -n "$a" ] && [ "$a" = "$b" ]; then
        echo "PASS $name: index stays at $a"
    else
        echo "FAIL $name: index ran from $a to $b with no input"
        failures=$((failures + 1))
    fi
}
