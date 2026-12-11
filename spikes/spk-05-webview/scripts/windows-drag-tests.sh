#!/usr/bin/env bash
# Drag-and-drop checks on Windows (WebView2) with real input from spk05-input: songs dragged
# inside the main window and into a pop-out, then a file and a folder dropped from a shell drag
# (the same OLE data object Explorer starts). Runs in Git Bash on the probe workflow.
# SPK05_NATIVE_DND=1 keeps Tauri's native drag-drop handler on, SPK05_DRAG=pointer drags songs
# with pointer events. Writes the page event log to ../results/windows-interactive-<variant>.jsonl.
set -uo pipefail

spike_dir="$(cd "$(dirname "$0")/.." && pwd)"
binary="$spike_dir/src-tauri/target/release/spk05-webview.exe"
input="$spike_dir/src-tauri/target/release/spk05-input.exe"
variant="native-dnd-${SPK05_NATIVE_DND:-0}"
[ "${SPK05_DRAG:-html5}" = pointer ] && variant="$variant-pointer"
event_log="$spike_dir/results/windows-interactive-$variant.jsonl"
control="$(mktemp)"
mkdir -p "$spike_dir/results"
: >"$event_log"

send() {
	printf '%s %s\n' "$1" "$2" >>"$control"
	sleep 0.5
}
wait_for() {
	for _ in $(seq 1 200); do
		grep -q "$1" "$event_log" && return 0
		sleep 0.1
	done
	echo "timed out waiting for $1"
	return 1
}
note() {
	printf '{"t":0,"window":"script","event":{"type":"step","step":"%s"}}\n' "$1" >>"$event_log"
	echo "$1"
	sleep 0.3
}

SPK05_EVENT_LOG="$(cygpath -w "$event_log")" SPK05_CONTROL="$(cygpath -w "$control")" \
	"$binary" >/dev/null 2>&1 &
app_pid=$!
wait_for '"page":"main"'
send main '{"action":"popout","index":1}'
wait_for '"page":"popout"'
sleep 1
# The runner's screen is 1024x768: both windows side by side, the bottom-right corner left free
# for the start of the file drags.
"$input" place 'SPK-05 main' 0 0 540 420
"$input" place 'SPK-05 module-1' 560 0 440 300
sleep 1

note 'drag same window'
"$input" drag 'SPK-05 main' 120 24 'SPK-05 main' 370 60
note 'drag main to pop-out'
"$input" drag 'SPK-05 main' 120 54 'SPK-05 module-1' 200 60

drop_dir="$(mktemp -d)"
mkdir "$drop_dir/album"
: >"$drop_dir/song.flac"
note 'file-manager drop: file onto main queue'
timeout 30 "$input" drop-file 'SPK-05 main' 370 60 "$(cygpath -w "$drop_dir/song.flac")"
note 'file-manager drop: folder onto pop-out queue'
timeout 30 "$input" drop-file 'SPK-05 module-1' 200 60 "$(cygpath -w "$drop_dir/album")"
sleep 1
note 'done'

kill "$app_pid" 2>/dev/null
taskkill //F //IM spk05-webview.exe >/dev/null 2>&1
rm -rf "$control" "$drop_dir"
