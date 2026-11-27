# Verification review of M2 and M4, 2026-11-27

Code review of `main` at `5a453a1` (M4 redaction just merged), looking for
correctness and security bugs in:

1. Redaction (`src/redact.rs`) and how `src/report/` uses it.
2. The session socket (`src/ipc.rs`), `src/annotate.rs` and the recorder side.
3. `bbx rm` (`src/remove.rs`) and `store::resolve_session`.

Each confirmed bug got a failing test first, then the fix, in its own commit.
Things only suspected, or that need a decision, are listed as open.

## Findings

| ID | Severity | What | Where | Status |
|---|---|---|---|---|
| V-01 | major | `bbx rm --yes` deleted a session being recorded in another terminal: its recorder kept writing to removed files and the whole recording was lost. Only the current shell's session was refused | `src/remove.rs` | fixed `4cf3268` |
| V-02 | major | Quoted option values with spaces lost only their first word: `mysql -p"correct horse"` kept `horse"` in the report. Same for `--password 'a b'`, `curl -u 'user:a b'`, `docker login -p "a b"` | `src/redact.rs` (`cli-password`) | fixed `0b0c39f` |
| V-03 | minor | Attachment stored names were not redacted. They come from the file's name, so `ghp_….txt` showed the token in the timeline | `src/report/mod.rs` (`redact`) | fixed `2514149` |
| V-04 | minor | GitHub, GitLab and Slack tokens glued to a word were missed: `echo -e "\e[31mghp_…"` (a colour code typed in a command stays as text), `ghp_…_old` | `src/redact.rs` | fixed `0bd4d94` |
| V-05 | minor | The diff path in `events.jsonl` was joined to the session folder as is: `../`, an absolute path or a symlink put any file into `report.md`; a pipe named `diffs/1.diff` hung `bbx report` and `bbx show` | `src/report/mod.rs` (`read_diff`) | fixed `6a03080` |
| V-06 | minor | A `report.md.tmp` symlink in the session folder made `bbx report` overwrite its target (`File::create` follows symlinks) | `src/report/mod.rs` (`write`) | fixed `a43209d` |
| V-07 | minor | Every test result line was redacted: `# PASS:  10`, `PASS: tests/foo.test` (`make check`), `pass=3`. A bare `pass` key with `:` counted as a password | `src/redact.rs` (`password-assignment`) | fixed `008e85f` |
| V-08 | minor | `--max-size 18446744073709551615` parses, and the socket takes any number: `max_size + 1` overflowed. A panic on the recorder's socket thread in debug builds; in release, an empty copy logged as a good attachment | `src/annotate.rs` | fixed `ffbc020` |
| V-09 | cosmetic | Parser errors lost the token they quote: `Unexpected token: ')'` | `src/redact.rs` (`secret_value`) | fixed `30d12cc` |
| V-10 | minor | One client can hold the socket for a long time: the 5 s timeout is per read, so a client sending one byte every 4 s keeps every later note waiting. Only the same user can connect (folder 0700). Session end is not blocked (5 s drain) | `src/ipc.rs` (`serve_one`) | open |
| V-11 | minor | `bbx show` and `bbx list` print titles, commands, notes and attachment paths raw. A note piped from elsewhere or a file name with escape codes reaches the terminal (title change, OSC 52 clipboard write) | `src/view/` | open, needs a decision |
| V-12 | minor | Redaction gaps found while probing: `.netrc` lines (`password hunter2`, no `=` or `:`), PuTTY `.ppk` keys, Kubernetes `.dockerconfigjson: eyJ…` (base64 JSON with registry passwords) | `src/redact.rs` | open |
| V-13 | info | The id slug keeps up to 40 characters of the title, lowercased: a token in the title is cut and lowercased in the id and folder path, which the report shows (ADR 006 lists this) | `src/store.rs` (`slug`) | open, needs a decision |
| V-14 | info | `bbx attach` checks `is_sensitive` on the path, then opens it again. A symlink swapped in between is followed. Only the same user can do that, and a hard link to a key with an innocent name is never caught | `src/annotate.rs` | open |
| V-15 | info | A copy from a hung NFS or FUSE file blocks the socket thread forever (the client gives up after 120 s; session end waits 5 s) | `src/annotate.rs` | open |
| V-16 | cosmetic | `Set-Cookie: session=4f9a…` loses the cookie name too: the high-entropy value pattern allows `=` | `src/redact.rs` (`high-entropy`) | open |
| V-17 | cosmetic | `expected token: IDENT` at the end of a line is still redacted (ADR 006 accepts false positives after `token:`) | `src/redact.rs` | open |

## Checked and fine

- Socket: folder created 0700 and refused unless it is a real folder owned by
  the user with no group or other access (a symlink or someone else's folder in
  a shared `/tmp` is refused). Socket 0600. Other users can't connect. Requests
  capped at 1 MiB, answers at 64 KiB, notes at 64 KiB. `bbx note -` reads stdin
  before it connects, so a slow pipe doesn't hold the socket.
- Recorder gone: the client says "no longer running" and points to
  `--session`. A silent recorder gives a timeout, not a hang.
- Attach: folders, devices, pipes and sockets refused; the source is opened
  non-blocking and checked again, so a pipe swapped in doesn't block. Stored
  names can't contain `/`, can't start with `.` or `-`, and are claimed with
  `O_EXCL`. The copy keeps the permission bits. The size is re-checked while
  copying.
- `resolve_session` only matches names read from the sessions folder, so `..`
  and absolute paths can't be ids; symlinked folders are not listed.
  `delete_session` refuses anything that isn't a real folder directly inside
  it, and std's `remove_dir_all` doesn't follow symlinks.
- Redaction covers title, folders, commands (so "How to reproduce", "Files
  touched", retry text and the "What failed" headings), whole outputs, notes,
  attachment paths, file paths and whole diffs. Escape codes are removed
  before, trimming happens after. Warnings hold only fixed text and diff
  names.
- Regex speed: 8 MiB of adversarial input per run (base64 lines with and
  without an END line, one 8 MiB line of `mysql ` or `curl -u `, 270 000
  `key=…` words, 160 000 END blocks, BEGIN lines without END) took 0.3 to 5 s
  each in a debug build, growing linearly. The regex crate has no
  catastrophic backtracking.

## Notes for the owner

- V-01 changes `bbx rm` from "warn" to "refuse" for a locked log. A killed
  session (no lock, no socket) still only warns. A `bbx note --session` running
  at that moment also holds the lock; `bbx rm` then refuses too, which is fine.
- V-07: a bare `pass` now counts only as `pass=x` (not a small number) or with
  a quoted value (`"pass": "x"`). YAML `pass: hunter2` without quotes is no
  longer redacted; prefixed keys (`DB_PASS:`) and `password:` are unchanged.
- V-11: suggested fix is to show control characters as `\e`, `\x07`… in the
  terminal views.

## Test counts

`ccargo test`: 177 unit, 27 CLI, 22 recording tests, all passing (was 171, 27,
22). `ccargo fmt --all -- --check` and `ccargo clippy --all-targets -- -D
warnings` are clean.
