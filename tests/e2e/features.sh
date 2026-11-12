#!/usr/bin/env bash
# Viewer features, checked in a headless sway through IPC, the window
# tree, screenshots, and stdout.
# Usage: tests/e2e/features.sh <viewer binary> [<msg binary>]
# Exits with the number of failed checks.
set -u
here=$(dirname "$(readlink -f "$0")")
source "$here/lib.sh"
bin=$(readlink -f "$(command -v "$1")")
msg=$(readlink -f "$(command -v "${2:-$(dirname "$bin")/imvr-msg}")")
failures=0
work=$e2e_root/features
rm -rf "$work"
mkdir -p "$work/imgs" "$work/split" "$work/anim" "$work/formats" "$work/svg"

colors=(red lime blue white yellow)
for i in "${!colors[@]}"; do
    magick -size 64x64 "xc:${colors[$i]}" "$work/imgs/a$((i + 1)).png"
done
magick -size 32x64 xc:red -size 32x64 xc:blue +append "$work/split/split.png"
magick -delay 50 -size 64x64 xc:red xc:blue -loop 0 "$work/anim/anim.gif"
for format in heic avif tga; do
    magick -size 64x64 xc:blue "$work/formats/b.$format"
done
printf '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="2" height="4" fill="red"/><rect x="2" width="2" height="4" fill="blue"/></svg>' > "$work/svg/split.svg"
printf '[options]\n' > "$work/config"

e2e_start_sway || exit 2
trap 'kill "${viewer_pid:-}" 2> /dev/null; e2e_stop_sway' EXIT

launch() {
    local dir=$1
    shift
    (cd "$dir" && exec env -u DISPLAY WAYLAND_DISPLAY="$display" imvr_config="$work/config" \
        "$bin" "$@" > "$work/stdout" 2> "$work/stderr") &
    viewer_pid=$!
    local i
    for i in $(seq 50); do
        [ -n "$(title)" ] && [ -S "$XDG_RUNTIME_DIR/imvr-$viewer_pid.sock" ] && return 0
        sleep 0.1
    done
    echo "FAIL launch $*: no window"
    failures=$((failures + 1))
    return 1
}

stop() {
    kill "$viewer_pid" 2> /dev/null
    wait "$viewer_pid" 2> /dev/null
}

title() {
    swaymsg -s "$sway_sock" -t get_tree \
        | jq -r ".. | objects | select(.pid? == $viewer_pid) | .name"
}

send() {
    "$msg" "$viewer_pid" "$@"
    sleep 0.3
}

check() {
    local name=$1 actual=$2 expected=$3
    if [[ $actual =~ $expected ]]; then
        echo "PASS $name"
    else
        echo "FAIL $name: got '$actual', expected /$expected/"
        failures=$((failures + 1))
    fi
}

# Prints "r g b" of one screen pixel.
pixel() {
    WAYLAND_DISPLAY=$display grim -g "$1,$2 1x1" -t ppm - | tail -c 3 | od -An -tu1 | xargs
}

fullscreen_mode() {
    swaymsg -s "$sway_sock" -t get_tree \
        | jq -r ".. | objects | select(.pid? == $viewer_pid) | .fullscreen_mode"
}

launch "$work/imgs" .
check "opens a directory sorted, fitted" "$(title)" '^imvr - \[1/5\] \[64x64\] \[[0-9]+%\] .*/a1\.png \[scale to fit\]$'
send next 2
check "next with count" "$(title)" '\[3/5\]'
send goto -1
check "goto -1 selects last" "$(title)" '\[5/5\]'
send next
check "next wraps to first" "$(title)" '\[1/5\]'
send p
check "built-in alias p is prev" "$(title)" '\[5/5\]'
send scaling none
check "scaling none shows actual size" "$(title)" '\[100%\] .* \[actual size\]$'
send zoom 10
check "zoom 10 is 1.04^10" "$(title)" '\[148%\]'
send zoom actual
check "zoom actual" "$(title)" '\[100%\]'
send close
check "close after prev selects the previous image" "$(title)" '\[4/4\]'
send open a5.png
check "open adds a path" "$(title)" '\[4/5\]'
send goto 1
send fullscreen
check "fullscreen command" "$(fullscreen_mode)" '^1$'
send scaling full
check "fitted image fills the screen center" "$(pixel 640 400)" '^255 0 0$'
send background 00ff00
send scaling none
check "background color around image" "$(pixel 10 10)" '^0 255 0$'
send overlay
check "overlay darkens the top edge" "$(pixel 2 2)" '^0 [5-6][0-9] 0$'
send overlay
send exec 'echo "$imvr_current_index $imvr_file_count $imvr_scaling_mode" > '"$work/exec.txt"
sleep 0.3
check "exec gets imvr variables" "$(cat "$work/exec.txt" 2> /dev/null)" '^1 [45] actual size$'
send bind x next
WAYLAND_DISPLAY=$display wtype -s 300 x
sleep 0.3
check "bind command adds a key bind" "$(title)" '\[2/'
WAYLAND_DISPLAY=$display wtype -s 300 ':' -s 100 'goto 1' -k Return
sleep 0.3
check "console runs a typed command" "$(title)" '\[1/'
send quit
sleep 0.5
check "quit exits" "$(kill -0 "$viewer_pid" 2>&1)" 'No such process'

