#!/usr/bin/env bash
# Runs the automated bench once per Linux backend/workaround combination.
# Run it through in-kwin.sh. Logs go to SPK05_LOG_DIR, results to ../results.
set -uo pipefail

spike_dir="$(cd "$(dirname "$0")/.." && pwd)"
binary="$spike_dir/src-tauri/target/release/spk05-webview"
results_dir="$spike_dir/results"
log_dir="${SPK05_LOG_DIR:-$results_dir}"
echo "nested session: WAYLAND_DISPLAY=$WAYLAND_DISPLAY DISPLAY=$DISPLAY"

run_bench() {
	local label="$1"
	shift
	env "$@" SPK05_LABEL="$label" SPK05_BENCH_OUT="$results_dir/linux-$label.json" \
		timeout 900 "$binary" >"$log_dir/linux-$label.log" 2>&1
	echo "$label: exit $?"
}

for variant in ${SPK05_VARIANTS:-x11-dmabuf x11-no-dmabuf x11-no-compositing wayland-dmabuf wayland-no-dmabuf}; do
	case "$variant" in
	x11-dmabuf) run_bench "$variant" GDK_BACKEND=x11 ;;
	x11-no-dmabuf) run_bench "$variant" GDK_BACKEND=x11 WEBKIT_DISABLE_DMABUF_RENDERER=1 ;;
	x11-no-compositing) run_bench "$variant" GDK_BACKEND=x11 WEBKIT_DISABLE_COMPOSITING_MODE=1 ;;
	wayland-dmabuf) run_bench "$variant" GDK_BACKEND=wayland ;;
	wayland-no-dmabuf) run_bench "$variant" GDK_BACKEND=wayland WEBKIT_DISABLE_DMABUF_RENDERER=1 ;;
	esac
done
