# Testing

How `bbx` is tested, what the tests cover, and the checks still done by hand.

## Running the tests

```bash
scripts/check.sh             # formatting, clippy (warnings = errors), all tests
scripts/check.sh --release   # + the static musl binary
scripts/measure-latency.py   # overhead per command vs plain bash (after --release)
```

Property tests (`proptest`, 256 cases each by default) run with the rest;
[testing-properties.md](testing-properties.md) lists them:

```bash
cargo test prop_tests                        # only the property tests (seconds)
PROPTEST_CASES=4000 cargo test prop_tests    # deep pass, before releases
cargo test -- --ignored                      # known bugs kept as failing tests
```

A change is done only when `scripts/check.sh` passes. Snapshot files live in
`src/snapshots/`, `src/recorder/snapshots/` and `src/report/snapshots/`; after an intended change, review the new `.snap.new` files
(or run with `INSTA_UPDATE=always` and review the diff) before committing.

## Strategy

| Layer | Where | How |
|---|---|---|
| Pure logic (marker scanner, command tracker, store, list rendering, report) | unit tests in `src/` | Fed byte by byte; event logs compared against **snapshots** with a fake clock, so they are exact. |
| Command-line surface | `tests/cli.rs` | `assert_cmd`: help, version, refusals, `bbx list`, `report`, `report --llm` against a fake LLM server. |
| LLM providers | `src/report/llm.rs`, `src/report/providers/` | Request and response shapes as pure functions; the HTTP path against a fake server on 127.0.0.1 (`std::net::TcpListener` in a thread). No test uses a network or a real API key. |
| Real recording | `tests/record.rs` | Runs the real `bbx start` in a pseudo-terminal and "types" into it like a user. Each test has its own temporary `HOME` and data dir, so the developer's `~/.bashrc`, `~/.zshrc` and sessions are never used. Tests that hold for both shells run once with bash and once with zsh (`for_each_shell`); a shell that isn't installed is skipped with a note. `VTE_VERSION` is removed so Fedora's `/etc/zshrc` doesn't add VTE's prompt hooks. |
| Edge cases and feel | exploratory scripts, by hand | See below. Findings become automated tests. |

Two rules that keep the end-to-end tests reliable:

- Wait for **events or prompts**, never for fixed times.
- Act like a person around Ctrl-C: wait for the prompt first. The terminal itself
  discards keys typed after Ctrl-C until the next prompt (standard behaviour,
  not specific to `bbx`).

## Count

**2026-12-27, after `bbx context` / `bbx share` (ADR 011) and the fixes from
checking it: 384 tests** (306 unit, 39 CLI, 39 end-to-end), none ignored. Run the end-to-end tests with a
real `TERM` (not `dumb`): zsh hides `RPROMPT` on a dumb terminal, and
`zsh_keeps_the_users_hooks_and_prompt` checks it.

2026-12-10, after the pre-release QA pass (zsh, bash and macOS, `bbx import`): 348 tests
(273 unit, 39 CLI, 36 end-to-end, 19 of which run once per shell), none ignored.
On 2026-12-04 (zsh, macOS and `bbx import` merged): 340 (269 unit, 39 CLI, 32 end-to-end).
Before them: 300 (237 unit, 36 CLI, 27 end-to-end). The inventory below is the one
from 2026-10-21; what the test pass of 2026-11-27, the fixes of 2026-12-03, M5, zsh,
old bash and `bbx import` added is listed after it.

## Inventory (104 tests, 2026-10-21)

**Unit (76)**
- `store` (11): microsecond UTC timestamps, event log matches the schema example
  (snapshot), never overwrites, round trip, tolerates unknown types and a cut-off
  last line, rejects corruption in the middle (skipped since 2026-12-03), atomic `meta.json`, safe slugs,
  unique ids within one second, missing dir.
- `parser` (9): output/marker split (snapshot), **same result for every possible
  split point** of the stream, foreign escape sequences pass through, broken /
  unterminated / oversized markers, unescaping, command pairing with exact byte
  ranges (snapshot), out-of-order markers (snapshot).