launch "$work/imgs" -n 3 -s none .
check "-n starts at index" "$(title)" '\[3/5\] .* \[actual size\]$'
stop

launch "$work/imgs" -f -n 1 .
sleep 0.5
check "-n 1 loads the first image" "$(pixel 640 400)" '^255 0 0$'
stop

launch "$work/imgs" .
sock=$XDG_RUNTIME_DIR/imvr-$viewer_pid.sock
kill -TERM "$viewer_pid"
wait "$viewer_pid" 2> /dev/null
check "SIGTERM removes the IPC socket" "$([ -e "$sock" ] && echo left || echo removed)" '^removed$'

launch "$work/imgs" -x .
send goto -1
send next
sleep 0.5
check "-x quits after the last image" "$(kill -0 "$viewer_pid" 2>&1)" 'No such process'

launch "$work/imgs" -l a1.png a2.png
send close
send quit
wait "$viewer_pid" 2> /dev/null
check "-l lists open files at exit" "$(cat "$work/stdout")" '^/.*/a2\.png$'

launch "$work/imgs" -t 1 .
sleep 2.6
check "-t runs a slideshow" "$(title)" '\[3/5\]'
send toggle_playing
sleep 1.5
check "toggle_playing pauses the slideshow" "$(title)" '\[3/5\]'
stop

printf '%s\n' a2.png a4.png | (cd "$work/imgs" \
    && exec env -u DISPLAY WAYLAND_DISPLAY="$display" imvr_config="$work/config" "$bin" > /dev/null 2>&1) &
viewer_pid=$!
sleep 1.5
check "paths from stdin" "$(title)" '\[1/2\] .*/a2\.png'
stop

(cd "$work/imgs" && exec env -u DISPLAY WAYLAND_DISPLAY="$display" imvr_config="$work/config" \
    "$bin" -f - < a3.png > /dev/null 2>&1) &
viewer_pid=$!
sleep 1.5
check "image data from stdin" "$(title)" '\[1/1\] \[64x64\] .* - \['
check "stdin image is drawn" "$(pixel 640 400)" '^0 0 255$'
stop

launch "$work/split" -f split.png
check "split image left half" "$(pixel 300 400)" '^255 0 0$'
send flip horizontal
check "flip horizontal mirrors" "$(pixel 300 400)" '^0 0 255$'
send rotate by 180
check "rotate by 180 turns back" "$(pixel 300 400)" '^255 0 0$'
magick -size 64x64 xc:lime "$work/split/split.png"
sleep 2
check "changed file reloads" "$(pixel 640 400)" '^0 255 0$'
stop

for format in heic avif tga; do
    launch "$work/formats" -f "b.$format"
    check "$format image is drawn" "$(pixel 640 400)" '^[0-9] [0-9]{1,2} 2[3-5][0-9]$'
    stop
done

# Counts pixels in a 120 pixel strip across the middle row that are neither
# pure red nor pure blue.
blended() {
    WAYLAND_DISPLAY=$display grim -g "580,400 120x1" -t ppm - | tail -c 360 | od -An -v -tu1 -w3 \
        | awk '!(($1 == 255 && $2 == 0 && $3 == 0) || ($1 == 0 && $2 == 0 && $3 == 255))' | wc -l
}

launch "$work/svg" -f split.svg
check "enlarged SVG edge stays sharp" "$(blended)" '^[0-2]$'
send zoom 30
check "zoomed SVG edge stays sharp" "$(blended)" '^[0-2]$'
stop

launch "$work/anim" -f anim.gif
seen=""
for _ in $(seq 8); do
    seen="$seen $(pixel 640 400)"
    sleep 0.15
done
check "animated gif plays" "$seen" '255 0 0.*0 0 255|0 0 255.*255 0 0'
send toggle_playing
a=$(pixel 640 400)
sleep 1.2
check "toggle_playing pauses animation" "$(pixel 640 400)" "^$a\$"
if [ "$a" = "255 0 0" ]; then other="0 0 255"; else other="255 0 0"; fi
send next_frame
check "next_frame steps a paused animation" "$(pixel 640 400)" "^$other\$"
stop

exit "$failures"
