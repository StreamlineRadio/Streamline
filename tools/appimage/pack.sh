#!/usr/bin/env bash
# The last step of the AppImage, as an output plugin of linuxdeploy: it adds what linuxdeploy
# leaves out, writes down what is in there, and packs it. build.sh puts it in the place of
# linuxdeploy-plugin-appimage, which downloads the runtime of the AppImage without a check.
set -euo pipefail

case "${1:-}" in
	--plugin-api-version)
		echo 0
		exit
		;;
	--plugin-type)
		echo output
		exit
		;;
	--appdir) appdir="$(realpath "$2")" ;;
	*)
		echo "usage: pack.sh --appdir <folder>" >&2
		exit 2
		;;
esac

tools="$STREAMLINE_ROOT/target/appimage-tools"
system_libs="/usr/lib/$(dpkg-architecture --query DEB_HOST_MULTIARCH)"
libs="$appdir/usr/lib"

# See apps/desktop/src-tauri/tests/release_has_no_debug_bridges.rs for these.
if grep --quiet --text --fixed-strings --regexp=dev-inspect.json --regexp=stall_db_writer \
	--regexp=__MCP_BRIDGE_READY__ "$appdir/usr/bin/streamline"; then
	echo "The app is a debug build" >&2
	exit 1
fi

# The app doesn't start without libpipewire, and linuxdeploy leaves it to the system. A library of
# one version can't work with the modules and the settings of another, so they all come along.
mkdir -p "$libs/pipewire-0.3" "$libs/spa-0.2/support" "$libs/spa-0.2/audioconvert" \
	"$appdir/usr/share/pipewire"
cp "$system_libs/libpipewire-0.3.so.0" "$libs/"
for module in adapter client-device client-node metadata protocol-native rt session-manager; do
	cp "$system_libs/pipewire-0.3/libpipewire-module-$module.so" "$libs/pipewire-0.3/"
done
cp "$system_libs/spa-0.2/support/libspa-support.so" "$libs/spa-0.2/support/"
cp "$system_libs/spa-0.2/audioconvert/libspa-audioconvert.so" "$libs/spa-0.2/audioconvert/"
cp /usr/share/pipewire/client.conf "$appdir/usr/share/pipewire/"

install --mode 755 "$STREAMLINE_ROOT/tools/appimage/AppRun" "$appdir/AppRun"

# Streamline puts itself in the menu (apps/desktop/src-tauri/src/file_type.rs). This line keeps
# programs that do that for every AppImage, such as AppImageLauncher, from adding it again.
echo "X-AppImage-Integrate=false" >>"$appdir/usr/share/applications/Streamline.desktop"

elf_files() {
	find "$appdir/usr" -type f -print0 | while IFS= read -r -d '' file; do
		if [ "$(head --bytes 4 "$file" | tail --bytes 3 | tr -d '\0')" = ELF ]; then
			echo "$file"
		fi
	done
}

# The package that a file in the AppImage came from. Most are in the same place on the system, but
# linuxdeploy takes some libraries out of a folder of their own.
package_of() {
	local name="${1#"$appdir/usr"/}" place file
	for place in "$system_libs/${name#lib/}" "/usr/$name" \
		"$(find "$system_libs" -name "$(basename "$name")" -print -quit)"; do
		[ -e "$place" ] || continue
		file="$(realpath "$place")"
		# Debian 12 knows some files by their place from before /lib was a link to /usr/lib.
		{ dpkg --search "$file" "${file#/usr}" 2>/dev/null || true; } | cut -d : -f 1 | head -n 1
		return
	done
}

# Everything but the app, and the lists that linuxdeploy and GLib made.
files_of_packages() {
	find "$appdir/usr" -type f -not -path '*/usr/bin/streamline' -not -path '*/usr/share/doc/*' \
		-not -name Streamline.desktop -not -name streamline.png \
		-not -name '*.cache' -not -name gschemas.compiled
}

# What is in there and under which license, for the people who get the AppImage.
docs="$appdir/usr/share/doc"
install -D --mode 644 "$STREAMLINE_ROOT/LICENSE" "$docs/streamline/copyright"
files_of_packages | while read -r file; do
	package="$(package_of "$file")"
	if [ -z "$package" ]; then
		echo "No package has ${file#"$appdir"/}" >&2
		exit 1
	fi
	echo "$package"
done | sort --unique | while read -r package; do
	mkdir -p "$docs/$package"
	cp --dereference "/usr/share/doc/$package/copyright" "$docs/$package/copyright"
	dpkg-query --show \
		--showformat '${Package} ${Version} (source: ${source:Package} ${source:Version})\n' "$package"
done >"$docs/streamline/bundled-packages.txt"
echo "Packages of Debian in the AppImage:"
cat "$docs/streamline/bundled-packages.txt"
# The files above point to these.
cp --recursive /usr/share/common-licenses "$appdir/usr/share/"

# Rust has the notices of its standard library, and the texts for crates that come without theirs. It
# lacks two of those.
rust_docs="$(rustc --print sysroot)/share/doc/rust"
cp --recursive "$rust_docs/COPYRIGHT-library.html" "$rust_docs/licenses" "$docs/streamline/"
cp /usr/share/common-licenses/BSD "$docs/streamline/licenses/BSD-3-Clause.txt"
cp /usr/share/common-licenses/MPL-2.0 "$docs/streamline/licenses/MPL-2.0.txt"
node "$STREAMLINE_ROOT/scripts/third-party-notices.ts" "$docs/streamline"
cp "$STREAMLINE_ROOT/tools/appimage/tool-notices.txt" "$docs/streamline/"

# What it takes from the system: a library in this list has to be on every desktop.
elf_files | while read -r file; do
	objdump --private-headers "$file" | awk '$1 == "NEEDED" { print $2 }'
done | sort --unique | while read -r library; do
	[ -n "$(find "$libs" -name "$library" -print -quit)" ] || echo "$library"
done >"$docs/streamline/system-libraries.txt"
echo "Libraries that the system has to have:"
cat "$docs/streamline/system-libraries.txt"

"$tools/appimagetool" --appimage-extract-and-run --no-appstream --runtime-file "$tools/runtime" \
	"$appdir" "$OUTPUT"
