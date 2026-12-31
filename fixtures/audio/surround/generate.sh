#!/usr/bin/env bash
# Generates the surround fixtures: a tone of its own in every channel, so nothing recorded goes in.
#
#   generate.sh [OUT_DIR]
#
# Needs ffmpeg with libopus and libvorbis. Set FFMPEG to pick a binary.

set -euo pipefail

out_dir="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)}"
ffmpeg_bin="${FFMPEG:-ffmpeg}"
mkdir -p "$out_dir"

# The front left has 400 Hz, the front right 600 Hz, and the channels after them the other tones.
tones=(400 600 1000 1400 1800 2200 2600 3000)

# write FILE FFMPEG_LAYOUT EXPRESSIONS ENCODER_OPTIONS...
write() {
	local name="$1" layout="$2" expressions="$3"
	shift 3
	"$ffmpeg_bin" -hide_banner -loglevel error -y \
		-f lavfi -i "aevalsrc=exprs='${expressions}':channel_layout=${layout}:s=48000:d=0.25" \
		-map_metadata -1 -fflags +bitexact -flags:a +bitexact "$@" \
		"$out_dir/$name"
}

# encode FILE FFMPEG_LAYOUT CHANNELS [ENCODER_OPTIONS...]
encode() {
	local name="$1" layout="$2" channels="$3" expressions
	shift 3
	expressions="$(printf '|0.3*sin(2*PI*%d*t)' "${tones[@]:0:channels}")"
	write "$name" "$layout" "${expressions:1}" -c:a libopus -b:a "$((channels * 48))k" "$@"
}

# silent_front FILE FFMPEG_LAYOUT CHANNELS ENCODER_OPTIONS...
silent_front() {
	local name="$1" layout="$2" channels="$3" expressions
	shift 3
	expressions="$(printf '|0.3*sin(2*PI*%d*t)' "${tones[@]:2:channels-2}")"
	write "$name" "$layout" "0|0$expressions" "$@"
}

encode 3.0.opus 3.0 3
encode 4.0.opus quad 4
encode 5.0.opus 5.0 5
encode 5.1.opus 5.1 6
encode 6.1.opus 6.1 7
encode 7.1.opus 7.1 8
encode 5.1.m4a 5.1 6 -f mp4
encode discrete.opus quad 4 -mapping_family 255
encode discrete.m4a quad 4 -mapping_family 255 -f mp4

silent_front silent-front-3.0.ogg 3.0 3 -c:a libvorbis
silent_front silent-front-5.1.ogg 5.1 6 -c:a libvorbis
silent_front silent-front-7.1.ogg 7.1 8 -c:a libvorbis
silent_front silent-front-4.0.flac quad 4 -sample_fmt s16
silent_front silent-front-5.1.flac 5.1 6 -sample_fmt s16
silent_front silent-front-5.1.opus 5.1 6 -c:a libopus -b:a 288k