- `files` (15): which words of a command line are files (arguments, quotes,
  escapes, `~`, command boundaries, assignments, reserved words, redirections,
  file descriptors, here-documents, comments, cap and duplicates), what only the
  shell can expand, the sensitive-file list (22 positive, 6 negative paths),
  symlinks to sensitive files, folder must exist; before/after comparison for
  modified (diff snapshot), created (diff snapshot), deleted, unchanged, touched,
  binary, non-UTF-8, sensitive, too large, folders.
- `recorder` (8): random nonce, rcfile order, OSC number shared with the hooks,
  bash detection, answer-pipe path quoted for bash, the pipe is a 0600 FIFO and is
  removed; one diff file per command; commands without files cost nothing.
- `cli` (4): definition valid, `--llm`, `--track-files`, **help texts** (5
  snapshots: `-h`, `--help`, `start -h`, `start --help`, `list --help`).
- `view` (3): includes "the closing `exit` isn't counted".
- `report::clean` (14): colours, titles and `OSC 3008` dropped; `\r` progress;
  dnf-style cursor-up + erase-below redraws; erase line, backspace, tabs, column
  moves, delete/insert/erase characters; `clear` comes out empty; `nano`'s real
  start/end sequence (full-screen, left out) and text around a full-screen
  program kept; terminal-setting sequences and DCS strings; blank-line trimming;
  invalid UTF-8; broken sequences don't swallow text.
- `report::compact` (11): short output whole; similar runs (`ping`, padded
  `[  9%]`/`[ 10%]`, lines differing only in quotes, but not problem lines); blank runs; head + problem lines with context + tail with
  exact skip counts; longer tail for failures; only the first 15 problem lines;
  collapsed runs counted in skips; problem words ignore case.
- `report::template` (5): **full report snapshot** (every section: failure,
  note, attachment, full-screen editor with diff, Ctrl-C, never finished,
  warning, reproduce script with `patch`), empty session without tracking
  (snapshot), Markdown/shell escaping (backticks, `|`, quotes, long and
  multi-line commands); **retries and untracked file commands** (snapshot shaped
  like the 2026-10-21 SEMP session: retry linking, "Files touched", `cd x && rm y`
  kept in the reproduce script); program and file-action detection.

**CLI (12):** help (including "the help guides the user": quick start, `--track-files`,
"Never read", `bbx help start`), version, missing subcommand, stubs, invalid LLM
provider, `report --llm` not implemented yet, `report` of an unknown session
points to `bbx list`, `report last` without sessions says how to record one, refusal without a terminal (creates nothing), empty list,
damaged session listed.

**End-to-end recording (17):** `bbx report` on a real recording (colour codes
gone, failure listed, closing `exit` left out); commands + exit codes + output; hidden-from-history
commands; nested `bbx start` refused; Ctrl-C (130) then continue; user's
`PROMPT_COMMAND` string + `DEBUG`/`EXIT` traps + `$?` preserved; array
`PROMPT_COMMAND`; `bbx list` after a recording; SIGTERM ends cleanly with the
running command left unfinished; empty and cancelled lines aren't commands;
function definitions and subshells; heredoc + Unicode; background job doesn't
hold the session open; `kill -9` leaves a readable "unfinished" session; non-bash
shell refused; nested session refused before creating anything.
**File tracking:** created / appended / `sed -i` / sensitive / untouched / deleted
in quick succession, `meta.json` flag, no secret in any diff, and **the saved diffs
recreate the file with GNU `patch`**; without the flag nothing is tracked and no
pipe exists; the pipe is removed at the end.

Stability: the full suite passed 10 times in a row, and 3 copies ran at the same
time without failures (re-checked 2026-10-21 with file tracking).

## QA and validation runs

Scripted black-box runs of the real binary through a PTY, with their drivers in
`scripts/qa/` (shared harness `ptydrv.py`; `BBX=target/debug/bbx` to test a debug
build):

- [2026-11-26 exploratory QA](qa/2026-11-26-exploratory.md): `t01`–`t14`.
- [2026-11-27 validation](qa/2026-11-27-validation.md): `v01_claims.py` (each
  documented claim), `v02_redaction.py` (false positives and negatives on a
  realistic session), `v03_robust.py` (Ctrl-C, Ctrl-D, vi/less, big output,
  `kill -9`, two sessions at once).

## Added 2026-11-27 (test pass after M4)

