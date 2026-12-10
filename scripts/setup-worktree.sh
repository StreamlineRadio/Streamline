#!/bin/sh
# Prepares a fresh checkout or git worktree for building and testing.
# Only downloads packages: it installs nothing system-wide and changes no git config.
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

if [ "$(uname -s)" = "Linux" ]; then
	need pkg-config "install it with your package manager"
	if command -v pkg-config >/dev/null 2>&1; then
		pkg-config --exists webkit2gtk-4.1 ||
			{ echo "Missing WebKitGTK 4.1: see https://tauri.app/start/prerequisites/" >&2; missing=1; }
		pkg-config --exists alsa ||
			{ echo "Missing ALSA headers: libasound2-dev (Debian/Ubuntu) or alsa-lib-devel (Fedora)" >&2; missing=1; }
	fi
fi

[ "$missing" -eq 0 ] || exit 1

pnpm install --frozen-lockfile
cargo fetch --locked

echo "Ready. Run 'pnpm dev' to start the app."
