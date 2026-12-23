# What the smoke scripts share, sourced by them with $pics their folder and fail() to end them.

# whether process $1 runs: neither gone nor ended and waiting to be reaped
running() {
    state=$(sed 's/.*) //' "/proc/$1/stat" 2>/dev/null | cut -c1)
    [ -n "$state" ] && [ "$state" != Z ]
}
# waits $2 seconds at most for process $1 to end; its exit status goes in $status
ended() {
    for _ in $(seq $(($2 * 10))); do
        if ! running "$1"; then
            status=0
            wait "$1" || status=$?
            return 0
        fi
        sleep 0.1
    done
    return 1
}
# ends the processes given, in turn: TERM, then KILL after a grace longer than the 2 seconds
# the scripts' timeout gives its child
finish() {
    for process; do
        kill -TERM "$process" 2>/dev/null || true
        ended "$process" 4 || { kill -KILL "$process" 2>/dev/null; wait "$process" 2>/dev/null; } || true
    done
}
# runs the command after $1 every tenth of a second until it succeeds, $1 times at most
within() {
    tries=$1
    shift
    for _ in $(seq "$tries"); do
        "$@" && return
        sleep 0.1
    done
    return 1
}
# the status bar shown from the start, which the checks read, as the config's show_bar asks;
# the viewer starts it hidden otherwise
show_bar() {
    mkdir -p "$XDG_CONFIG_HOME/nsxiv-ng"
    echo 'show_bar = true' >"$XDG_CONFIG_HOME/nsxiv-ng/config.toml"
}
# an X server with a screen of $1, on a number it picks, in $DISPLAY and its pid in $xvfb; the
# other arguments are its flags
start_xvfb() {
    geometry=$1
    shift
    Xvfb -displayfd 3 -screen 0 "${geometry}x24" -nolisten tcp "$@" 3>"$pics/display" \
        2>"$pics/xvfb.log" &
    xvfb=$!
    within 100 [ -s "$pics/display" ] || fail "Xvfb did not start: $(cat "$pics/xvfb.log")"
    DISPLAY=:$(cat "$pics/display")
    export DISPLAY
    unset WAYLAND_DISPLAY
    within 100 timeout 10 xdotool getdisplaygeometry >/dev/null 2>&1 ||
        fail "$DISPLAY takes no connection"
}
# the name of a wayland-N socket in XDG_RUNTIME_DIR other than $1, once there is one
next_socket() {
    for _ in $(seq 300); do
        for candidate in "$XDG_RUNTIME_DIR"/wayland-[0-9]; do
            if [ -S "$candidate" ] && [ "$(basename "$candidate")" != "${1:-}" ]; then
                basename "$candidate"
                return
            fi
        done
        sleep 0.1
    done
    fail "no Wayland socket appeared"
}
