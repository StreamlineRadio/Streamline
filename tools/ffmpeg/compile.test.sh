#!/usr/bin/env bash
# Checks that the build refuses other licenses, other sources and other libraries, each with a real build. That takes
# two minutes and needs Docker. The builds are made from the archive with the source code, so this tests that too.
#
#   compile.test.sh [PARENT_DIR]

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
parent_dir="${1:-$here/../../target}"

# A new folder, and only that one is removed: the caller can have other things in theirs.
mkdir -p "$parent_dir"
work_dir="$(mktemp -d "$parent_dir/ffmpeg-test.XXXXXX")"
trap 'rm -rf "$work_dir"' EXIT

# This is what Docker does on an ARM computer. The programs are for x86_64, so build.sh has to ask for that.
export DOCKER_DEFAULT_PLATFORM=linux/arm64

"$here/build.sh" source "$work_dir"
tar -xzf "$work_dir"/*-source.tar.gz -C "$work_dir"
tools="$(echo "$work_dir"/*-source)"

# refuses MESSAGE CHANGE [CONFIGURE_OPTION...]: the build has to end with MESSAGE after CHANGE, a sed expression, was
# made in compile.sh.
refuses() {
	local message="$1" change="$2" output
	shift 2
	sed "$change" "$here/compile.sh" >"$tools/compile.sh"
	if [ -n "$change" ] && cmp -s "$here/compile.sh" "$tools/compile.sh"; then
		echo "compile.test.sh: '$change' changes nothing" >&2
		exit 1
	fi
	if output="$("$tools/build.sh" linux "$work_dir/out" "$@" 2>&1)" || [[ "$output" != *"$message"* ]]; then
		printf 'compile.test.sh: not refused with "%s":\n%s\n' "$message" "$output" >&2
		exit 1
	fi
	if compgen -G "$work_dir/out/streamline-ffmpeg-*" >/dev/null; then
		echo "compile.test.sh: a refused build left a program" >&2
		exit 1
	fi
	echo "ok: $message"
}

refuses 'license refused: this build is under "GPL version 2 or later"' '' --enable-gpl
refuses 'license refused: this build is under "LGPL version 3 or later"' '' --enable-version3
refuses 'license refused: this build is under "nonfree and unredistributable"' '' --enable-nonfree
# FFmpeg calls a build with libfdk_aac or decklink LGPL when it has no GPL parts, although it has both in its list of
# non-free libraries. The container doesn't have those, so the test puts them in the header that configure writes.
for library in LIBFDK_AAC DECKLINK OPENSSL GNUTLS LADSPA VAPOURSYNTH; do
	refuses "license refused: this build has parts that are not in allowed-parts.txt: $library" \
		"s/^\([[:space:]]*\)check_configured_license\$/sed -i 's,CONFIG_$library 0,CONFIG_$library 1,' config.h; &/"
done
refuses 'license refused: this build has parts that are not in allowed-parts.txt: MP2_ENCODER' '' --enable-encoder=mp2
refuses 'license refused: these files are under the GPL: libavfilter/vf_eq.c' '/^\t*check_configured_license$/d' \
	--enable-gpl --enable-filter=eq
refuses 'has SHA-256' 's/^source_sha256=./source_sha256=x/'
refuses 'is not signed by' 's/^signing_key=./signing_key=x/'
refuses 'the signature of' 's/^\([[:space:]]*\)mkdir -m 700.*$/&; echo >>"$work_dir\/$archive"/'
refuses 'needs the library libm.so.6' 's/ libm.so.6 / /'

cp "$here/compile.sh" "$tools/compile.sh"
"$tools/build.sh" linux "$work_dir/out"
[[ "$(od -An -tx1 -j18 -N2 "$work_dir/out/streamline-ffmpeg-x86_64-unknown-linux-gnu" | tr -d ' ')" = 3e00 ]] || {
	echo "compile.test.sh: the program isn't for x86_64" >&2
	exit 1
}
echo "ok: the archive with the source code builds, also on an ARM computer"