Closing the "known gaps" of the development log, and property tests for
redaction and for damaged session folders.

- **8 MiB bounded read** (`report`): through `load`, a 12 MiB output in the
  middle of `output.raw` comes out as its own head and tail (first and last
  line kept, neighbours' output not mixed in, gap "5 MiB" counted after cutting
  back to whole lines); exactly 8 MiB is read whole; a 9 MiB output without a
  line break is only the gap line; an unfinished command runs to the end. The
  M4 test `huge_output_cut_never_splits_a_secret` covers a token at the cuts.
- **Retry linking** (`template`): linked with each kind of result (worked,
  failed, Ctrl-C, never finished), `sudo` ignored, exactly 5 commands later is a
  retry and 6 is not (then nothing is said), "was not run again", Ctrl-C'd
  commands too. Known limit pinned by the test: by program name only (`gti` →
  `git` isn't linked, `git push` → `git pull` is).
- **Quotes in command lines** (`template`): `echo "a; rm b"`, `'x | mv a b'`,
  `a\; rm b`, quoted newlines and unclosed quotes are one command for "Files
  touched" and "How to reproduce" (a quoted `cd` no longer resets the folder).
  **Bug fixed** (`5d801f0`): the line was split at every `;`, `&`, `|`.
- **Session ids** (`store`, `tests/cli.rs`): `report`, `show`, `rm` and
  `note --session` agree on `last`, exact ids (also when a prefix of a `-2` id),
  unique prefixes; an ambiguous id fails everywhere with "matches 2 sessions"
  and changes nothing (`rm` checks all ids before deleting any).
- **Property tests**: redaction (idempotent, also on arbitrary text; a generated
  secret of every rule in random text never survives, also with closing
  punctuation and several at once; text without secrets is unchanged); any
  session folder (damaged `events.jsonl` lines, wrong types, huge numbers,
  extreme dates, junk `meta.json`/`output.raw`) through `read_events`, `bbx list`,
  `bbx show` and `bbx report`, redacted and not, never panics; problem lines
  survive trimming; quote-aware splitting; session id resolution.
  **Bug fixed** (`ddd18eb`): a valid date past year 9999 in UTC
  (`9999-12-31T23:59:59-01:00`) panicked in `read_events`, and a date at the end
  of the calendar panicked when shown in a local offset.
- **Flakiness**: `tests/record.rs` and `tests/cli.rs` each ran 5 times in a row,
  before and after these changes: no failures.

## Added 2026-12-03 (QA-01, QA-07, `last`)

- **Ctrl-D** (`tests/record.rs`): after a command, as the very first key and
  after a Ctrl-C at the prompt, the log holds only the commands typed (no
  phantom `command_start`) and `session_end` with bash's status (0, or 130
  after Ctrl-C); the report has no "never finished". SIGTERM while idle at the
  prompt leaves nothing unfinished, while SIGTERM during `sleep 60` still
  leaves exactly that command unfinished (ADR 001). The user's `PS0` (with
  `set -u`) still prints, also after changing it inside the session, and with
  `shopt -u promptvars` our part of `PS0` never shows. Each of the three
  phantom tests failed with the old hook.
- **Damaged lines** (`store`, `tests/cli.rs`): garbage, a field of the wrong
  type and `{}` in the middle are skipped with their line numbers; `show`,
  `show --cmd N` and `report` succeed with one warning on stderr
  (`2 damaged lines of events.jsonl were skipped (lines 3, 5)`), which the
  report repeats; an intact session warns about nothing.
- **Session order** (`store`): by `started_at` in `meta.json` across titles in
  one second and when an id looks older than it is; without `meta.json` by the
  id's time; a folder with neither first. `-10` after `-9` (the formerly
  ignored test).

## Added 2026-12-03 (M5, LLM write-up)

No test reaches a network or needs a real key: providers talk to a one-thread
HTTP server on 127.0.0.1 (`providers::fake_server` in unit tests, `fake_llm`
in `tests/cli.rs`), and Anthropic tests use the key `test-key-not-real`.

