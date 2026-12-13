#!/usr/bin/env bash
# Generates the bad-audio fixtures: files the deck has to refuse without panicking or hanging.
# They are cut or damaged copies of the files one folder up, plus two tiny encodes, so they carry
# no third-party rights.
#
#   generate.sh [OUT_DIR]
#
# Needs ffmpeg with the adpcm_ms, alac and libopus encoders. Set FFMPEG to pick a binary.

set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
good_dir="$here/.."
out_dir="${1:-$here}"
ffmpeg_bin="${FFMPEG:-ffmpeg}"
mkdir -p "$out_dir"

ffmpeg_quiet() {
	"$ffmpeg_bin" -hide_banner -loglevel error -y "$@"
}

# Overwrites bytes of a file in place: patch FILE OFFSET HEX
patch() {
	printf "$(sed 's/../\\x&/g' <<<"$3")" | dd of="$1" bs=1 seek="$2" conv=notrunc status=none
}

: >"$out_dir/empty.mp3"
echo "This is a text file, not audio." >"$out_dir/not-audio.mp3"

# A real MP3 with the wrong extension: 6 KB is about a quarter of a second.
head -c 6000 "$good_dir/mp3-cbr.mp3" >"$out_dir/mp3-named-flac.flac"

# Cut inside the 32 KB cover of the ID3 tag, inside the padding of the FLAC metadata, inside the
# first Ogg page (of a Vorbis and of an Opus file), and before the moov atom of an M4A that has it
# at the end.
head -c 1000 "$good_dir/mp3-cbr-art.mp3" >"$out_dir/truncated-in-tag.mp3"
head -c 200 "$good_dir/flac.flac" >"$out_dir/truncated.flac"
head -c 40 "$good_dir/vorbis.ogg" >"$out_dir/truncated.ogg"
head -c 40 "$good_dir/opus.opus" >"$out_dir/truncated.opus"
head -c 4096 "$good_dir/aac-moov-end.m4a" >"$out_dir/truncated.m4a"

# Headers that say something impossible: no channels, a sample rate of 0.
head -c 100 "$good_dir/wav.wav" >"$out_dir/zero-channels.wav"
patch "$out_dir/zero-channels.wav" 22 0000
head -c 100 "$good_dir/flac.flac" >"$out_dir/zero-sample-rate.flac"
patch "$out_dir/zero-sample-rate.flac" 18 000002

# Codecs the decoder does not have, in containers it reads.
ffmpeg_quiet -f lavfi -i "sine=frequency=440:sample_rate=8000:duration=0.1" -ac 1 \
	-c:a adpcm_ms -fflags +bitexact -flags:a +bitexact "$out_dir/adpcm.wav"
ffmpeg_quiet -f lavfi -i "sine=frequency=440:sample_rate=8000:duration=0.1" -ac 1 \
	-c:a alac -map_metadata -1 -fflags +bitexact -flags:a +bitexact "$out_dir/alac.m4a"

# Opus with 6 channels (5.1), which the Opus decoder doesn't take.
ffmpeg_quiet -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=0.1" -ac 6 \
	-c:a libopus -b:a 192k -map_metadata -1 -fflags +bitexact -flags:a +bitexact "$out_dir/opus-5.1.opus"
