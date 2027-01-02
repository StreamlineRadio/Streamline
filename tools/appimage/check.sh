#!/usr/bin/env bash
# Runs the checks of the AppImage in bundle/, `desktop` or `sound`, as a new user on a display and a
# D-Bus of their own. For linux-bundle.yml, where the system is a container and the user is root.
set -euo pipefail

root="$(realpath "$(dirname "$0")/../..")"
cd "$root/apps/desktop/e2e"

exec runuser -u dj -- env HOME=/home/dj SCREENSHOTS=/tmp/screenshots \
	APPIMAGE_TO_CHECK="$(echo "$root"/bundle/*.AppImage)" \
	dbus-run-session -- xvfb-run --auto-servernum --server-args="-screen 0 1400x900x24" \
	bash -c "openbox & node --test src/appimage-$1.check.ts"