- **Prompt building** (`llm`, 15): the prompt for a sample session (snapshot:
  failure, note, editor with diff, retry, attachment, Ctrl-C, never finished,
  warning); every session field goes through the sanitizer, seen whole; session
  text can't close the `<session>` block; settings from flags, environment and
  defaults; plain http to a remote Anthropic URL refused; consent (yes, no,
  no terminal, `--yes`) and its summary; the write-up's frame (snapshot) and
  its cut-off note.
- **Trimming budget** (`llm`): a 30-command session with one failure at 14 000,
  9 000, 7 000, 4 000 and 3 200 characters: quiet output goes first, the
  failure keeps its full output, then its problem lines, then only its line in
  the timeline; quiet commands are dropped before the failure's output; the
  end is cut only as a last resort; never over the limit.
- **Redaction before sending**: secrets of 8 kinds planted in the title,
  folder, a recorder warning, a command line, output (a private key across
  lines), a note, a file path, a diff and an attachment never appear in the
  prompt, with either redaction scope, nor in `report-llm.md`, nor in the HTTP
  request body sent to Ollama or Anthropic. End to end through the binary:
  `report --llm ollama --no-redact` keeps the token in `report.md` and keeps it
  out of the request.
- **Providers** (`providers`, 12): Ollama and Anthropic round trips (method,
  path, headers `x-api-key`, `anthropic-version`, `anthropic-beta`, JSON body,
  no `temperature`); only text blocks kept; `max_tokens`/`length` marked as cut
  off; Ollama's context sized from the prompt; errors: Ollama not running
  (closed port), model not pulled, 500, 401 (key never shown), unknown model,
  529, refusal; a server that never answers times out in `--timeout`;
  `Debug` hides the key.
- **CLI** (`tests/cli.rs`, 6; `cli`, 1): write-up written and redacted; a
  failed request keeps `report.md` and exits 1; Anthropic without a key, and
  without `--yes` and no terminal, sends nothing; `--yes` sends; `--dry-run`
  prints the redacted prompt and needs no key; `--model`, `--dry-run`,
  `--yes`, `--timeout`, `--max-prompt-chars` need `--llm`.
- **Not tested yet:** a real Ollama and the real Anthropic API (by hand, before
  the release), and the consent prompt typed into a real terminal.

## Old bash and macOS (2026-12-04)

macOS ships bash 3.2, and long-term-support servers run 4.x, so the hooks were
checked on bash 3.2, 4.0, 4.1, 4.2, 4.3, 4.4, 5.0, 5.1 and 5.2. The static musl
test binaries ran in podman containers built from the official `bash:<version>`
images (Alpine, plus `python3` for the QA drivers), with the worktree mounted
at the same path so `CARGO_BIN_EXE_bbx` resolves:

```bash
cargo test --target x86_64-unknown-linux-musl --no-run
podman run --rm --userns=keep-id -v "$PWD:$PWD:z" -w "$PWD" \
  -e SHELL=/bin/bash -e TERM=xterm-256color -e HOME=/tmp \
  <image with bash:3.2> target/x86_64-unknown-linux-musl/debug/deps/record-<hash>
```

- `tests/record.rs` passes on all of them except 4.3, where the three Ctrl-D /
  idle-kill phantom tests fail (known limitation). Where plain old bash
  behaves differently (no `PS0`, here-documents, the status after Ctrl-C, array
  `PROMPT_COMMAND`), the tests check what plain bash does, using
  `bash_version()`.
- A scripted pass with `scripts/qa/ptydrv.py` (basic commands, notes, Ctrl-D,
  `exit 3`, the user's EXIT/DEBUG traps and `PROMPT_COMMAND`, `HISTCONTROL`,
  `--track-files`, `set -T`) gave the same events on every version, apart from
  the differences above.
- The `--track-files` wait was checked with a fake late answer on 3.2, where
  `read -t 0` always fails.

macOS itself: `cargo zigbuild --target {aarch64,x86_64}-apple-darwin
--all-targets` links, and `cargo clippy` with zig as the C compiler for `ring`
is clean for both targets. Running needs a Mac: the CI `macos` job runs clippy
and all tests on Apple silicon, recording `/bin/bash` 3.2.

## Added 2026-12-04 (`bbx import claude-code`, ADR 009)

All fixtures are small synthetic transcripts written in the tests; no real
transcript content is in the repository.

