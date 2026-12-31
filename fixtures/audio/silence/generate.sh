#!/usr/bin/env bash
# Generates the silence fixtures: audio with known silence before and after it, for the
# silence-trim tests. The signal is synthesized, so the files carry no third-party rights.
#
#   generate.sh [OUT_DIR]
#
# Needs ffmpeg with libmp3lame. Set FFMPEG to pick a binary.

set -euo pipefail

out_dir="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)}"
ffmpeg_bin="${FFMPEG:-ffmpeg}"
mkdir -p "$out_dir"
work_dir="$(mktemp -d "$out_dir/.generate.XXXXXX")"
trap 'rm -rf "$work_dir"' EXIT

ffmpeg_quiet() {
	"$ffmpeg_bin" -hide_banner -loglevel error -y "$@"
}

chord='0.20*sin(2*PI*220*t)+0.15*sin(2*PI*277.18*t)+0.12*sin(2*PI*329.63*t)'
# 0.5 s of digital silence, then 2 s of a chord with two 50 ms dropouts in it (silence-trim
# ignores gaps under 100 ms), then 0.75 s of a 1 kHz hum at -60 dBFS, which is below the
# -50 dBFS silence threshold. Commas are escaped because the expression sits in a filtergraph.
edges="if(lt(t\,0.5)\,0\,if(lt(t\,2.5)\,if(between(t\,0.7\,0.75)+between(t\,2.25\,2.3)\,0\,${chord})\,0.001*sin(2*PI*1000*t)))"
source_wav="$work_dir/edges.wav"
ffmpeg_quiet -f lavfi -i "aevalsrc=exprs=${edges}|${edges}:s=44100:d=3.25" -c:a pcm_s16le "$source_wav"

encode() {
	local input="$1" name="$2"
	shift 2
	ffmpeg_quiet -i "$input" -map_metadata -1 -fflags +bitexact -flags:a +bitexact "$@" \
		"$out_dir/$name"
}

encode "$source_wav" edges.flac -c:a flac
encode "$source_wav" edges.mp3 -c:a libmp3lame -b:a 192k

ffmpeg_quiet -f lavfi -i "anullsrc=r=44100:cl=stereo:d=3" -c:a pcm_s16le "$work_dir/silent.wav"
encode "$work_dir/silent.wav" silent.flac -c:a flac

# 2 s of the chord, 20 s of digital silence and 2 s of the chord, in a file without a length in it.
gap="if(between(t\,2\,22)\,0\,${chord})"
ffmpeg_quiet -f lavfi -i "aevalsrc=exprs=${gap}:s=44100:d=24" -c:a pcm_s16le "$work_dir/gap.wav"
encode "$work_dir/gap.wav" gap.aac -c:a aac -b:a 64k
