# Testing

How `bbx` is tested, what the tests cover, and the checks still done by hand.

## Running the tests

```bash
scripts/check.sh             # formatting, clippy (warnings = errors), all tests
scripts/check.sh --release   # + the static musl binary
scripts/measure-latency.py   # overhead per command vs plain bash (after --release)
```

A change is done only when `scripts/check.sh` passes. Snapshot files live in
`src/snapshots/`; after an intended change, review the new `.snap.new` files
(or run with `INSTA_UPDATE=always` and review the diff) before committing.

## Strategy

| Layer | Where | How |
|---|---|---|
| Pure logic (marker scanner, command tracker, store, list rendering) | unit tests in `src/` | Fed byte by byte; event logs compared against **snapshots** with a fake clock, so they are exact. |
| Command-line surface | `tests/cli.rs` | `assert_cmd`: help, version, refusals, `bbx list`. |
| Real recording | `tests/record.rs` | Runs the real `bbx start` in a pseudo-terminal and "types" into it like a user. Each test has its own temporary `HOME` and data dir, so the developer's `~/.bashrc` and sessions are never used. |
| Edge cases and feel | exploratory scripts, by hand | See below. Findings become automated tests. |

Two rules that keep the end-to-end tests reliable:

- Wait for **events or prompts**, never for fixed times.
- Act like a person around Ctrl-C: wait for the prompt first. The terminal itself
  discards keys typed after Ctrl-C until the next prompt (standard behaviour,
  not specific to `bbx`).

## Inventory (50 tests, 2026-10-20)

**Unit (28)**
- `store` (11): microsecond UTC timestamps, event log matches the schema example
  (snapshot), never overwrites, round trip, tolerates unknown types and a cut-off
  last line, rejects corruption in the middle, atomic `meta.json`, safe slugs,
  unique ids within one second, missing dir.
- `parser` (9): output/marker split (snapshot), **same result for every possible
  split point** of the stream, foreign escape sequences pass through, broken /
  unterminated / oversized markers, unescaping, command pairing with exact byte
  ranges (snapshot), out-of-order markers (snapshot).
- `recorder` (4): random nonce, rcfile order, OSC number shared with the hooks,
  bash detection.
- `cli` (2), `view` (3): includes "the closing `exit` isn't counted".

**CLI (8):** help, version, missing subcommand, stubs, invalid LLM provider,
refusal without a terminal (creates nothing), empty list, damaged session listed.

**End-to-end recording (13):** commands + exit codes + output; hidden-from-history
commands; nested `bbx start` refused; Ctrl-C (130) then continue; user's
`PROMPT_COMMAND` string + `DEBUG`/`EXIT` traps + `$?` preserved; array
`PROMPT_COMMAND`; `bbx list` after a recording; SIGTERM ends cleanly with the
running command left unfinished; empty and cancelled lines aren't commands;
function definitions and subshells; heredoc + Unicode; background job doesn't
hold the session open; `kill -9` leaves a readable "unfinished" session; non-bash
shell refused; nested session refused before creating anything.

Stability: the full suite passed 10 times in a row, and 3 copies ran at the same
time without failures.

## Exploratory checks (2026-10-19)

Scripted with Python's `pty` module against the real binary.

| Scenario | Result |
|---|---|
| Real `~/.bashrc` + Fedora `/etc/bashrc` | Works, markers never leak |
| `less /etc/os-release`, `q` · `vi -u NONE`, `:q` | Work, exit cleanly |
| Resize 30×100 → 40×120 | Shell sees the new size |
| SIGTERM and SIGHUP during `sleep 60` | Terminal back to normal mode, `session_end` written |
| `seq 1 700000` (5.4 MB) | All bytes on screen and in `output.raw` |
| 3 KB of `/dev/urandom` | No crash, no false markers |
| Pipelines, aliases, functions | Correct text and exit codes |
| Odd title `../../etc/passwd; rm -rf /` | Folder `…-etc-passwd-rm-rf` |
| Overhead per command | 3.6 ms median vs 0.4 ms plain bash |

**Bugs found this way and fixed:**
1. A command killed by a signal was recorded as finished with exit code 0.
   Now left as "never finished" (ADR 001/002).
2. An empty line or Ctrl-C at the prompt created phantom commands
   (`__bbx_precmd`, or a stale entry from the history file).
3. Fixing 2 exposed that function definitions and `( … )` subshells never trigger
   bash's `DEBUG` trap; they are now detected at the next prompt.

## Manual checklist (M1 exit criterion)

Still to be done by a person, in a real terminal window:

- [x] `bbx start "manual test"` shows your usual prompt and colors (2026-10-20)
- [ ] Tab completion, arrow keys, Ctrl-R history search behave as usual
- [ ] `vim` (or `vi`) and `less` open, scroll and quit normally (`nano` ✓ 2026-10-20)
- [ ] Resize the window while in `less`: it redraws correctly
- [ ] Ctrl-C stops `sleep 100`; the shell continues
- [x] `exit`, then `bbx list` shows the session with the right number of commands
  (2026-10-20, after the count fix `dc313a2`)
- [ ] Over SSH: start a session, close the connection, log back in, `bbx list` shows it

### Manual run, 2026-10-20

GNOME Terminal, release musl binary, 13 min 30 s: `ls`, `nano CLAUDE.md`,
`cd`/`ls`, `sudo dnf upgrade` (12 min, 4.4 MB of output, password typed), `exit`.
All 8 commands recorded with correct folder, times and exit codes; the password
is not in `output.raw`. Found: `exit` was counted as a command (fixed), progress
bars make output large, Fedora's `OSC 3008` sequences put `machineid`/`bootid`
in `output.raw` (for M4). Details in the
[development log](development-log.md).

## Not tested yet

- A disk filling up during a recording (the code warns at the end; no test).
- Prompt frameworks that rewrite `PROMPT_COMMAND` (bash-preexec, starship).
- Older bash versions (4.x) as found on long-term-support servers.