| Test | Kind | Checks |
|---|---|---|
| `import::claude_code::tests::finds_the_shell_commands_and_their_results` | unit | `Bash` calls only (not `Read`, not `api-request-blob` copies), description, folder, session id, bad line numbers |
| `…::outcomes`, `…timed_out_into_the_background…`, `…interrupted…` | unit | exit status from `is_error` / `Exit code N`, refused → not run, background (asked or timed out), interrupted, no result |
| `…::no_output_marker_and_exit_code_lines`, `…invalid_utf8_and_odd_shapes…` | unit | `(Bash completed with no output)` dropped; odd shapes and invalid UTF-8 are bad lines, not errors |
| `…::parse_never_panics_on_bytes`, `…parse_never_panics_on_odd_json` | property | any bytes, and JSON with any values in the fields read: no panic |
| `import::tests::plan_keeps_what_ran_inside_the_session`, `a_second_import_adds_nothing` | unit | time window, refused calls, idempotent import, summary line |
| `import::tests::events_keep_what_the_schema_says` | snapshot | the `assistant_command` JSON |
| `import::tests::long_output_is_capped_at_line_breaks`, `latest_transcript_is_the_newest_file`, `bad_line_warning_lists_a_few` | unit | 64 KiB cap, `--latest`, subagent files, warning text |
| `report::tests::assistant_commands_are_merged_by_time_and_numbered_with_the_users` | unit | merge by time, numbering, closing `exit` still dropped |
| `report::tests::report_with_assistant_commands` | snapshot | the whole report with AI commands; token and password in their command and output redacted |
| `report::llm::tests::assistant_commands_are_labelled_in_the_prompt` | unit | label, description through the sanitizer, background result |
| `report::prop_tests` (extended) | property | `assistant_command` events, damaged too, never panic `show`/`report` |
| `store::prop_tests::events_round_trip_through_serde` (extended) | property | the new event round-trips |
| `cli::tests::import_needs_a_transcript_or_latest`, help snapshots | unit / snapshot | arguments, `bbx import --help`, `bbx import claude-code --help` |
| `tests/cli.rs`: `import_claude_code_adds_the_assistants_commands_once`, `…latest_reads_the_newest_transcript`, `import_refuses_a_missing_transcript_and_a_missing_session` | CLI | the binary end to end: warning, summary, events, re-import, `--all`, `show`, `show --cmd`, redacted `report` |

By hand: the debug binary imported six real transcripts into a throwaway
session in a temporary `BBX_DATA_DIR` (deleted afterwards): up to 453 commands
per file, no unreadable lines, under 1 s and 19 MB; a second import added
nothing; `report` and `show` on the resulting 864-command session worked.

## Added 2026-12-10 (pre-release pass on `bbx import`)

| Test | Kind | Checks |
|---|---|---|
| `report::tests::report_with_assistant_commands` (extended), `view::show::tests::assistant_commands_and_their_statuses` | snapshot | an interrupted AI command is "interrupted" / `⚡`, not failed; the summary counts background and interrupted commands |
| `report::llm::tests::assistant_commands_are_labelled_in_the_prompt` (extended) | unit | interrupted result in the prompt; a description with line breaks stays on one line |
| `import::tests::a_killed_session_ends_at_its_last_recorded_event` | unit | the time window of a killed session ignores events an earlier import added |
| `import::claude_code::tests::a_lone_surrogate_does_not_lose_the_line` | unit | a result with half a surrogate pair is read, the half becomes U+FFFD |
| `tests/record.rs`: `notes_can_be_added_after_the_session_ends` (extended) | end to end | import into a live session is refused with "end it (`exit`) and import afterwards" |

By hand, with the debug binary and a scratch `XDG_DATA_HOME`: real transcripts
of 0.7 to 26 MB (up to 466 calls, 8 subagent files, refused and background
calls) imported with `--all`, `--latest` and into a session's time window;
import ≤ 0.4 s, report ≤ 1.2 s, show ≤ 0.4 s; re-import added nothing; every
report's code fences balanced. A synthetic transcript covered secrets in
command, description and output (redacted in `report.md` and in
`--llm ollama --dry-run`), backticks and fences in output, a 140 KiB output, control
bytes and U+FFFD, interrupted, background and timed-out calls, a missing
result, a truncated last line, an empty and a corrupt file.

