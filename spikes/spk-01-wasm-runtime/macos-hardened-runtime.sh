#!/usr/bin/env bash
# macOS only. Run after measure.sh. Ad-hoc signs copies of both hosts with the hardened runtime and
# a different entitlement set each, then checks which runtime modes still work.
set -uo pipefail
cd "$(dirname "$0")"

guest_wit=guest-wit/target/wasm32-wasip2/release/guest_wit.wasm
guest_extism=guest-extism/target/wasm32-unknown-unknown/release/guest_extism.wasm
work_dir=target/hardened
mkdir -p "$work_dir" results

write_entitlements() {
	local file="$1"
	shift
	{
		echo '<?xml version="1.0" encoding="UTF-8"?>'
		echo '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
		echo '<plist version="1.0"><dict>'
		for key in "$@"; do
			echo "<key>$key</key><true/>"
		done
		echo '</dict></plist>'
	} >"$file"
}

write_entitlements "$work_dir/none.plist"
write_entitlements "$work_dir/allow-jit.plist" com.apple.security.cs.allow-jit
write_entitlements "$work_dir/allow-unsigned-executable-memory.plist" \
	com.apple.security.cs.allow-unsigned-executable-memory
write_entitlements "$work_dir/disable-executable-page-protection.plist" \
	com.apple.security.cs.disable-executable-page-protection

run_case() {
	local label="$1"
	shift
	local output
	output="$("$@" 2>&1)"
	local exit_code=$?
	local summary
	summary="$(grep -E '^(compile|call_noop|fib30_epoch_median)[[:space:]]' <<<"$output" | tr '\t' ' ' | paste -sd ';' -)"
	if [[ $exit_code -ne 0 ]]; then
		summary="$(tail -n 3 <<<"$output" | tr '\n' ' ')"
	fi
	echo -e "$label\texit=$exit_code\t$summary"
}

{
	for entitlements in none allow-jit allow-unsigned-executable-memory disable-executable-page-protection; do
		for host in host-wit host-extism; do
			signed="$work_dir/$host-$entitlements"
			cp "target/release/$host" "$signed"
			codesign --force --sign - --options runtime \
				--entitlements "$work_dir/$entitlements.plist" "$signed"
			flags="$(codesign --display --verbose "$signed" 2>&1 | grep -o 'flags=[^ ]*')"
			if [[ $host == host-wit ]]; then
				run_case "$host/cranelift/$entitlements ($flags)" "$signed" "$guest_wit"
				run_case "$host/pulley/$entitlements ($flags)" "$signed" "$guest_wit" pulley
			else
				run_case "$host/cranelift/$entitlements ($flags)" "$signed" "$guest_extism"
			fi
		done
	done
	plain="$work_dir/host-wit-adhoc"
	cp target/release/host-wit "$plain"
	codesign --force --sign - "$plain"
	run_case "host-wit/cranelift/ad-hoc signed, no hardened runtime" "$plain" "$guest_wit"
} | tee results/macos-hardened-runtime.tsv
