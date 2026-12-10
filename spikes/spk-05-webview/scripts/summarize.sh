#!/usr/bin/env bash
# Prints Markdown tables from bench result files: ./summarize.sh ../results/*.json
set -euo pipefail

for result_file in "$@"; do
	jq -r '
		def mib: . / 1048576 | floor;
		def pct: . * 10 | round / 10;
		def memory_metric: if (.pss.total // 0) > 0 then .pss else .rss end;
		"## \(.label)  (\(.webviewEnv.userAgent))",
		"",
		"webGl: \(.webviewEnv.webGl), idle animation frame p50 \(.webviewEnv.idleAnimationFrameMs.p50) ms, pop-out open to first draw: \(.webviewEnv.popoutOpenToFirstDrawMs | join(", ")) ms",
		"",
		"| Phase | CPU total % | webview % | app % | draw p95 ms | frame p95 ms | frames > 50 ms | missed | latency p50/p99 ms |",
		"|---|---|---|---|---|---|---|---|---|",
		(.results[] | select(.kind == "phase") |
			"| \(.name) | \(.cpuPercent.total | pct) | \(([.cpuPercent.byRole | to_entries[] | select(.key != "app") | .value] | add // 0) | pct) | \(.cpuPercent.byRole.app // 0 | pct) | \(.js.drawTimeMs.p95 // "-") | \(.js.animationFrameIntervalMs.p95 // "-") | \(.js.longAnimationFramesOver50ms // "-") | \(.js.missedFrames // "-") | \(.js.deliveryLatencyMs.p50 // "-" | if type == "number" then pct else . end)/\(.js.deliveryLatencyMs.p99 // "-" | if type == "number" then pct else . end) |"),
		"",
		"| Memory snapshot | windows | metric | total MiB | by role MiB | processes |",
		"|---|---|---|---|---|---|",
		(.results[] | select(.kind == "memory") |
			"| \(.tag) | \(.windows) | \(if (.pss.total // 0) > 0 then "PSS" else "RSS" end) | \(memory_metric.total | mib) | \(memory_metric.byRole | to_entries | map("\(.key) \(.value | mib)") | join(", ")) | \(.processes | length) |"),
		""
	' "$result_file"
done
