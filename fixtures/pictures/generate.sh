#!/usr/bin/env bash
# Generates the pictures that the tests can't make themselves, from flat colours.
#
# Needs ImageMagick 7 and ffmpeg.

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")"

# The left half is red and the right half is blue.
halves=(-size 32x32 xc:red xc:blue +append -strip -quality 90)
magick "${halves[@]}" -colorspace CMYK cmyk.jpg
magick "${halves[@]}" -interlace JPEG progressive.jpg
magick "${halves[@]}" -scale '1000x1000!' -colorspace CMYK -interlace JPEG large.jpg
magick "${halves[@]}" -scale '1000x1000!' -interlace PNG \
	-define png:color-type=6 -define png:bit-depth=16 -define png:exclude-chunks=date,time interlaced.png
# The same with a colour table, in which the blue is see-through.
magick "${halves[@]}" -scale '300x300!' -transparent blue \
	-define png:exclude-chunks=date,time palette.png

# A red frame and then a blue one.
ffmpeg -hide_banner -loglevel error -y \
	-f lavfi -i color=red:size=32x32:rate=1:duration=1 \
	-f lavfi -i color=blue:size=32x32:rate=1:duration=1 \
	-filter_complex 'concat,format=rgb24' -bitexact -f apng animated.png
