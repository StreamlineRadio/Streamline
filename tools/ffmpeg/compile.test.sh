#!/usr/bin/env bash
# Checks that the build refuses other licenses, other sources and other libraries, each with a real build. That takes
# about a minute and needs Docker. The builds are made from the archive with the source code, so this tests that too.
#
#   compile.test.sh [WORK_DIR]

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
work_dir="${1:-$here/../../target/ffmpeg-test}"

rm -rf "$work_dir"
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
# FFmpeg calls a build with libfdk_aac LGPL when it has no GPL parts. The container doesn't have that library.
refuses 'license refused: this build has the external library LIBFDK_AAC' \
	's/^\([[:space:]]*\)check_configured_license$/sed -i "s,\\(CONFIG_LIBFDK_AAC\\) 0,\\1 1," config.h; &/'
refuses 'license refused: these files are under the GPL: libavfilter/vf_eq.c' '/^\t*check_configured_license$/d' \
	--enable-gpl --enable-filter=eq
refuses 'has SHA-256' 's/^source_sha256=./source_sha256=x/'
refuses 'is not signed by' 's/^signing_key=./signing_key=x/'
refuses 'the signature of' 's/^\([[:space:]]*\)mkdir -m 700.*$/&; echo >>"$work_dir\/$archive"/'
refuses 'needs the library libm.so.6' 's/ libm.so.6 / /'

cp "$here/compile.sh" "$tools/compile.sh"
"$tools/build.sh" linux "$work_dir/out"
echo "ok: the archive with the source code builds"
