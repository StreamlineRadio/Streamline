#!/usr/bin/env bash
# Generates the audio fixture set from synthesized signals: a slow chord plus pink noise.
# Nothing recorded goes in, so the files carry no third-party rights.
#
#   generate.sh [--duration SECONDS] [--art-kb KB] [--mp3-only] [OUT_DIR]
#
# Defaults build the small committed set in this directory (3 s, 32 KB cover).
# The SPK-06 bench uses song-length files: generate.sh --duration 240 --art-kb 1024 <dir>
# and one-hour MP3s: generate.sh --duration 3600 --mp3-only <dir>
#
# Needs ffmpeg with libmp3lame, libvorbis and libopus. Set FFMPEG to pick a binary.

set -euo pipefail

duration=3
art_kb=32
mp3_only=false
out_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

while (($#)); do
	case "$1" in
	--duration)
		duration="$2"
		shift 2
		;;
	--art-kb)
		art_kb="$2"
		shift 2
		;;
	--mp3-only)
		mp3_only=true
		shift
		;;
	-h | --help)
		sed -n '2,11p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
		exit 0
		;;
	*)
		out_dir="$1"
		shift
		;;
	esac
done

ffmpeg_bin="${FFMPEG:-ffmpeg}"
mkdir -p "$out_dir"
work_dir="$(mktemp -d "$out_dir/.generate.XXXXXX")"
trap 'rm -rf "$work_dir"' EXIT

chord_left='0.20*sin(2*PI*220*t)*(0.6+0.4*sin(2*PI*0.5*t))+0.15*sin(2*PI*277.18*t)+0.12*sin(2*PI*329.63*t)'
chord_right='0.20*sin(2*PI*220*t)*(0.6+0.4*sin(2*PI*0.7*t))+0.15*sin(2*PI*329.63*t)+0.12*sin(2*PI*440*t)'

ffmpeg_quiet() {
	"$ffmpeg_bin" -hide_banner -loglevel error -y "$@"
}

source_wav="$work_dir/source.wav"
# The noise switches off and on every 20 s, so VBR encoders vary their bitrate the
# way they do between a quiet intro and a loud chorus. Seeks that guess a byte offset from the
# average bitrate land off target on these files, as they do on real music.
ffmpeg_quiet \
	-f lavfi -i "aevalsrc=exprs=${chord_left}|${chord_right}:s=44100:d=${duration}" \
	-f lavfi -i "anoisesrc=color=pink:amplitude=0.3:seed=7:r=44100:d=${duration}" \
	-filter_complex "[1:a]aformat=channel_layouts=mono,pan=stereo|c0=c0|c1=c0,volume='if(lt(mod(t,40),20),0,1)':eval=frame[noise];[0:a][noise]amix=inputs=2:normalize=0[mix]" \
	-map '[mix]' -c:a pcm_s16le "$source_wav"

encode() {
	local name="$1"
	shift
	ffmpeg_quiet -i "$source_wav" -map_metadata -1 -fflags +bitexact -flags:a +bitexact "$@" \
		"$out_dir/$name"
}

encode mp3-cbr.mp3 -c:a libmp3lame -b:a 192k
encode mp3-vbr-xing.mp3 -c:a libmp3lame -q:a 2
encode mp3-vbr-notoc.mp3 -c:a libmp3lame -q:a 2 -write_xing 0
if $mp3_only; then
	exit 0
fi

# White noise bytes as RGB pixels: PNG can't compress them, so the cover is about art_kb on disk.
side="$(awk -v kb="$art_kb" 'BEGIN { printf "%d", sqrt(kb * 1024 / 3) }')"
cover_png="$work_dir/cover.png"
"$ffmpeg_bin" -hide_banner -loglevel error \
	-f lavfi -i "anoisesrc=color=white:amplitude=1:seed=3:r=48000,atrim=end_sample=$((side * side * 3))" \
	-f u8 -ac 1 - |
	ffmpeg_quiet -f rawvideo -pix_fmt rgb24 -s "${side}x${side}" -i - -frames:v 1 "$cover_png"

ffmpeg_quiet -i "$source_wav" -i "$cover_png" -map 0:a -map 1:v -map_metadata -1 \
	-fflags +bitexact -flags:a +bitexact -c:a libmp3lame -b:a 192k -c:v copy -id3v2_version 3 \
	-metadata:s:v comment='Cover (front)' "$out_dir/mp3-cbr-art.mp3"
encode aac-faststart.m4a -c:a aac -b:a 192k -movflags +faststart
encode aac-moov-end.m4a -c:a aac -b:a 192k
encode flac.flac -c:a flac
encode vorbis.ogg -c:a libvorbis -q:a 5
encode opus.opus -c:a libopus -b:a 128k
encode opus-mono.opus -ac 1 -c:a libopus -b:a 64k
encode opus.m4a -c:a libopus -b:a 128k -f mp4
# The same signal in the front pair of a 5.1 file, and a tone in each of the other channels.
ffmpeg_quiet -i "$source_wav" \
	-f lavfi -i "aevalsrc=exprs='0.3*sin(2*PI*1000*t)|0.3*sin(2*PI*60*t)|0.3*sin(2*PI*2000*t)|0.3*sin(2*PI*3000*t)':channel_layout=quad:s=44100:d=${duration}" \
	-filter_complex "[0:a][1:a]join=inputs=2:channel_layout=5.1:map=0.0-FL|0.1-FR|1.0-FC|1.1-LFE|1.2-BL|1.3-BR" \
	-map_metadata -1 -fflags +bitexact -flags:a +bitexact -c:a libopus -b:a 192k "$out_dir/opus-5.1.opus"
encode wav.wav -c:a pcm_s16le
