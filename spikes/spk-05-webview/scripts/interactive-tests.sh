#!/usr/bin/env bash
# Key capture and drag-and-drop checks with real (XTEST) input through xdotool.
# Run it through in-kwin.sh; it uses the X11 backend because xdotool cannot drive Wayland.
# SPK05_NATIVE_DND=1 keeps Tauri's native drag-drop handler on, SPK05_DRAG=pointer drags songs
# with pointer events instead of HTML5 drag and drop. File-manager drops come from
# file-drag-source.py. Writes the page event log to
# ../results/linux-x11-interactive-<variant>.jsonl.
set -uo pipefail

spike_dir="$(cd "$(dirname "$0")/.." && pwd)"
binary="$spike_dir/src-tauri/target/release/spk05-webview"
variant="native-dnd-${SPK05_NATIVE_DND:-0}"
[ "${SPK05_DRAG:-html5}" = pointer ] && variant="$variant-pointer"
event_log="$spike_dir/results/linux-x11-interactive-$variant.jsonl"
control="$(mktemp)"
: >"$event_log"

# Control lines are picked up every 50 ms, so give the page time to act before typing.
send() {
	printf '%s %s\n' "$1" "$2" >>"$control"
	sleep 0.5
}
wait_for() {
	for _ in $(seq 1 100); do
		grep -q "$1" "$event_log" && return 0
		sleep 0.1
	done
	echo "timed out waiting for $1"
	return 1
}
note() {
	printf '{"t":0,"window":"script","event":{"type":"step","step":"%s"}}\n' "$1" >>"$event_log"
	sleep 0.3
}
press() {
	for key in "$@"; do
		xdotool key --delay 80 "$key"
		sleep 0.15
	done
	sleep 0.3
}
drag() {
	local from_x=$1 from_y=$2 to_x=$3 to_y=$4
	xdotool mousemove "$from_x" "$from_y"
	sleep 0.2
	xdotool mousedown 1
	sleep 0.2
	for step in $(seq 1 20); do
		xdotool mousemove $((from_x + (to_x - from_x) * step / 20)) $((from_y + (to_y - from_y) * step / 20))
		sleep 0.05
	done
	sleep 0.3
	xdotool mouseup 1
	sleep 1
}

GDK_BACKEND=x11 SPK05_EVENT_LOG="$event_log" SPK05_CONTROL="$control" "$binary" >/dev/null 2>&1 &
app_pid=$!
wait_for '"page":"main"'
send main '{"action":"popout","index":1}'
wait_for '"page":"popout"'
main_window=$(xdotool search --sync --name '^SPK-05 main$' | head -1)
popout_window=$(xdotool search --sync --name '^SPK-05 module-1$' | head -1)

key_round() {
	local window_label=$1 window_id=$2 field=$3 button=$4 policy=$5
	xdotool windowactivate --sync "$window_id"
	sleep 0.5
	send "$window_label" "{\"action\":\"policy\",\"value\":\"$policy\"}"
	note "$window_label $policy body"
	send "$window_label" '{"action":"blur"}'
	press space F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12 ctrl+r ctrl+f ctrl+p
	note "$window_label $policy text field"
	send "$window_label" "{\"action\":\"clear\",\"selector\":\"$field\"}"
	send "$window_label" "{\"action\":\"focus\",\"selector\":\"$field\"}"
	press a space b F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12
	send "$window_label" "{\"action\":\"read\",\"selector\":\"$field\"}"
	if [ -n "$button" ]; then
		note "$window_label $policy button"
		send "$window_label" "{\"action\":\"focus\",\"selector\":\"$button\"}"
		press space
	fi
	note "$window_label $policy tab escape"
	send "$window_label" '{"action":"blur"}'
	press Tab Escape
}

key_round main "$main_window" '#text-field' '#play-button' observe
key_round main "$main_window" '#text-field' '#play-button' capture
key_round module-1 "$popout_window" '#popout-text' '' capture

xdotool windowactivate --sync "$main_window"
sleep 0.5
eval "$(xdotool getwindowgeometry --shell "$main_window")"
main_x=$X main_y=$Y
eval "$(xdotool getwindowgeometry --shell "$popout_window")"
popout_x=$X popout_y=$Y
note "geometry main $main_x,$main_y popout $popout_x,$popout_y"
send main '{"action":"rects","selectors":["#song-1","#song-2","#queue-main"]}'

note "drag same window"
drag $((main_x + 120)) $((main_y + 24)) $((main_x + 370)) $((main_y + 60))
note "drag main to pop-out"
drag $((main_x + 120)) $((main_y + 54)) $((popout_x + 200)) $((popout_y + 60))

drop_dir="$(mktemp -d /tmp/spk05-drop.XXXXXX)"
mkdir "$drop_dir/album"
: >"$drop_dir/song.flac"
GDK_BACKEND=x11 "$spike_dir/scripts/file-drag-source.py" "$drop_dir/song.flac" "$drop_dir/album" >/dev/null 2>&1 &
source_pid=$!
for _ in $(seq 1 50); do
	source_window=$(xdotool search --name '^SPK-05 file source$' | head -1) && break
	sleep 0.1
done
sleep 0.5
eval "$(xdotool getwindowgeometry --shell "$source_window")"
source_x=$X source_y=$Y
note "file-manager drop: file onto main queue"
drag $((source_x + 120)) $((source_y + 20)) $((main_x + 370)) $((main_y + 60))
note "file-manager drop: folder onto pop-out queue"
drag $((source_x + 120)) $((source_y + 60)) $((popout_x + 200)) $((popout_y + 60))
note "done"

kill "$source_pid" "$app_pid"
wait "$app_pid" 2>/dev/null
rm -rf "$control" "$drop_dir"
