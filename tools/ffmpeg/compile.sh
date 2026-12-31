#!/usr/bin/env bash
# Downloads, checks and compiles FFmpeg for one platform. build.sh runs this, in a container for Linux and Windows.
#
#   compile.sh linux|windows|macos|source OUT_DIR [CONFIGURE_OPTION...]
#
# macOS has bash 3.2, so nothing newer here.

set -euo pipefail

# Where the pins come from and how to update them: README.md.
version=9.1
source_sha256=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
signing_key=FCF986EA15E6E293A5644F10B4322F04D67658D8

name=streamline-ffmpeg
# Everything is off, and only what turns raw samples on stdin into ADTS on stdout is on. FFmpeg converts the samples to
# the planar ones of the encoder with aresample.
configure_options=(
	--disable-everything
	--disable-autodetect
	--disable-iconv
	--disable-network
	--disable-x86asm
	--disable-doc
	--disable-debug
	--disable-programs
	--disable-avdevice
	--disable-swscale
	--enable-ffmpeg
	--enable-demuxer=pcm_f32le
	--enable-decoder=pcm_f32le
	--enable-filter=aresample
	--enable-encoder=aac
	--enable-muxer=adts
	--enable-protocol=pipe
)

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
platform="$1"
out_dir="$2"
shift 2
extra_options=("$@")

work_dir="$(mktemp -d "$out_dir/.build.XXXXXX")"
trap 'rm -rf "$work_dir"' EXIT

fail() {
	echo "compile.sh: $1" >&2
	exit 1
}

sha256() {
	if command -v sha256sum >/dev/null; then
		sha256sum "$1"
	else
		shasum -a 256 "$1"
	fi | cut -d ' ' -f 1
}

fetch_source() {
	local archive="ffmpeg-$version.tar.xz" found signature_status
	for file in "$archive" "$archive.asc"; do
		# They are next to this script in the archive with the source code.
		if [ -f "$here/$file" ]; then
			cp "$here/$file" "$work_dir/"
		else
			curl --fail --silent --show-error --location --retry 5 --retry-all-errors \
				--output "$work_dir/$file" "https://ffmpeg.org/releases/$file"
		fi
	done

	found="$(sha256 "$work_dir/$archive")"
	[ "$found" = "$source_sha256" ] || fail "$archive has SHA-256 $found, not $source_sha256"

	mkdir -m 700 "$work_dir/gnupg"
	gpg --homedir "$work_dir/gnupg" --batch --quiet --import "$here/ffmpeg-devel.asc"
	signature_status="$(gpg --homedir "$work_dir/gnupg" --batch --status-fd 1 \
		--verify "$work_dir/$archive.asc" "$work_dir/$archive" 2>"$work_dir/gpg.log")" || {
		cat "$work_dir/gpg.log" >&2
		fail "the signature of $archive is not good"
	}
	case "$signature_status" in
	*"[GNUPG:] VALIDSIG $signing_key "*) ;;
	*) fail "$archive is not signed by $signing_key" ;;
	esac
}

# FFmpeg says in config.h which license the options lead to. It doesn't say so for every library that it can use, so a
# part is only allowed when allowed-parts.txt has it.
check_configured_license() {
	local expected='LGPL version 2.1 or later' license parts other_parts
	license="$(sed -n 's/^#define FFMPEG_LICENSE "\(.*\)"$/\1/p' config.h)"
	[ "$license" = "$expected" ] || fail "license refused: this build is under \"$license\", not \"$expected\""
	parts="$(sed -n 's/^#define CONFIG_\([A-Z0-9_]*\) 1$/\1/p' config.h config_components.h)"
	[ -n "$parts" ] || fail "can't read which parts are on"
	other_parts="$(echo "$parts" | grep -vxFf "$here/allowed-parts.txt" | tr '\n' ' ' || true)"
	[ -z "$other_parts" ] || fail "license refused: this build has parts that are not in allowed-parts.txt: $other_parts"
}

