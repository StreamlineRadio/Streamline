#!/bin/sh
# Prepares a fresh checkout or git worktree for building and testing.
# Downloads packages and installs nothing system-wide. The only git config it touches is
# core.hooksPath, which husky sets to the relative .husky/_ so each worktree uses its own hooks.
set -eu

cd "$(dirname "$0")/.."

missing=0
need() {
	if ! command -v "$1" >/dev/null 2>&1; then
		echo "Missing $1: $2" >&2
		missing=1
	fi
}

need cargo "install Rust with rustup, see https://rustup.rs/"
need pnpm "run 'npm install -g pnpm'"
need cmake "install CMake with your package manager, the Opus decoder builds libopus with it"

if [ "$(uname -s)" = "Linux" ]; then
	need clang "install the clang package. The PipeWire bindings come from bindgen, which needs clang's headers (stdbool.h), and libclang1 alone doesn't ship them. Fallback: BINDGEN_EXTRA_CLANG_ARGS=-I<gcc include dir>"
	need pkg-config "install it with your package manager"
	if command -v pkg-config >/dev/null 2>&1; then
		pkg-config --exists webkit2gtk-4.1 ||
			{ echo "Missing WebKitGTK 4.1: see https://tauri.app/start/prerequisites/" >&2; missing=1; }
		pkg-config --exists alsa ||
			{ echo "Missing ALSA headers: libasound2-dev (Debian/Ubuntu) or alsa-lib-devel (Fedora)" >&2; missing=1; }
		pkg-config --exists libpipewire-0.3 libspa-0.2 ||
			{ echo "Missing PipeWire headers: libpipewire-0.3-dev and libspa-0.2-dev (Debian/Ubuntu) or pipewire-devel (Fedora)" >&2; missing=1; }
		pkg-config --exists dbus-1 ||
			{ echo "Missing D-Bus headers: libdbus-1-dev (Debian/Ubuntu) or dbus-devel (Fedora)" >&2; missing=1; }
	fi
fi

[ "$missing" -eq 0 ] || exit 1

pnpm install --frozen-lockfile --ignore-scripts
pnpm exec husky
cargo fetch --locked

echo "Ready. Run 'pnpm dev' to start the app."
