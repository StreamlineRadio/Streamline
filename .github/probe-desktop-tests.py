"""Temporary: finds the desktop test that never ends on macOS."""

import json
import os
import resource
import subprocess
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CRATE = ROOT / "apps/desktop/src-tauri"


def test_binary():
    build = subprocess.run(
        ["cargo", "test", "-p", "streamline", "--bin", "streamline", "--locked", "--no-run", "--message-format=json"],
        cwd=ROOT, stdout=subprocess.PIPE, check=True, text=True,
    )
    for line in build.stdout.splitlines():
        message = json.loads(line)
        if message.get("executable") and message.get("profile", {}).get("test"):
            return message["executable"]
    raise SystemExit("no test binary")


def threads_of(pid):
    """Per thread: its priority and its share of a core, from `ps -M`."""
    listed = subprocess.run(["ps", "-M", "-p", str(pid)], stdout=subprocess.PIPE, text=True).stdout.splitlines()[1:]
    found = []
    for line in listed:
        for index, column in enumerate(line.split()):
            if column.rstrip("TRSB").isdigit() and index >= 2 and "." in line.split()[index - 2]:
                found.append((int(column.rstrip("TRSB")), float(line.split()[index - 2])))
                break
    return found


def summary(threads):
    high = [cpu for priority, cpu in threads if priority > 60]
    return f"{len(threads)} threads, {len(high)} above priority 60 that use {sum(high):.0f}% of a core"


def run(arguments, wall_limit, cpu_limit, environment=None, watch=False):
    """Runs the tests in their own process. A wall clock limit kills it from here; the kernel
    ends it at the CPU limit, also when nothing at normal priority gets a turn."""
    output = ROOT / "target/probe-output.txt"
    started = time.monotonic()
    longest_wait = 0.0
    with output.open("w") as sink:
        process = subprocess.Popen(
            [BINARY, *arguments, "--nocapture"], cwd=CRATE, stdout=sink, stderr=subprocess.STDOUT,
            env={**os.environ, **(environment or {})},
            preexec_fn=lambda: resource.setrlimit(resource.RLIMIT_CPU, (cpu_limit, cpu_limit + 5)),
        )
        ended = None
        next_look = 10.0
        while process.poll() is None:
            before = time.monotonic()
            time.sleep(0.02)
            longest_wait = max(longest_wait, time.monotonic() - before - 0.02)
            elapsed = time.monotonic() - started
            if watch and elapsed > next_look:
                next_look = elapsed + 15
                print(f"    at {elapsed:.0f} s: {summary(threads_of(process.pid))}", flush=True)
            if elapsed > wall_limit:
                print(f"    at the limit: {summary(threads_of(process.pid))}", flush=True)
                sample = subprocess.Popen(["/usr/bin/sample", str(process.pid), "2", "-file", str(ROOT / "target/probe-sample.txt")], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                try:
                    sample.wait(30)
                except subprocess.TimeoutExpired:
                    sample.kill()
                process.kill()
                ended = "KILLED AT THE WALL LIMIT"
                break
        code = process.wait()
    text = output.read_text(errors="replace")
    return ended or f"exit {code}", time.monotonic() - started, longest_wait, text


def report(title, arguments, wall_limit, cpu_limit, environment=None):
    print(f"== {title}", flush=True)
    ended, seconds, longest_wait, text = run(arguments, wall_limit, cpu_limit, environment, watch=True)
    lines = text.splitlines()
    done = sum(1 for line in lines if line.rstrip().endswith("... ok") or line.strip() == "ok")
    print(f"    {ended} after {seconds:.0f} s, {done} tests ok, the probe itself waited up to {longest_wait * 1000:.0f} ms for a turn")
    for line in [line for line in lines if "test result" in line or "running for over" in line or "panicked" in line or "FAILED" in line][:20]:
        print("    |", line)
    if not ended.startswith("exit 0"):
        print("    last lines:")
        for line in lines[-12:]:
            print("    >", line)
        stacks = ROOT / "target/probe-sample.txt"
        if stacks.exists():
            print("\n".join(stacks.read_text(errors="replace").splitlines()[:260]))
            stacks.unlink()
    print(flush=True)


BINARY = test_binary()
print("cores:", os.cpu_count(), flush=True)

listed = subprocess.run([BINARY, "--list"], cwd=CRATE, stdout=subprocess.PIPE, text=True, check=True).stdout
tests = [line.removesuffix(": test") for line in listed.splitlines() if line.endswith(": test")]
print(f"== each of the {len(tests)} tests in its own process, one thread, 45 s each", flush=True)
bad = 0
begin = time.monotonic()
for test in tests:
    ended, seconds, longest_wait, text = run(["--exact", test, "--test-threads=1"], 45, 90)
    if ended != "exit 0" or seconds > 15:
        bad += 1
        print(f"    {test}: {ended} after {seconds:.0f} s", flush=True)
        for line in text.splitlines()[-8:]:
            print("    >", line)
        if bad > 8:
            break
print(f"    {bad} that failed, were killed or took over 15 s; {time.monotonic() - begin:.0f} s in all\n", flush=True)

stop = {"STREAMLINE_PROBE_STOP_ENGINE": "1"}
report("the encoder tests in one process, one thread, engines stopped", ["encoders::tests::", "--test-threads=1"], 150, 400, stop)
report("the encoder tests in one process, one thread, engines left running", ["encoders::tests::", "--test-threads=1"], 150, 400)
report("the whole crate as in cargo test, engines stopped", [], 240, 700, stop)
report("the whole crate as in cargo test, engines left running", [], 240, 700)
