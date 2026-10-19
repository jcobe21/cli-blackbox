#!/usr/bin/env python3
"""Measures how much bbx slows down each command at the prompt.

Types `true` + Enter many times, in plain bash and inside `bbx start`, and
reports the time from Enter to the next prompt. Sessions are written to a
temporary directory; your own ~/.bashrc is not loaded.

Usage: scripts/measure-latency.py [path/to/bbx]
(default: the musl release build; run `scripts/check.sh --release` first)
"""

import os
import pty
import select
import statistics
import sys
import tempfile
import time

RUNS = 200
PROMPT = b"PROMPT> "


def measure(argv, tmp):
    env = dict(os.environ, BBX_DATA_DIR=tmp, SHELL="/bin/bash", HOME=tmp, PS1=PROMPT.decode())
    env.pop("BBX_SESSION_ID", None)
    env.pop("PROMPT_COMMAND", None)
    pid, fd = pty.fork()
    if pid == 0:
        os.execvpe(argv[0], argv, env)
    seen = b""

    def wait_for_prompts(count):
        nonlocal seen
        while seen.count(PROMPT) < count:
            select.select([fd], [], [], 1)
            seen += os.read(fd, 65536)

    wait_for_prompts(1)
    times = []
    for i in range(RUNS):
        start = time.perf_counter()
        os.write(fd, b"true\r")
        wait_for_prompts(i + 2)
        times.append((time.perf_counter() - start) * 1000)
    os.write(fd, b"exit\r")
    os.waitpid(pid, 0)
    times.sort()
    return statistics.median(times), times[int(RUNS * 0.95)]


def main():
    repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    default = os.path.join(repo, "target/x86_64-unknown-linux-musl/release/bbx")
    bbx = sys.argv[1] if len(sys.argv) > 1 else default
    with tempfile.TemporaryDirectory() as tmp:
        for label, argv in [("plain bash", ["bash", "--norc", "-i"]), ("inside bbx", [bbx, "start", "latency"])]:
            median, p95 = measure(argv, tmp)
            print(f"{label}: median {median:.2f} ms, p95 {p95:.2f} ms (Enter -> next prompt, {RUNS} runs)")


if __name__ == "__main__":
    main()
