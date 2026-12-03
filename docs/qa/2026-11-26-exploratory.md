# Exploratory QA of `bbx` 0.1.0, 2026-11-26

Black-box testing of the release build of `main` (HEAD `466b0b3`) through a PTY. No product code was changed.
All runs used a fresh `BBX_DATA_DIR` and a throwaway `HOME`; a few used the real `~/.bashrc` read-only.

Drivers: `scripts/qa/` (`ptydrv.py` is the shared PTY harness; run `python3 scripts/qa/tNN_*.py` from the repo root,
or `python3 scripts/qa/t02_signals.py <scenario>`). They test `target/release/bbx`; set `BBX=/path/to/bbx` to test another build.
`t07_cli.sh` covers help/typo/exit codes, `t10_big.py` the 50 MB output, `t11_misc.py` exit codes, escaping, long session.

## Findings

| ID | Severity | Summary |
|---|---|---|
| QA-01 | major | Ctrl-D at the prompt records a phantom, never-finished copy of the previous command (fixed 2026-12-03, `PS0` flag, ADR 002) |
| QA-02 | major | `PROMPT_COMMAND` or `DEBUG` trap changed inside the session silently breaks recording, sometimes with wrong data |
| QA-03 | minor | A command line over about 64 KiB is not recorded, and the marker (with the secret nonce) leaks into `output.raw` |
| QA-04 | minor | `bbx` panics (exit 101) when its stderr is unwritable, e.g. when the terminal goes away |
| QA-05 | minor | `exec bash` silently ends recording of commands, without warning |
| QA-06 | minor | `--track-files` stores a sensitive file's content when it is copied under a harmless name |
| QA-07 | minor | One garbage line in the middle of `events.jsonl` makes `bbx report` fail completely (fixed 2026-12-03: skipped with a warning) |
| QA-08 | cosmetic | Empty title gives an empty `# ` heading; the 3.7 ms overhead claim in `features.md` is stale |

### QA-01 (major): Ctrl-D records a phantom command

Repro, by hand: `bbx start x`, type `echo ok`, Enter, then Ctrl-D at the prompt; `bbx report last`.
Scripted: `python3 scripts/qa/t12_ctrld.py`.

- Expected (`features.md`: "`exit 3` / Ctrl-D: session ends"): 1 command, `echo ok`, then `session_end`.
- Actual: the last command appears twice and the second one never finished. A session where Ctrl-D is the very first
  key records the hook's own text `[[ -n ${__bbx_ack-} ]]` as a user command (the last line of the generated rcfile).

```
{"seq":1,"type":"command_start","cmd":"echo ok",...}
{"seq":2,"type":"command","start_seq":1,"cmd":"echo ok","exit_code":0,...}
{"seq":3,"type":"command_start","cmd":"echo ok",...}        <- phantom
{"seq":4,"type":"session_end","exit_code":0}
```
Report: `- 2 commands: 1 ok, 1 never finished.`, a "never finished" row in the timeline, and an "Open questions" entry
"`echo ok` never finished: did it hang...". `bbx list` shows CMDS 2. "How to reproduce" is correct.
Fresh session + Ctrl-D: `- 1 command: 1 never finished.` for `[[ -n ${__bbx_ack-} ]]`. Same after a Ctrl-C at the first prompt.

Cause (from reading `assets/hooks/bash.sh`): on EOF bash runs the EXIT trap. The DEBUG trap fires for the trap's own
commands while `__bbx_armed` is still 1, so `__bbx_preexec` sends a start marker using the stale `$BASH_COMMAND`
(history does not match, so it falls back to `$BASH_COMMAND`). `__bbx_on_exit` then sees a `$BASH_COMMAND` that is not `exit`
and does not close it. `exit` typed at the prompt is fine because it is a real command. Ctrl-D is the common way to leave a shell.

### QA-02 (major): hook-breaking changes inside the session

Repro: `python3 scripts/qa/t05_hooks.py`. In a recorded session type each line, then `echo MARK1`, `false`, `echo MARK2`, `exit`:

| Typed in the session | Commands recorded (of 3) |
|---|---|
| (baseline) | 3 |
| `PROMPT_COMMAND='echo pc'` | 0 |
| `PROMPT_COMMAND="$PROMPT_COMMAND;echo pc"` | 0, and wrong data (below) |
| `trap 'true' DEBUG` | 0 |
| `PROMPT_COMMAND='echo pc;'"$PROMPT_COMMAND"`, `trap ... EXIT`, `set -T`, `shopt -s extdebug`, `bash -i` inside, sourcing a script with `set -e` | 3 |
| the same overwrite done in `~/.bashrc` (loaded before the hooks) | 3 |

- The overwrite and DEBUG cases give no warning: `bbx report` exits 0 and says "Nothing failed". The command that
  broke the hook is itself recorded with a made-up result (`PROMPT_COMMAND='echo pc'` shows `exit 1`, "1 failed",
  though it succeeded; the report counts only that command).