## Added 2026-12-27 (security fixes, `bbx context`, `bbx share`, ADR 011)

| Test | Kind | Checks |
|---|---|---|
| `store::tests::session_folders_and_raw_files_are_private`, `an_existing_data_folder_keeps_its_mode` | unit | new session folders `0700`, `events.jsonl` and `meta.json` `0600`; a data folder that exists keeps its mode |
| `report::llm::tests::closing_tags_are_escaped_in_any_letter_case` | unit | `</SESSION>`, `</Session >` can't close the prompt's block |
| `recorder::hooks::tests::the_nonce_is_not_in_any_path_or_argument` | unit | the marker nonce is in no startup file name, argument or `ZDOTDIR` |
| `agent::tests::*` (4) | unit | agents detected from `AI_AGENT`, `CLAUDECODE`, `GEMINI_CLI`, `CODEX_SANDBOX`; an `AI_AGENT` with nothing usable still counts; labels tidied and capped, and cleaned again when shown |
| `report::template::tests::notes_and_files_from_an_agent_are_marked_ai`, `report::llm::tests::notes_and_files_from_an_agent_say_so` | unit | an agent's note and attachment are marked AI in the report, `show` and the prompt |
| `tests/record.rs`: `notes_and_attachments_are_logged_in_order_with_the_commands`, `notes_can_be_added_after_the_session_ends` (extended) | end to end | `CLAUDECODE=1 bbx note` live and `AI_AGENT=… bbx attach --session` store `by`; the harness removes agent variables |
| `report::clean::tests::invisible_characters_are_stripped` | unit | Unicode's default-ignorable characters removed, each one the security review split a token with, text hidden in variation selectors |
| `report::template::tests::a_token_split_by_an_invisible_character_is_redacted` | unit | a redacted `report.md` sees through an invisible character inside a token |
| `context::share::tests::*` (4) | unit | a share lasts its days, is `0600`, can be removed; an unreadable one is no share, nor a symlink, pipe, folder, huge file, one made in the future or longer than 365 days; only a person at a terminal may share |
| `context::tests::*` (11) | unit | framing and preamble, redaction, no diffs, closing tags escaped, invisible characters can't split a secret, the budget keeps failures, `--failures`/`--last`, `--cmd` with head and tail, picking the live session (a finished `BBX_SESSION_ID` is ignored), only plain session ids, its own running command left out |
| `cli::tests::context_options_parse_and_clash_where_they_should`, `help_texts` (3 new snapshots) | unit | options and their limits, said as "at least N"; `--cmd` refuses `--max-chars`; help of `context`, `share`, `unshare`, `start --share` |
| `report::llm::tests::a_long_session_keeps_its_errors_and_uses_its_budget`, `a_dropped_run_line_fits_its_reserve` | unit | 114 commands at 2 000–12 000 characters: at least 80% of the budget used, both tracebacks kept from 3 000 on; a run of dropped commands costs one line |
| `report::tests::a_live_session_is_not_called_crashed` | unit | no "didn't finish normally" or "cut off" warning while the recorder holds the lock |
| `store::tests::secrets_in_the_title_stay_out_of_the_session_id` (extended) | unit | a token split by an invisible character stays out of the id |
| `annotate::tests::an_attached_copy_is_private`, `report::tests::the_temporary_report_never_follows_a_symlink` (extended) | unit | attached copies `0600` (read-only stays read-only), `attachments/` `0700`, `report.md` `0600` |
| `view::tests::list_shows_until_when_a_session_is_shared` | unit | `bbx list` shows SHARED UNTIL only once a session is shared |
| `tests/record.rs`: `the_startup_file_is_gone_once_the_shell_has_read_it`; `track_files_records_changes_and_diffs_that_replay` (extended) | end to end | no file holds the marker nonce while recording (bash, zsh); `diffs/` is `0700` |
| `tests/record.rs`: `agents_read_shared_sessions_with_context`, `start_share_shares_from_the_first_command` | end to end | refused until shared; `share` refused without a terminal and in an agent's shell; another terminal reads the live session, redacted; `--cmd`; `last --failures` after the end; `unshare` |

