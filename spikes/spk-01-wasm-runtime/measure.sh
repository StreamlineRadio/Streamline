#!/usr/bin/env bash
# Builds both guests and hosts, then writes every measurement to results/.
set -euo pipefail
cd "$(dirname "$0")"

export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"

(cd guest-wit && cargo build --release --target wasm32-wasip2)
(cd guest-extism && cargo build --release --target wasm32-unknown-unknown)
(cd guest-modules && cargo build --release --target wasm32-wasip2)
cargo build --release
cargo build --release -p host-wit --no-default-features --target-dir target/lean

guest_wit=guest-wit/target/wasm32-wasip2/release/guest_wit.wasm
guest_extism=guest-extism/target/wasm32-unknown-unknown/release/guest_extism.wasm
guest_modules=guest-modules/target/wasm32-wasip2/release

binary_path() {
	local path="$1"
	if [[ -f "$path.exe" ]]; then
		path="$path.exe"
	fi
	echo "$path"
}

mkdir -p results
{
	for name in baseline host-wit host-extism; do
		echo -e "${name}_binary\t$(wc -c <"$(binary_path "target/release/$name")")\tbytes"
	done
	echo -e "host-wit_lean_binary\t$(wc -c <"$(binary_path target/lean/release/host-wit)")\tbytes"
} | tee results/sizes.tsv

"$(binary_path target/release/host-wit)" "$guest_wit" | tee results/wasmtime-cranelift.tsv
"$(binary_path target/release/host-wit)" "$guest_wit" pulley | tee results/wasmtime-pulley.tsv
"$(binary_path target/release/host-extism)" "$guest_extism" | tee results/extism.tsv
"$(binary_path target/release/host-modules)" "$guest_modules/guest_deck.wasm" "$guest_modules/guest_queue.wasm" |
	tee results/wasmtime-modules.tsv