- The append case (`PROMPT_COMMAND="$PROMPT_COMMAND;echo pc"`, a common idiom) is the worst: `echo pc` now runs after `__bbx_arm`,
  so every later command is recorded as `echo pc`, with the typed command's output and a shifted exit code:

```
| 2 | 23:37:37 | 0.0s | ok     | `echo pc` |      (user typed: echo MARK1)
| 3 | 23:37:37 | 0.0s | exit 1 | `echo pc` |      (user typed: false)
```
and "How to reproduce" would replay `echo pc`. `features.md` lists "Tools that rewrite `PROMPT_COMMAND` ... not tested yet"; this is the
result. Suggestion: detect at the next prompt that `__bbx_precmd` is no longer first/last and warn (marker or `bbx: warning` in the report).

### QA-03 (minor): command line over 64 KiB is dropped

Repro: `python3 scripts/qa/t02_signals.py long_line` (200000 chars), or type `echo ` followed by 70000 `y`.

- Expected: the command is recorded (verbatim, as for Unicode and heredocs).
- Actual: `events.jsonl` gets two `marker_error` events (`marker longer than 65536 bytes`, then `command end without a command start`)
  and no command. The report does warn ("2 shell-integration marker(s) could not be read"). Later commands are fine.
- Also: the raw marker, including the secret nonce (`ESC ] 6973;<nonce>;C;...`), is given back to the output and is in `output.raw`
  (`grep -c 6973 output.raw` gives 1), against the claim that markers never appear there. Escaping control characters
  (`\x01` is 4 bytes) lowers the real limit. Pasting a big script or a base64 blob can hit it.

### QA-04 (minor): panic when stderr cannot be written

Repro: `python3 scripts/qa/t02_signals.py close_master` (driver closes the PTY master during `sleep 60`) gives bbx exit 101.
Minimal: `python3 scripts/qa/t13_stderr_full.py` runs `bbx start x` with stderr on `/dev/full`: exit 101 before any prompt.

- Cause: `eprintln!` (`src/recorder/mod.rs:121,173`) panics on a write error. With a vanished terminal, `session_end` is written first,
  so the data is fine, but bbx exits 101 (Rust panic) instead of 1 and the last "session saved" line is lost.
  When stderr goes to a file (`t03_master_close.py`) bbx exits 1 within 2 s, prints "session saved", and kills the foreground `sleep`.
- Suggested: use `writeln!(io::stderr(), ...)` and ignore the error.

### QA-05 (minor): `exec bash` stops recording silently

Repro: `python3 scripts/qa/t02_signals.py exec_bash`: `echo before`, `exec bash`, then `exit`.
The new bash has no hooks, so nothing after is recorded; `exec bash` stays "never finished" and there is no warning in the report.
(`exec sleep 1` ends the shell and is handled.) Users do `exec bash` after editing `.bashrc`. Worth a limitation line or a hook re-install.

### QA-06 (minor): sensitive content under another name

Repro: `python3 scripts/qa/t09_secret_copy.py` (`bbx start --track-files`).
After `echo 'FAKE-PRIVATE-KEY-MATERIAL-123' > .ssh/id_rsa` (correctly skipped as `not_a_file`/sensitive), then
`cp .ssh/id_rsa backup_copy.txt`, `cat .ssh/id_rsa > catted.txt`, `sed 's/a/b/' .ssh/id_rsa > sedded.txt`, the content is in `diffs/3.diff`, `5.diff`, `7.diff`.
The sensitive-name list works on the destination name only. Redaction (M4) is the planned answer; until then this is worth a line in "Known limitations". (Output typed to a hidden `read -s` prompt is not in `output.raw`: OK.)

### QA-07 (minor): a bad line in the middle of `events.jsonl`

Repro (after any recorded session; `D` is the data dir):
`cp -r $D/sessions/<id> $D/sessions/bad; sed -i '3s/.*/garbage/' $D/sessions/bad/events.jsonl; BBX_DATA_DIR=$D bbx report bad; echo $?`

| Damage | `bbx list` | `bbx report` |
|---|---|---|
| last line truncated | 3 commands | works |
| unknown event type | 11 commands | works |
| empty file | 0 | works |
| garbage line mid-file | `?` | `Error: ...events.jsonl:3: invalid event: expected ident at line 1 column 2`, exit 1 |
| field of the wrong type | `?` | `invalid type: string "zero", expected i32`, exit 1 |
| `meta.json` missing | `(meta.json unreadable)` | `Error: reading .../meta.json  Caused by: No such file`, exit 1 |
| `events.jsonl` missing | `?` | same style, exit 1 |

"Never lose data" suggests skipping and flagging a bad line (as for the last line) so the rest still produces a report. Errors are clear and exit codes sane.

### QA-08 (cosmetic)

