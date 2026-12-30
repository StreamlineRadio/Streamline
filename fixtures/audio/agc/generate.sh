#!/usr/bin/env bash
# Generates the AGC fixtures: signals with a known level, for the tests of the automatic volume
# control. The signals are synthesized, so the files carry no third-party rights.
#
#   generate.sh [OUT_DIR]
#
# Needs ffmpeg. Set FFMPEG to pick a binary.

set -euo pipefail

out_dir="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)}"
ffmpeg_bin="${FFMPEG:-ffmpeg}"
mkdir -p "$out_dir"

# The same expression on both channels. 48 kHz, so the tests need no resampler, and without the
# 8 KB of padding that ffmpeg adds.
generate() {
	local name="$1" seconds="$2" expression="$3"
	"$ffmpeg_bin" -hide_banner -loglevel error -y \
		-f lavfi -i "aevalsrc=exprs=${expression}|${expression}:s=48000:d=${seconds}" \
		-map_metadata -1 -fflags +bitexact -flags:a +bitexact -metadata_header_padding 0 \
		-c:a flac -sample_fmt s16 -compression_level 12 "$out_dir/$name"
}

# The amplitude of a sine with this level in dBFS RMS.
amplitude() {
	awk -v level="$1" 'BEGIN { printf "%.9f", sqrt(2) * 10 ^ (level / 20) }'
}

tone='sin(2*PI*500*t)'
generate tone-minus-36.flac 1 "$(amplitude -36)*${tone}"
generate tone-minus-24.flac 1 "$(amplitude -24)*${tone}"
generate tone-minus-12.flac 1 "$(amplitude -12)*${tone}"
generate step-minus-30-to-minus-10.flac 2 \
	"if(lt(t\,1)\,$(amplitude -30)\,$(amplitude -10))*${tone}"

# A voice of 125 Hz: its harmonics around the first two formants of an open vowel, in four
# syllables per second. It talks for 1.5 s and for 1 s, with a pause of 0.75 s after each. The hum
# of the mains goes on in the pauses, at -60 dBFS.
voice='0.25*sin(2*PI*125*t)+0.35*sin(2*PI*250*t)+0.3*sin(2*PI*500*t)+0.45*sin(2*PI*750*t)+0.2*sin(2*PI*1000*t)+0.25*sin(2*PI*1250*t)'
syllables='pow(sin(2*PI*2*t)\,2)'
talks='(lt(t\,1.5)+between(t\,2.25\,3.249999))'
hum="$(amplitude -60)*sin(2*PI*100*t)"
generate speech.flac 4 "0.27*${talks}*${syllables}*(${voice})+${hum}"
