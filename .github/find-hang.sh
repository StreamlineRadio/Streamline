#!/bin/bash
# Temporary. Runs commands that may hang for good, also after a kill -9: each one detached, with its output in a file,
# so this script always ends.
out=/tmp/hang
mkdir -p $out

# limited <seconds> <name> <command...>
limited() {
  local seconds=$1 name=$2; shift 2
  # Without the tracking id the runner doesn't wait for what is left of it at the end of the job.
  RUNNER_TRACKING_ID='' nohup "$@" > "$out/$name.txt" 2>&1 < /dev/null &
  local pid=$!
  for _ in $(seq $((seconds * 5))); do
    if ! kill -0 $pid 2>/dev/null; then
      wait $pid; local code=$?
      echo "$name: ended with $code" | tee -a $out/summary.txt
      return $code
    fi
    sleep 0.2
  done
  echo "$name: STILL RUNS after $seconds s" | tee -a $out/summary.txt
  if [ "$name" != ps ] && [ "$name" != stacks ]; then
    limited 10 ps ps -M -o pid,stat,wchan,command -p $pid; cat $out/ps.txt | tee -a $out/summary.txt
    limited 25 stacks sudo spindump $pid 1 50 -stdout; cp $out/stacks.txt "$out/$name-stacks.txt"
  fi
  sudo kill -9 $pid; sleep 3
  kill -0 $pid 2>/dev/null && echo "$name: SURVIVES kill -9" | tee -a $out/summary.txt
  return 1
}

case $1 in
  pipes)
    tests=$(cargo test -p streamline-media --lib --locked --no-run --message-format=json | jq -r 'select(.executable != null) | .executable' | tail -1)
    failed=0
    for name in $("$tests" --list 2>/dev/null | grep -E "pipe|song_file" | sed 's/: test$//'); do
      limited 25 "${name##*::}" "$tests" --exact "$name" --nocapture || failed=1
    done
    limited 90 all_media_tests "$tests" || failed=1
    exit $failed ;;
  workspace)
    limited 900 workspace cargo test --workspace --locked --no-fail-fast; code=$?
    grep -E "^test result|FAILED|panicked|running for over" $out/workspace.txt; exit $code ;;
  probe)
    for reader in sleep poll; do for ending in close cancel; do
      limited 12 "probe-$reader-$ending" python3 .github/pipe-probe.py $reader $ending
    done; done
    exit 0 ;;
esac
