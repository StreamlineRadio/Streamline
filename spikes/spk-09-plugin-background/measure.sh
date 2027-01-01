#!/usr/bin/env bash
# Builds the plugin and the hosts, runs the checks and the measurements, and writes them to results/.
# WASI_SDK_PATH is a wasi-sdk 35, which has the only libc with threads for wasm32-wasip3.
set -euo pipefail
cd "$(dirname "$0")"

: "${WASI_SDK_PATH:?is not set}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
runs="${RUNS:-25}"
libc="$WASI_SDK_PATH/share/wasi-sysroot/lib/wasm32-wasip3"
with_threads="-Clink-self-contained=n -Lnative=$libc -Clink-arg=$libc/crt1-reactor.o"

mkdir -p target/plugins results
build_plugin() {
	local target="$1" features="$2" name="$3"
	(cd guest && cargo build --release --target "$target" --features "$features" --target-dir "target/$name")
	cp "guest/target/$name/$target/release/guest.wasm" "target/plugins/$name.wasm"
}
build_plugin wasm32-wasip2 "" small-copy
build_plugin wasm32-wasip2 large large-copy
# What Rust makes of `std::thread` by itself.
build_plugin wasm32-wasip2 threads stock-wasip2
build_plugin wasm32-wasip3 threads stock-wasip3
export CARGO_TARGET_WASM32_WASIP3_RUSTFLAGS="$with_threads"
build_plugin wasm32-wasip3 threads small-threads
build_plugin wasm32-wasip3 threads,large large-threads

cargo build --release
cargo build --release --features threads --target-dir target/threads
copy=target/release/host
threads=target/threads/release/host

for stock in stock-wasip2 stock-wasip3; do
	"$threads" spawn threads "target/plugins/$stock.wasm" 2>&1 | tee "results/$stock.txt"
done
"$copy" points copy target/plugins/small-copy.wasm 2>&1 | tee results/points-copy.txt
"$threads" points threads-now target/plugins/small-threads.wasm 2>&1 | tee results/points-threads-now.txt
"$threads" points threads target/plugins/small-threads.wasm 2>&1 | tee results/points-threads.txt
"$copy" ends copy target/plugins/small-copy.wasm 2>&1 | tee results/ends-copy.txt
{
	echo "the app as it is: $("$copy" calls copy target/plugins/small-copy.wasm)"
	echo "with what threads need in wasmtime: $("$threads" calls copy target/plugins/small-copy.wasm)"
	echo "the same, a plugin that is built with threads: $("$threads" calls threads-now target/plugins/small-threads.wasm)"
} | tee results/calls.txt

# One run of each in turn, so that a busy moment doesn't land on one of them.
rm -f target/runs.tsv
echo "The load at the start of each round, as /proc/loadavg has it: 1, 5 and 15 minutes" >results/load.txt
for _ in $(seq "$runs"); do
	cut -d' ' -f1-3 /proc/loadavg | tee -a results/load.txt
	for size in small large; do
		for cache in cold warm; do
			for way in copy threads; do
				name="$size-$way"
				"${!way}" once "$way" "target/plugins/$name.wasm" "target/plugins/$name.cwasm" "$cache" |
					grep -P '\t' | sed "s/^/$size\t$cache\t$way\t/" >>target/runs.tsv
			done
		done
	done
done

# The middle and the highest of each.
sort -t$'\t' -k1,4 -k5,5g target/runs.tsv | awk -F'\t' -v OFS='\t' '
	function show() { if (count) print key, numbers[int(count / 2) + 1], numbers[count], unit, count }
	BEGIN { print "size", "cache", "way", "what", "median", "worst", "unit", "runs" }
	{ now = $1 OFS $2 OFS $3 OFS $4 }
	now != key { show(); key = now; count = 0 }
	{ numbers[++count] = $5; unit = $6 }
	END { show() }
' | tee results/start-and-memory.tsv
