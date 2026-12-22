#!/usr/bin/env bash
# Makes 50 test songs from scratch: every note, sound, tag and cover comes from generator/.
#
#   generate.sh [--only NAMES] [--jobs N] [--list] [OUT_DIR]
#
# OUT_DIR is out/ next to this script unless you name one. --only takes songs or styles, split by
# commas: --only jazz,rooftop_garden. --list shows them all.
#
# Needs Python 3.11 to 3.14 and ffmpeg with libmp3lame, libopus and libvorbis. numpy and scipy go
# into a temporary environment that is removed at the end. Set FFMPEG, FFPROBE or PYTHON to pick a
# binary.

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
python="${PYTHON:-python3}"
export FFMPEG="${FFMPEG:-ffmpeg}" FFPROBE="${FFPROBE:-ffprobe}"

fail() {
	echo "generate.sh: $1" >&2
	exit 1
}

arguments=()
out_dir="$here/out"
listing=false
while (($#)); do
	case "$1" in
	-h | --help)
		sed -n '2,11p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
		exit 0
		;;
	--only | --jobs)
		(($# > 1)) || fail "$1 needs a value"
		arguments+=("$1" "$2")
		shift 2
		;;
	--list)
		listing=true
		shift
		;;
	-*)
		fail "unknown option $1, see --help"
		;;
	*)
		out_dir="$1"
		shift
		;;
	esac
done

command -v "$python" >/dev/null || fail "$python not found. Install Python 3.11 or newer."
"$python" -c 'import sys; sys.exit(not (3, 11) <= sys.version_info[:2] <= (3, 14))' ||
	fail "this needs Python 3.11 to 3.14, and $python is $("$python" -V 2>&1). Set PYTHON to another one."
"$python" -c 'import ensurepip, venv' 2>/dev/null ||
	fail "$python can't make a virtual environment. On Debian and Ubuntu: apt install python3-venv."

if $listing; then
	arguments+=(--list)
else
	for tool in "$FFMPEG" "$FFPROBE"; do
		command -v "$tool" >/dev/null || fail "$tool not found. Install ffmpeg, or set FFMPEG and FFPROBE."
	done
	encoders="$("$FFMPEG" -hide_banner -encoders 2>/dev/null)"
	for encoder in libmp3lame libopus libvorbis aac flac; do
		grep -qw "$encoder" <<<"$encoders" || fail "$FFMPEG has no $encoder encoder. Install a full build of ffmpeg."
	done
fi

work_dir="$(mktemp -d "$here/.generate.XXXXXX")"
trap 'rm -rf "$work_dir"' EXIT

echo "Installing numpy and scipy in a temporary environment..." >&2
"$python" -m venv "$work_dir/venv"
"$work_dir/venv/bin/pip" install --quiet --disable-pip-version-check --only-binary :all: \
	--requirement "$here/requirements.txt"

# One thread per song: the songs already run side by side.
export OMP_NUM_THREADS=1 OPENBLAS_NUM_THREADS=1 PYTHONDONTWRITEBYTECODE=1 PYTHONUTF8=1
# Bash 3.2 (macOS) calls an empty array unbound under set -u, so it may only expand when set.
"$work_dir/venv/bin/python" "$here/generator" ${arguments[@]+"${arguments[@]}"} "$out_dir"