# The files of FFmpeg that went into this build, from what the compiler wrote down for make.
compiled_files() {
	find . -name '*.d' -exec cat {} + | tr -s ' \\' '\n\n' | grep -E '^[a-z].*\.(c|h|S)$' | sort -u
}

# Each file says what its license is. This doesn't depend on what FFmpeg's configure says.
check_compiled_licenses() {
	local files gpl_files
	files="$(compiled_files)"
	[ -n "$files" ] || fail "can't read which files were compiled"
	gpl_files="$(echo "$files" | while read -r file; do
		if grep -q 'General Public' "$file" && ! grep -q 'Lesser' "$file"; then echo "$file"; fi
	done)"
	[ -z "$gpl_files" ] || fail "license refused: these files are under the GPL: $gpl_files"
}

# The program has to run on a computer where nothing else was installed.
check_libraries() {
	local program="$1" needed allowed library
	case "$platform" in
	linux)
		needed="$(objdump -p "$program" | sed -n 's/^ *NEEDED *//p')"
		allowed=' libc.so.6 libm.so.6 '
		;;
	windows)
		needed="$(x86_64-w64-mingw32-objdump -p "$program" | sed -n 's/^.*DLL Name: //p')"
		allowed=' KERNEL32.dll SHELL32.dll bcrypt.dll msvcrt.dll '
		;;
	macos)
		needed="$(otool -L "$program" | sed -n 's/^[[:space:]]*\(.*\) (.*$/\1/p')"
		allowed=' /usr/lib/libSystem.B.dylib '
		;;
	esac
	[ -n "$needed" ] || fail "can't read which libraries $program needs"
	for library in $needed; do
		case "$allowed" in
		*" $library "*) ;;
		*) fail "$program needs the library $library" ;;
		esac
	done
}

# Some files have terms of their own, which ask to be repeated with the program. This takes the names of files and prints
# the comments that hold such terms.
other_licenses() {
	xargs grep -liE 'permission is hereby|permission is granted|permission to use|redistribution and use' |
		while read -r file; do
			printf '\n%s\n' "$file"
			awk '
				/\/\*/ { comment = "" }
				{ comment = comment $0 "\n" }
				/\*\// {
					if (tolower(comment) ~ /permission is hereby|permission is granted|permission to use|redistribution and use/) printf "%s", comment
					comment = ""
				}
			' "$file"
		done
}

# compile TRIPLE FILE_NAME [CONFIGURE_OPTION...]
compile() {
	local triple="$1" program="$2" build_dir="$work_dir/$1"
	shift 2
	mkdir "$build_dir"
	tar -xf "$work_dir/ffmpeg-$version.tar.xz" -C "$build_dir" --strip-components 1
	(
		cd "$build_dir"
		./configure "${configure_options[@]}" "$@" ${extra_options[@]+"${extra_options[@]}"} >configure.log || {
			tail -n 40 configure.log ffbuild/config.log >&2
			fail "configure failed"
		}
		check_configured_license
		make -j4 "$program" >make.log 2>&1 || {
			tail -n 40 make.log >&2
			fail "make failed"
		}
		check_compiled_licenses
		check_libraries "$program"
	)
	mv "$build_dir/$program" "$out_dir/$name-$triple${program#ffmpeg}"
	publish "$triple" "${program#ffmpeg}" "$build_dir"
}

# The checksum and the text with the license, which the app ships with the program.
publish() {
	local triple="$1" extension="$2" file
	shift 2
	file="$name-$triple$extension"
	echo "$(sha256 "$out_dir/$file")  $file" >"$out_dir/$file.sha256"
	third_party_text "$@" >"$out_dir/$name-$triple.txt"
	echo "$file: $(wc -c <"$out_dir/$file" | tr -d ' ') bytes"
}

