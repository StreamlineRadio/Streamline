#!/usr/bin/env bash
# Builds the FFmpeg that Streamline ships to encode AAC. See README.md.
#
#   build.sh [linux|windows|macos|source] [OUT_DIR] [CONFIGURE_OPTION...]
#
# Without arguments it builds for this computer into target/ffmpeg. Linux and Windows are built in a
# Debian 12 container, so they need Docker. macOS is built on a Mac with the Xcode command line tools.

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

case "$(uname -s)" in
Darwin) this_computer=macos ;;
*) this_computer=linux ;;
esac

platform="${1:-$this_computer}"
out_dir="${2:-$here/../../target/ffmpeg}"
shift $(($# < 2 ? $# : 2))

mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"

case "$platform" in
linux | windows | source)
	# The compilers in the image make programs for x86_64, so this is the platform on an ARM computer too.
	image="$(docker build --platform linux/amd64 --quiet --tag streamline-ffmpeg-build "$here")"
	docker run --rm --platform linux/amd64 --user "$(id -u):$(id -g)" --volume "$here:/tools:ro" --volume "$out_dir:/out" \
		"$image" /tools/compile.sh "$platform" /out "$@"
	;;
macos)
	"$here/compile.sh" macos "$out_dir" "$@"
	;;
*)
	sed -n '2,7p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//' >&2
	exit 2
	;;
esac
