#!/bin/sh
# Safe UI smoke: isolated display/profile, no game in the game folder, no network or game/mod launches needed.
set -eu
bin=${1:-./target/debug/zenless-launcher}
test -x "$bin"
for tool in Xvfb xvfb-run xdotool dbus-run-session timeout; do command -v "$tool" >/dev/null; done
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT HUP INT TERM
mkdir -p "$tmp/config/zenless-launcher" "$tmp/cache" "$tmp/runtime" "$tmp/other"
# Home offers to install the game into an empty folder, and to check any other.
touch "$tmp/other/file"
chmod 700 "$tmp/runtime"
printf '{"game_dir":"%s/other","launcher":{"auto_update":false}}\n' "$tmp" > "$tmp/config/zenless-launcher/settings.json"
# The dead proxy stops the splash art update from reaching the network.
env -u WAYLAND_DISPLAY https_proxy=http://127.0.0.1:9 HOME="$tmp" XDG_CONFIG_HOME="$tmp/config" XDG_CACHE_HOME="$tmp/cache" XDG_RUNTIME_DIR="$tmp/runtime" \
    xvfb-run -a -s "-screen 0 1000x800x24" dbus-run-session -- sh -eu -c '
    "$1" >"$2/run.log" 2>&1 &
    app=$!
    trap "kill $app 2>/dev/null || true" EXIT
    if ! win=$(timeout 35 xdotool search --onlyvisible --sync --name "^Zenless launcher$" | head -1) || [ -z "$win" ]; then
        cat "$2/run.log" >&2; exit 1
    fi
    xdotool windowfocus "$win"
    # Optional screenshot of the test-only window. Never capture a real desktop.
    if [ -n "${ZENLESS_SMOKE_PREVIEW:-}" ] && command -v magick >/dev/null; then
        sleep 1
        magick import -window "$win" "$ZENLESS_SMOKE_PREVIEW"
    fi
    # The first keyboard-focusable control is Check files; a folder without the game fails before network access.
    xdotool key Tab Return
    ocr_lang=
    if command -v tesseract >/dev/null; then
        for lang in eng afr; do
            if tesseract --list-langs 2>/dev/null | grep -qx "$lang"; then ocr_lang=$lang; break; fi
        done
    fi
    if command -v magick >/dev/null && [ -n "$ocr_lang" ]; then
        i=0
        while [ "$i" -lt 12 ]; do
            sleep 1
            magick import -window "$win" "$2/check.png"
            tesseract "$2/check.png" stdout -l "$ocr_lang" 2>/dev/null > "$2/check.txt"
            if grep -qi "Check[[:space:]]*failed" "$2/check.txt"; then
               printf "%s\n" "PASS: rendered launcher and showed the expected local check error."
               exit 0
            fi
            i=$((i+1))
        done
        cat "$2/check.txt" >&2; cat "$2/run.log" >&2; exit 1
    fi
    printf "%s\n" "PASS: launcher opened on an isolated X11 display (OCR check skipped)."
' sh "$bin" "$tmp"
