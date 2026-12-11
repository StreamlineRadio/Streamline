#!/usr/bin/env bash
# The interactive-tests.sh checks on native Wayland: input comes from spk05-wl-input (KWin fake
# input), windows are placed by a KWin script. Run it through in-kwin.sh with
# KWIN_WAYLAND_NO_PERMISSION_CHECKS=1. SPK05_NATIVE_DND and SPK05_DRAG as in
# interactive-tests.sh. Writes the page event log to
# ../results/linux-wayland-interactive-<variant>.jsonl.
set -uo pipefail

# Never on the real desktop: place_windows would load a KWin script into the session's KWin.
[[ "${WAYLAND_DISPLAY:-}" == spk05-* ]] || {
	echo "run this through in-kwin.sh" >&2
	exit 1
}

spike_dir="$(cd "$(dirname "$0")/.." && pwd)"
binary="$spike_dir/src-tauri/target/release/spk05-webview"
input="$spike_dir/src-tauri/target/release/spk05-wl-input"
variant="native-dnd-${SPK05_NATIVE_DND:-0}"
[ "${SPK05_DRAG:-html5}" = pointer ] && variant="$variant-pointer"
event_log="$spike_dir/results/linux-wayland-interactive-$variant.jsonl"
control="$(mktemp)"
drop_dir=""
trap 'rm -rf "$control" "$drop_dir"' EXIT
: >"$event_log"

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
	"$input" keys "$@"
	sleep 0.3
}
drag() {
	"$input" drag "$@"
}

# Borderless, so a window's client area starts at the position given here.
place_windows() {
	local script id
	script="$(mktemp --suffix=.js)"
	cat >"$script" <<-'EOF'
		const places = {
			'SPK-05 main': [0, 0],
			'SPK-05 module-1': [920, 40],
			'SPK-05 file source': [1100, 600]
		};
		for (const window of workspace.windowList()) {
			const place = places[window.caption];
			if (!place) continue;
			window.noBorder = true;
			const { width, height } = window.frameGeometry;
			window.frameGeometry = { x: place[0], y: place[1], width, height };
		}
	EOF
	id=$(qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$script" spk05-place)
	qdbus6 org.kde.KWin "/Scripting/Script$id" org.kde.kwin.Script.run
	sleep 0.5
	qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript spk05-place >/dev/null
	rm "$script"
}
activate() {
	drag "$1" "$2" "$1" "$2"
}

GDK_BACKEND=wayland SPK05_EVENT_LOG="$event_log" SPK05_CONTROL="$control" "$binary" >/dev/null 2>&1 &
app_pid=$!
wait_for '"page":"main"'
send main '{"action":"popout","index":1}'
wait_for '"page":"popout"'
sleep 0.5
place_windows
main_x=0 main_y=0 popout_x=920 popout_y=40

# Evdev key codes: Space 57, F1-F10 59-68, F11 87, F12 88, Ctrl 29, R 19, F 33, P 25, A 30,
# B 48, Tab 15, Escape 1.
function_keys=(59 60 61 62 63 64 65 66 67 68 87 88)
key_round() {
	local window_label=$1 click_x=$2 click_y=$3 field=$4 button=$5 policy=$6
	activate "$click_x" "$click_y"
	send "$window_label" "{\"action\":\"policy\",\"value\":\"$policy\"}"
	note "$window_label $policy body"
	send "$window_label" '{"action":"blur"}'
	press 57 "${function_keys[@]}" 29+19 29+33 29+25
	note "$window_label $policy text field"
	send "$window_label" "{\"action\":\"clear\",\"selector\":\"$field\"}"
	send "$window_label" "{\"action\":\"focus\",\"selector\":\"$field\"}"
	press 30 57 48 "${function_keys[@]}"
	send "$window_label" "{\"action\":\"read\",\"selector\":\"$field\"}"
	if [ -n "$button" ]; then
		note "$window_label $policy button"
		send "$window_label" "{\"action\":\"focus\",\"selector\":\"$button\"}"
		press 57
	fi
	note "$window_label $policy tab escape"
	send "$window_label" '{"action":"blur"}'
	press 15 1
}

# Clicks on the status text and the pop-out's meter area, which do nothing.
key_round main $((main_x + 560)) $((main_y + 20)) '#text-field' '#play-button' observe
key_round main $((main_x + 560)) $((main_y + 20)) '#text-field' '#play-button' capture
key_round module-1 $((popout_x + 200)) $((popout_y + 250)) '#popout-text' '' capture

send main '{"action":"rects","selectors":["#song-1","#song-2","#queue-main"]}'
note "drag same window"
drag $((main_x + 120)) $((main_y + 24)) $((main_x + 370)) $((main_y + 60))
note "drag main to pop-out"
drag $((main_x + 120)) $((main_y + 54)) $((popout_x + 200)) $((popout_y + 60))

drop_dir="$(mktemp -d /tmp/spk05-drop.XXXXXX)"
mkdir "$drop_dir/album"
: >"$drop_dir/song.flac"
GDK_BACKEND=wayland "$spike_dir/scripts/file-drag-source.py" "$drop_dir/song.flac" "$drop_dir/album" >/dev/null 2>&1 &
source_pid=$!
sleep 1.5
place_windows
source_x=1100 source_y=600
note "file-manager drop: file onto main queue"
drag $((source_x + 120)) $((source_y + 20)) $((main_x + 370)) $((main_y + 60))
note "file-manager drop: folder onto pop-out queue"
drag $((source_x + 120)) $((source_y + 60)) $((popout_x + 200)) $((popout_y + 60))
note "done"

kill "$source_pid" "$app_pid"
wait "$app_pid" 2>/dev/null || true