Checked by four agents on 2026-12-27 against the real binary (hands-on use,
security attacks, an agent diagnosing three recorded sessions with
`bbx context` only, and the test suite with a code review). What they found
is fixed in the commits after `feat(context)`, each with a test above.

By hand on 2026-12-27: a session recorded through a Python pseudo-terminal with
`bbx start --share`, a GitHub token, a failure and a note from
`CLAUDECODE=1 bbx note`: `bbx context` printed it framed and redacted, the
agent's note marked; the session folder was `0700` and its files `0600`.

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

## Exploratory checks: file tracking (2026-10-21)

Scripted with Python's `pty` against the real binary.

| Scenario | Result |
|---|---|
| 20× `echo hi > fN.txt` + 20× `sed -i s/a/A/ gN.txt`, typed back to back | First design (timestamps): `echo` missed the "before" copy **20/20**, `sed` 0/20. With the handshake: 20/20 diffs for both. |
| `vi -u NONE app.conf`: change a word, add a line, `:wq` | `modified`, +2 −1, correct diff |
| Back-to-back commands on the same file | Caught a false "created" from the timestamp design (an automated test now covers it); fixed by removing that design |

Latency (`scripts/measure-latency.py`, release build, Enter → next prompt, median /
p95 of 200):

| | `true` | `echo x >> notes.txt` |
|---|---|---|
| plain bash | 0.10 / 0.12 ms | 0.19 / 0.27 ms |
| `bbx start` | 1.63 / 1.81 ms | – |
| `bbx start --track-files` | 1.77 / 1.95 ms | 2.26 / 3.44 ms |

## Manual checklist (M1 exit criterion)

Still to be done by a person, in a real terminal window:

- [x] `bbx start "manual test"` shows your usual prompt and colors (2026-10-20)
- [ ] Tab completion, arrow keys, Ctrl-R history search behave as usual
  (arrow keys ✓ 2026-10-21; Tab and Ctrl-R still to check)
- [ ] `vim` (or `vi`) and `less` open, scroll and quit normally (`nano` ✓ 2026-10-20;
  `vi` and `less` open and quit ✓ 2026-10-21; scrolling not confirmed)
- [ ] Resize the window while in `less`: it redraws correctly
- [x] Ctrl-C stops a running command; the shell continues (2026-10-21, on two
  `ssh` attempts; `sleep 100` itself not tried)
- [x] `exit`, then `bbx list` shows the session with the right number of commands
  (2026-10-20, after the count fix `dc313a2`)
- [x] `bbx start --track-files "files"`, edit a file with `nano`, `exit`: the
  session folder has `diffs/` with your change, and `meta.json` says `track_files`
  (2026-10-21: a VHDL testbench, +2 −4, diff correct)
- [ ] Over SSH: start a session, close the connection, log back in, `bbx list` shows it

### Manual run, 2026-10-20

GNOME Terminal, release musl binary, 13 min 30 s: `ls`, `nano CLAUDE.md`,
`cd`/`ls`, `sudo dnf upgrade` (12 min, 4.4 MB of output, password typed), `exit`.
All 8 commands recorded with correct folder, times and exit codes; the password
is not in `output.raw`. Found: `exit` was counted as a command (fixed), progress
bars make output large, Fedora's `OSC 3008` sequences put `machineid`/`bootid`
in `output.raw` (for M4).

### Manual runs, 2026-10-21

Three sessions in GNOME Terminal, release musl binary.

