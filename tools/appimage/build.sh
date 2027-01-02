#!/usr/bin/env bash
# Builds the Linux test bundle, an AppImage, into target/release/bundle/appimage/.
#
# Run it on Debian 12, the oldest system that Streamline supports: an AppImage doesn't start on a
# system with an older glibc than the one it was built on. docs/linux-appimage.md has the rest.
set -euo pipefail

root="$(realpath "$(dirname "$0")/../..")"
cd "$root"

# The Tauri bundler takes the tools that are here already, and downloads the rest without a check.
tools=target/.tauri
linuxdeploy="$tools/linuxdeploy-07333c6-x86_64/linuxdeploy-07333c6-x86_64.AppImage"
output_plugin="$tools/linuxdeploy-plugin-appimage-x86_64/linuxdeploy-plugin-appimage.AppImage"

download() {
	local url="$1" sha256="$2" file="$3"
	mkdir -p "$(dirname "$file")"
	curl --silent --show-error --fail --location --output "$file" "$url"
	echo "$sha256  $file" | sha256sum --check
	chmod +x "$file"
}

rm -rf "$tools" target/appimage-tools
download \
	https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64 \
	f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f \
	"$tools/AppRun-x86_64"
download \
	https://github.com/tauri-apps/binary-releases/releases/download/linuxdeploy-07333c6/linuxdeploy-x86_64.AppImage \
	36a2d7e274d12e1050d0e9ecfe11d339ed54720b2bec464c286d53f8b07f5c62 \
	"$linuxdeploy"
download \
	https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
	ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 \
	target/appimage-tools/appimagetool
download \
	https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64 \
	2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
	target/appimage-tools/runtime
# AppImageLauncher stops an AppImage with a question. It goes by these three bytes, and the bundler
# takes them out of linuxdeploy too.
dd if=/dev/zero of=target/appimage-tools/appimagetool bs=1 seek=8 count=3 conv=notrunc status=none
# The last step of linuxdeploy is ours: pack.sh packs with the two tools above.
install -D --mode 755 tools/appimage/pack.sh "$output_plugin"

tools_before="$(find "$tools" -type f | sort)"
# Without --verbose it doesn't say why linuxdeploy failed.
STREAMLINE_ROOT="$root" pnpm tauri build --verbose --bundles appimage \
	--config tools/appimage/tauri.conf.json -- --locked
if [ "$(find "$tools" -type f | sort)" != "$tools_before" ]; then
	echo "The Tauri bundler downloaded a tool that build.sh does not check. Pin it above:" >&2
	diff <(echo "$tools_before") <(find "$tools" -type f | sort) >&2
	exit 1
fi