- `bbx start ""` or `bbx start "   "`: folder `<ts>-session`, report heading is an empty `# `. Emoji, CJK and a 20-char title are fine; very long titles are truncated in the folder name.
- `features.md` says overhead per command is "~3.7 ms vs 0.4 ms"; measured now 1.0 ms vs 0.08 ms (see Performance).
- `bbx start -rf` or `bbx start --track-files` (title looks like an option) is rejected by clap; the tip suggests `--`. Expected, noted for completeness.

## Not reproduced (checked and dropped)

- **First character lost after a resize storm** (`stty size` recorded as `tty size`): seen once during the original run while the machine was
  swapping under 5 parallel builds. 0 of 66 later tries lost a character (`t14_resize_typed.py`: plain `bash -i` and bbx, 0/1/300 resizes, 10 each;
  `t02 resize_storm` 6 times). Driver/load race, not bbx.
- **`logout` hangs the session** (`t11`): bash itself refuses it in a non-login shell (`bash: logout: not login shell: use 'exit'`), so the shell stays up. Driver error.
- **bbx lingers after the PTY master closes / leftover processes** (`t03`, `t02 kill9_bbx`): bbx exits within 2 s (status 1), and the foreground `sleep` is gone.
  Leftover `bbx start` and `sleep 61` seen earlier came from earlier broken versions of the driver. After `kill -9` of bbx the child `sleep` also ends once its terminal goes away.

## Claims verified

- Commands, `cwd`, exit codes, times: `echo hi; false` = 1, `ls /nonexistent` = 2, pipelines, `&&`/`||`/`;`, aliases, functions, heredocs, Unicode and emoji commands and titles, tabs and `\r` in output.
- Odd escaping (`;`, backslash, `\x01`, `\e]0;title\a`, quotes, comments, `{ ...; }`, `for`, `if`) is stored verbatim.
- Ctrl-C at the prompt (nothing recorded) and mid-command (130); Ctrl-Z then `fg`/`bg` (148, session continues); `kill -9 $$` and `set -e` end the session; `exec sleep 1`.
- Exit status: `exit 3` gives bbx exit 3, `false; exit` gives 1.
- SIGTERM and SIGHUP to bbx during `sleep 60`: `session_end` written, command kept as never finished. SIGKILL: log readable up to that point, `list` shows `unfinished`, report adds a warning.
- Closing the PTY master during a command: `session_end` written (but see QA-04).
- `unset -f` of hook functions, `PROMPT_COMMAND=` cleared, `trap ... DEBUG` (see QA-02), `HISTCONTROL=ignoreboth`, `set +o history`, `HISTSIZE=0`, `set -o vi`: the shell keeps working. Forged OSC (`133;A`, wrong-nonce `6973`) is not mistaken for a marker.
- Full-screen: `less`, `vi`, `top -n1`, `nano`, `watch` + Ctrl-C, `dd status=progress`, `curl -#`, `clear` all recorded; the report notes full-screen programs instead of dumping them.
- NUL bytes and `head -c 20000 /dev/urandom` do not break recording or the report. Output without trailing newline is handled.
- 50 MB output (`t10_big.py`): 7.8 MB/s through the PTY, bbx peak VmRSS 3.7 MB, `output.raw` 53.7 MB, `bbx report` in 0.2 s (peak RSS 59.6 MB), 1.9 KB report with "[... 44 MiB of output not read for the report ...]".
- Two sessions in parallel in different PTYs: separate folders, no mixing. Same title 4 times: `-`, `-2`, `-3`, `-4` suffixes.
- Nested `bbx start`: `Error: already recording session ...; nested recordings aren't supported`, exit 1.
- Storage: read-only data dir gives a clear error, exit 1, no panic; deleting the session folder mid-recording gives a warning and the shell survives; `ulimit -f 20` gives "recording may be incomplete: writing output.raw: File too large" and the shell survives.
- A `~/.bashrc` that exits during startup ends cleanly (bbx exit 1, 1 event). The real `~/.bashrc` (prompt integration, `. ~/.bashrc` in session) records correctly and no marker text reaches the screen.
- CLI: `--help`, `-V`, no args (help, exit 2), typos (`strat` suggests `start`), missing args, unknown id, `report last` with no sessions, path-like id `../../etc` (refused), `--llm` bad value; `report last` works. Exit codes: 2 for usage, 1 for runtime errors. Help text matches behaviour.
- Performance (`scripts/measure-latency.py`, 200 runs): Enter to next prompt, median 1.00 ms (p95 1.09) in bbx vs 0.08 ms plain bash; `--track-files` 1.03 ms; with a file write 1.20 ms vs 0.15 ms.
  Startup to first prompt 7 ms. 1500 commands in 1.7 s with bbx RSS 3.50 MB to 3.52 MB (no growth); 1500-command report in 0.01 s (190 KB); `bbx list` 6 ms.
