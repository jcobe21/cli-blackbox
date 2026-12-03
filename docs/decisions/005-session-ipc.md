# 005 — How `bbx note` and `bbx attach` reach a live session

- **Status:** accepted (2026-11-26). Implemented the same day (M2, part 1).

## Context

`bbx note` and `bbx attach` run inside the recorded shell, as separate processes
from the recorder (`bbx start`). Their events must land in the same `events.jsonl`
with a `seq` that stays monotonic and in order with the commands around them, and
the log must stay append-only and flushed per event (principle 2). The design
notes already said "via a Unix socket exported as `BBX_SESSION_SOCKET`". What it left
open: where the socket lives, who writes the event, who copies the file, and what
to do with a session that is no longer running.

## Options considered

**Who writes the event**

| Option | Ordering / `seq` | Risk |
|---|---|---|
| A. The client appends to `events.jsonl` itself (with a lock) | Needs a lock shared with the recorder on every event | Two writers to a live log; the recorder's in-memory `next_seq` goes stale |
| B. **The recorder writes it**, the client only asks over the socket | Same writer and channel as command events, so order and `seq` are right by construction | None new |

**Who copies the attached file**

| Option | Pros | Cons |
|---|---|---|
| A. The client copies into `attachments/`, the recorder only logs | The recorder never touches user files | Two processes write into a live session; a failed log write leaves a copy behind that nobody cleans up |
| B. **The recorder copies** (on its socket thread), then logs | One process writes to a live session; it removes the copy if logging fails | The recorder reads a path the client sends, so it must re-check everything |

**Where the socket lives**

| Option | Pros | Cons |
|---|---|---|
| A. Inside the session dir | Next to the data | Data dirs can be on NFS (no sockets) or have long paths (`sun_path` is 108 bytes) |
| B. **`$XDG_RUNTIME_DIR/bbx/<id>.sock`** | tmpfs, per user, cleared at logout; what systemd and others use | Needs a fallback when the variable is unset |

## Decision

1. **Socket:** `$XDG_RUNTIME_DIR/bbx/<session id>.sock`. The folder is created with
   mode 0700 and refused if it isn't a folder owned by the user with no group or
   other access (someone could create it first in a shared `/tmp`); the socket is
   0600 on top. Without `XDG_RUNTIME_DIR`: `$TMPDIR/bbx-<uid>/`, then
   `/tmp/bbx-<uid>/`. If the path would exceed the 107 usable bytes of `sun_path`,
   the name becomes a 64-bit FNV-1a hash of the id (`<16 hex>.sock`), then the
   next folder is tried. The path depends only on the id and the environment, so
   another terminal can work out whether a session is live.
2. **Protocol:** one connection = one request line and one answer line, JSON.
   Requests carry `"v":1` so an older recorder can say clearly that it doesn't
   understand a newer `bbx`. Requests are capped at 1 MiB, answers at 64 KiB, and
   the recorder gives a silent client 5 s.
   ```text
   → {"v":1,"op":"note","text":"swapped cable"}
   ← {"status":"ok","seq":12}
   → {"v":1,"op":"attach","path":"/abs/scope.png","force":false,"max_size":52428800}
   ← {"status":"ok","seq":13,"stored_as":"attachments/scope.png"}
   ← {"status":"error","message":"…"}
   ```
3. **The recorder writes the event (option B).** The socket thread checks the
   request and sends the finished event into the same channel as the PTY output.
   The main loop is still the only writer of `events.jsonl`, so `seq` stays
   monotonic and a note sits between the commands around it. The socket thread
   waits up to 5 s for the write and answers with its `seq`.
4. **The recorder copies the file (option B),** on the socket thread, so the
   terminal never waits for a copy. The client resolves the path to an absolute
   one and checks it first, to answer common mistakes fast. The recorder checks
   again (absolute path, regular file, opened non-blocking, size re-checked while
   copying). If the event can't be written, the copy is removed.
5. **Attachment rules:** no folders, devices or pipes; at most `--max-size`
   (default 50 MiB, in K/M/G); files flagged by `files::is_sensitive` (the
   `--track-files` rules, ADR 003, symlinks resolved) only with `--force`. Stored
   name: letters, digits and `._-+`, other runs become `-`, no leading `.` or `-`,
   at most 80 characters with the extension kept. A name already taken gets
   `-2`, `-3`… before the extension (`scope-2.png`), claimed with `O_EXCL`. The
   copy keeps the source's permission bits, so a private file stays private.
6. **Notes:** the words are joined with spaces; `-` reads stdin. Trailing newlines
   are trimmed, empty notes refused, at most 64 KiB (more belongs in an attachment).
   Success prints nothing.
7. **Cleanup:** the socket file is removed when the server is dropped, which
   happens on a clean exit, after SIGTERM/SIGHUP (they end the shell and take the
   normal path) and while unwinding from a panic. At the end the recorder stops
   taking requests *before* `session_end`, then writes any request it was still
   handling, waiting at most 5 s. `kill -9` leaves the file behind. It never gets
   in the way, because each session has its own name and `bind` replaces a socket
   nobody listens on. Each new recorder also deletes non-listening sockets older
   than 60 s from the folder; younger ones may belong to a recorder that is still
   starting.
8. **After the fact (`--session <id|last>`):** no recorder, so `bbx` appends to the
   finished session's log itself, with the next `seq` after the highest one in the
   file (unknown event types included). These events come **after `session_end`**;
   their `ts` says when they were added. It is refused when:
   - the session has no `session_end` and its socket answers;
   - `events.jsonl` is locked: the recorder holds an `flock` on it for the whole
     session (the kernel drops it on `kill -9`), which also covers a recorder that
     couldn't open its socket. The same lock keeps two `--session` writers apart;
   - the last line is cut off (appending would bury a broken line mid-file).
   A killed session (no `session_end`, nobody listening, no lock) accepts notes.
9. **Outside a session**, with neither `BBX_SESSION_SOCKET` nor `--session`, both
   commands fail and point to `bbx start` and `--session last`. Inside a session
   whose recorder couldn't open its socket (it warns at start), they say so and
   point to `--session`.

## Consequences

- No new dependency (std `UnixListener`, `rustix` for `flock` and `getuid`). No
  schema change: `note` and `attachment` were already in v1. The schema now says
  that `session_end` is the last event *of the recording*, with later notes and
  attachments allowed after it. Readers already find it with "any", not "last".
- Layout: `attachments/` is now used; the socket is a new temporary file outside
  the session; `BBX_SESSION_SOCKET` joins `BBX_SESSION_ID`.
- One request at a time: a slow attachment copy delays the next note. That's fine
  for one person in one terminal.
- `--session` relies on the same `XDG_RUNTIME_DIR` to find a live socket. The
  `flock` covers it when that differs (e.g. a different login).
- Attachments are not redacted (M4 redacts text). Like `output.raw` and
  `diffs/`, `attachments/` can hold anything the user chose to keep.
