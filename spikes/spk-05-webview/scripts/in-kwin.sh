#!/usr/bin/env bash
# Runs a script inside a headless nested KWin (virtual output, rootless Xwayland) on a
# private session bus, so nothing touches the user's display. The inner script gets
# WAYLAND_DISPLAY and DISPLAY from KWin and its SPK05_* settings from the environment.
set -euo pipefail

inner_script="$(realpath "$1")"
socket="spk05-$$"
exec env -u WAYLAND_DISPLAY -u DISPLAY \
	dbus-run-session --config-file="$(dirname "$(realpath "$0")")/session-bus.conf" -- \
	kwin_wayland --virtual --xwayland --no-lockscreen --no-global-shortcuts \
	--socket "$socket" --width 1600 --height 1000 \
	--exit-with-session "$inner_script"