# third_party_text BUILD_DIR...
third_party_text() {
	local build_dir
	sed -e "s/{version}/$version/g" -e "s/{sha256}/$source_sha256/g" "$here/third-party.txt"
	for build_dir in "$@"; do
		echo
		sed -n 's/^#define FFMPEG_CONFIGURATION "\(.*\)"$/.\/configure \1/p' "$build_dir/config.h"
		sed -n 's/^#define CC_IDENT "\(.*\)"$/Compiler: \1/p' "$build_dir/config.h"
	done
	printf '\n\n%s\n' "The terms of the files of FFmpeg that have terms of their own:"
	for build_dir in "$@"; do
		(cd "$build_dir" && compiled_files)
	done | sort -u | (cd "$1" && other_licenses)
	if [ "$platform" = windows ]; then
		printf '\n\n%s\n\n' "The terms of the mingw-w64 runtime, of which this program has parts:"
		cat /usr/share/doc/mingw-w64-x86-64-dev/copyright
	fi
	printf '\n\n%s\n\n' "The license of FFmpeg:"
	cat "$1/COPYING.LGPLv2.1"
}

fetch_source

case "$platform" in
linux)
	compile x86_64-unknown-linux-gnu ffmpeg
	;;
windows)
	# Static, and Windows' own threads, so no DLL has to be next to it. The linker strips it, because strip puts the time
	# in the file and then the same source doesn't give the same file.
	compile x86_64-pc-windows-msvc ffmpeg.exe \
		--enable-cross-compile --target-os=mingw32 --arch=x86_64 --cross-prefix=x86_64-w64-mingw32- \
		--disable-pthreads --enable-w32threads \
		--disable-stripping '--extra-ldflags=-static -s -Wl,--no-insert-timestamp'
	;;
macos)
	# libavutil/aarch64/crc.S is under the GPL, and FFmpeg 9.1 compiles it into an LGPL build too. The first three options
	# leave it out. AAC has no use for it. FFmpeg also links three frameworks for video that nothing here calls, and
	# dead_strip_dylibs drops those.
	compile aarch64-apple-darwin ffmpeg \
		--disable-armv8 --disable-arm-crc --disable-pmull \
		--enable-cross-compile --target-os=darwin --arch=arm64 '--cc=clang -arch arm64' \
		--extra-cflags=-mmacosx-version-min=11.0 '--extra-ldflags=-mmacosx-version-min=11.0 -Wl,-dead_strip_dylibs'
	compile x86_64-apple-darwin ffmpeg \
		--enable-cross-compile --target-os=darwin --arch=x86_64 '--cc=clang -arch x86_64' \
		--extra-cflags=-mmacosx-version-min=10.13 '--extra-ldflags=-mmacosx-version-min=10.13 -Wl,-dead_strip_dylibs'
	lipo -create -output "$out_dir/$name-universal-apple-darwin" \
		"$out_dir/$name-aarch64-apple-darwin" "$out_dir/$name-x86_64-apple-darwin"
	publish universal-apple-darwin '' "$work_dir/aarch64-apple-darwin" "$work_dir/x86_64-apple-darwin"
	;;
source)
	source_name="$name-$version-source"
	mkdir "$work_dir/$source_name"
	cp "$work_dir/ffmpeg-$version.tar.xz" "$work_dir/ffmpeg-$version.tar.xz.asc" "$work_dir/$source_name/"
	cp "$here/build.sh" "$here/compile.sh" "$here/Dockerfile" "$here/README.md" "$here/third-party.txt" \
		"$here/allowed-parts.txt" "$here/ffmpeg-devel.asc" "$work_dir/$source_name/"
	tar -czf "$out_dir/$source_name.tar.gz" -C "$work_dir" "$source_name"
	echo "$(sha256 "$out_dir/$source_name.tar.gz")  $source_name.tar.gz" >"$out_dir/$source_name.tar.gz.sha256"
	;;
*)
	fail "unknown platform $platform"
	;;
esac