- **Strange input, on purpose:** unknown commands (`jjj`, `bug bug`, `pp` with
  Fedora's "Install package?" question) recorded with 127; `!!` recorded as what
  bash ran after expanding it; an `if` line left open at bash's `>` prompt and
  cancelled with Ctrl-C recorded as one line with 130 (it never ran: known
  limitation, see features.md); Ctrl-C at the prompt several times, then `exit`
  (which correctly reuses the last status, 130).
- **First `jjj` hung for 7 s:** not bbx. Fedora's command-not-found handler asks
  PackageKit, which was idle and took 11 s to start (journal: 15:45:15 → 15:45:26).
  Later lookups took 0.27 s.
- **Editors:** `nano`, `vi`, `less` opened and quit normally; with
  `--track-files` a `nano` edit was saved as a correct diff.
- **Ctrl-C** on two `ssh` connection attempts: stopped, shell continued.
- The SSH-drop test needs a real SSH login (`sshd` is off on this laptop);
  postponed by the owner.

`bbx report` was then run on copies of all four sessions recorded so far (0.04 s
for the 4.4 MB `dnf` session; the report keeps its one `Curl error (35)` line).

### zsh support (2026-12-03)

- **Unit:** shell chosen from `$SHELL` by file name (bash, zsh, refused others,
  default bash); the private `ZDOTDIR` is 0700 with 0600 files, removed with what
  zsh wrote there, never shared between recordings; `.zshenv` and `.zshrc`
  headers (snapshots); answer-pipe path quoted for both shells; the zsh
  `__bbx_escape` matches the Rust decoder on random bytes in a UTF-8 locale
  (property test); PROMPT_SP found after a line end, after text, after nothing,
  with plain, wide, multi-byte and empty marks, and not found in look-alikes; the
  zsh tracker leaves it out of the output range (snapshot), the bash one doesn't.
- **End-to-end, zsh only:** the user's `precmd` function and `precmd`/`preexec`/
  `zshexit` hooks keep running with the real `$?`, bbx's hooks are first/last,
  `PROMPT_SUBST`, multi-line prompt and `RPROMPT` still work, exact output ranges
  with PROMPT_SP; a simulated instant-prompt framework (stdout redirected while
  loading); `ZDOTDIR` exported, set unexported by `~/.zshenv`, or absent: the
  right files loaded, `.zprofile` not, `ZDOTDIR` and `HISTFILE` as the user had
  them, `compinit` writes to the user's folder, nothing left behind; `false ||
  exit 4` ends with 4 and `echo exit` is a normal command; aliases recorded as
  typed.
- **By hand (scripted PTY):** zsh 5.9 with Fedora's `/etc/zshrc` and VTE's
  hooks active, `compinit`, `PROMPT_SUBST`: `printf abc`, a pipeline, a failing
  `ls`, `cd`, a `for` loop; `bbx show --output` exact, nothing left in the
  runtime dir.

## QA pass before v0.2.0 (2026-12-10)

A scripted PTY pass (`scripts/qa/ptydrv.py`) against bash 5.3 on the host and
bash 3.2, 4.0–4.4, 5.0–5.2 in podman: failing commands, pipelines, multi-line
commands, Ctrl-C on a command and on a half-typed line, `less` with a resize,
`exit N`, Ctrl-D, `kill -9` of the recorder (session readable, `note
--session` works, the next session tidies the socket), string and array
`PROMPT_COMMAND` with `set -u` and a `DEBUG` trap, vi mode with a `bind -x`
widget, bash-preexec 0.7, `bbx note`/`attach`, `--track-files`, and no
`XDG_RUNTIME_DIR` with a long `TMPDIR`. Found and fixed: the user's `DEBUG`
trap was dropped; bbx's prompt code set off timers in it; with bash-preexec
on bash before 5.3 the first command, function definitions and subshells were
lost. `tests/record.rs` passes in the same containers (4.3: the three known
phantom tests). Four tests would have failed on macOS (`/dev/full`, BSD `ls`'s
status, `/etc/zshrc`'s `HISTFILE`, a bash version check against `/bin/bash`
while recording the bash on `PATH`); fixed, and the macOS CI job now puts
`/bin` first on `PATH`.

## Not tested yet

- File tracking on a slow or stuck filesystem (the 1 s switch-off has no test).
- Trimming folds runs of 4+ similar *problem* lines too (`error at line 10`,
  `… 20`, …: first and last kept). That is ADR 004 as written; the property test
  accepts it, and it is a design point to revisit, not a bug.
- File tracking with `nano` and `vim` by a person (scripted `vi` only).
- A disk filling up during a recording (the code warns at the end; no test).
- starship, VS Code's and kitty's shell integration for bash (only their kind
  of DEBUG trap is simulated in the tests; bash-preexec 0.7 was run for real).
- zsh by a person in a real terminal, and with real oh-my-zsh, powerlevel10k and
  zsh-autosuggestions setups (simulated only); zsh older than 5.9; macOS's
  real system `zshrc` (a copy of its `HISTFILE` line was tested in a container).
- bbx on a real Mac by hand (CI runs the tests on macOS, see below).
