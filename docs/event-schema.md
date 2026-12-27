# Event schema — `events.jsonl`

> Status: **v1, approved 2026-10-16.** This is a public contract: changes must be
> additive or come with a migration.

Each session directory contains an `events.jsonl` file: one JSON object per line,
appended and flushed as each event happens. The file is never rewritten, so a crash
can at most cut off the last line. Readers must skip an incomplete final line.
`bbx` also skips (and warns about) any other line that is not a valid event,
e.g. after a disk error or a hand edit, so the rest of the session stays readable.

## Common envelope

Every event has these fields:

| Field            | Type    | Meaning                                                         |
|------------------|---------|-----------------------------------------------------------------|
| `schema_version` | integer | Schema version of this event. Currently `1`.                    |
| `seq`            | integer | Starts at `0`, +1 per event within the session. No gaps.        |
| `ts`             | string  | When the event was written. RFC 3339, UTC, microseconds.        |
| `type`           | string  | One of the event types below.                                   |

## Event types

### `session_start`
Always the first event (`seq` 0).

| Field        | Type   | Meaning                                  |
|--------------|--------|------------------------------------------|
| `title`      | string | Title given to `bbx start`.               |
| `shell`      | string | Shell that was launched, e.g. `/bin/bash`. |
| `cwd`        | string | Directory where the session started.     |
| `bbx_version` | string | Version of `bbx` that recorded it.        |

### `command_start`
Written as soon as a command begins, so a command still running when the session
dies stays in the timeline (see [ADR 001](decisions/001-command-start-event.md)).

| Field           | Type    | Meaning                                                  |
|-----------------|---------|----------------------------------------------------------|
| `cmd`           | string  | Command line as typed.                                   |
| `cwd`           | string  | Working directory when the command started.              |
| `started_at`    | string  | RFC 3339 UTC.                                            |
| `output_offset` | integer | Byte offset in `output.raw` where this command's output begins. |

A `command_start` without a matching `command` means the command never finished.
Its output runs from `output_offset` to the next `command_start` or the end of `output.raw`.

### `command`
Written when a command **finishes**, since only then are all its fields known.

| Field        | Type            | Meaning                                                    |
|--------------|-----------------|------------------------------------------------------------|
| `start_seq`  | integer         | `seq` of the matching `command_start`.                     |
| `cmd`        | string          | Command line as typed.                                     |
| `cwd`        | string          | Working directory when the command started.                |
| `started_at` | string          | RFC 3339 UTC.                                              |
| `ended_at`   | string          | RFC 3339 UTC.                                              |
| `exit_code`  | integer \| null | Exit status; `null` if it couldn't be determined.          |
| `output`     | object          | `{ "offset": int, "len": int }`: byte range in `output.raw`. |
| `files`      | array           | Optional (added 2026-10-20). Only with `bbx start --track-files`, and omitted when the command changed none of the files it named. One object per file, see below. |

#### `files` entries ([ADR 003](decisions/003-file-change-tracking.md))

Nothing from the file itself is in the event; its content, when allowed, is only
in the diff file.

| Field           | Type            | Meaning                                                   |
|-----------------|-----------------|-----------------------------------------------------------|
| `path`          | string          | Absolute path (its folder resolved through symlinks).      |
| `change`        | string          | `created`, `modified` or `deleted`.                        |
| `size_before`   | integer \| null | Size in bytes before; `null` if it didn't exist or isn't a regular file. |
| `size_after`    | integer \| null | Size in bytes after; same rules.                           |
| `lines_added`   | integer \| null | Lines added; `null` if the content wasn't read (see `skipped`). |
| `lines_removed` | integer \| null | Lines removed; same rules.                                 |
| `diff`          | string \| null  | Session-relative path of the unified diff that includes this file, e.g. `diffs/18.diff` (one per command, named after the `command_start`'s `seq`). |
| `skipped`       | string \| null  | Why there is no diff: `binary`, `too_large` (over 1 MiB), `unreadable`, `sensitive`, `deleted` (old content is never kept) or `not_a_file` (a folder). |

### `note`
Written by `bbx note` ([ADR 005](decisions/005-session-ipc.md)): by the recorder
during a session, or by `bbx note --session` after it (then it comes after
`session_end`).

| Field  | Type   | Meaning                      |
|--------|--------|------------------------------|
| `text` | string | Text passed to `bbx note` (words joined by spaces, or stdin). Never empty; trailing newlines removed; may contain newlines; at most 64 KiB. |
| `by`   | string | Optional. The AI agent that ran `bbx note`, e.g. `claude-code`; missing when the user did. Detected from the variables agents set in their shells (`AI_AGENT`, `CLAUDECODE`, `GEMINI_CLI`, `CODEX_SANDBOX`): a label for honest agents, not proof. Lowercase letters, digits and `-`, at most 40. |

### `attachment`
Written by `bbx attach` once the copy is complete, so `stored_as` always exists
when the event does. Like `note`, it can come after `session_end` (`--session`).

| Field           | Type    | Meaning                                                  |
|-----------------|---------|----------------------------------------------------------|
| `original_path` | string  | Absolute path of the file the user attached (as given, symlinks not resolved). |
| `stored_as`     | string  | Path relative to the session dir, e.g. `attachments/scope.png` (see [session-layout.md](session-layout.md#attachments)). |
| `size_bytes`    | integer | Size of the copied file.                                 |
| `by`            | string  | Optional. The AI agent that ran `bbx attach`; same rules as on `note`. |

### `session_end`
The last event of the recording itself: always written when a session ends
cleanly. If it's missing, the session crashed or was killed; it's still readable.
Notes and attachments added afterwards with `--session` follow it (since
2026-11-26), so readers must look for it, not assume it is the last line.

| Field       | Type            | Meaning                                       |
|-------------|-----------------|-----------------------------------------------|
| `exit_code` | integer \| null | Exit status of the recorded shell.            |

### `marker_error`
Shell-integration markers that couldn't be parsed. Recorded instead of dropped,
so recording problems show up in the timeline.

| Field    | Type   | Meaning                                         |
|----------|--------|-------------------------------------------------|
| `detail` | string | What went wrong.                                |
| `raw`    | string | Offending marker bytes (lossy UTF-8, truncated). |

### `assistant_command`
A shell command an AI coding assistant ran, imported from its transcript with
`bbx import` ([ADR 009](decisions/009-assistant-command-import.md), added
2026-12-04). Written after `session_end`, like a late note; readers place it in
the timeline by `started_at`. Its output never went through the recorded
terminal, so it is inline (`output_text`), not a range of `output.raw`.

| Field            | Type            | Meaning                                                  |
|------------------|-----------------|----------------------------------------------------------|
| `source`         | string          | Which assistant's transcript it came from: `claude-code`. |
| `source_session` | string          | The assistant's own session id (may be empty).           |
| `source_id`      | string          | The assistant's id for the call; a second import skips ids already in the session. |
| `cmd`            | string          | Command line as the assistant gave it.                   |
| `description`    | string          | Optional. What the assistant said the command was for.   |
| `cwd`            | string          | Working directory of the assistant at the time (`?` if the transcript doesn't say). |
| `started_at`     | string          | RFC 3339 UTC. When the assistant asked to run it (includes any wait for the user's approval). |
| `ended_at`       | string \| null  | When the result came back; `null` if the transcript has none. |
| `exit_code`      | integer \| null | `0`, or the status the transcript reports for a failure; `null` if unknown (background, interrupted, no result). |
| `background`     | boolean         | Optional, `true` only: left running in the background, so its result is unknown. |
| `output_text`    | string          | What the assistant got back, as text, at most 64 KiB (longer output keeps its first and last lines with a `[… N KiB of output not imported …]` line between). Not redacted on disk. |

## Example

```jsonl
{"schema_version":1,"seq":0,"ts":"2026-10-16T18:02:11.120384Z","type":"session_start","title":"Checkout API test fails","shell":"/bin/bash","cwd":"/home/user/lab","bbx_version":"0.1.0"}
{"schema_version":1,"seq":1,"ts":"2026-10-16T18:02:14.950120Z","type":"command_start","cmd":"dmesg | tail","cwd":"/home/user/lab","started_at":"2026-10-16T18:02:14.950002Z","output_offset":512}
{"schema_version":1,"seq":2,"ts":"2026-10-16T18:02:15.004211Z","type":"command","start_seq":1,"cmd":"dmesg | tail","cwd":"/home/user/lab","started_at":"2026-10-16T18:02:14.950002Z","ended_at":"2026-10-16T18:02:15.003990Z","exit_code":0,"output":{"offset":512,"len":2048}}
{"schema_version":1,"seq":3,"ts":"2026-10-16T18:03:40.551870Z","type":"note","text":"restarted the db, now tests pass"}
{"schema_version":1,"seq":4,"ts":"2026-10-16T18:05:10.200400Z","type":"command_start","cmd":"nano config.yaml","cwd":"/home/user/lab","started_at":"2026-10-16T18:05:10.200400Z","output_offset":2560}
{"schema_version":1,"seq":5,"ts":"2026-10-16T18:05:41.090120Z","type":"command","start_seq":4,"cmd":"nano config.yaml","cwd":"/home/user/lab","started_at":"2026-10-16T18:05:10.200400Z","ended_at":"2026-10-16T18:05:41.089900Z","exit_code":0,"output":{"offset":2560,"len":9120},"files":[{"path":"/home/user/lab/config.yaml","change":"modified","size_before":412,"size_after":431,"lines_added":1,"lines_removed":1,"diff":"diffs/4.diff","skipped":null}]}
{"schema_version":1,"seq":6,"ts":"2026-10-16T18:09:02.000110Z","type":"session_end","exit_code":0}
```

## Compatibility rules

- Readers **ignore unknown fields** and **skip unknown event types** (with a warning).
- Adding an optional field or a new event type is additive: `schema_version` stays.
- Removing or renaming a field, or changing its type or meaning, is breaking:
  bump `schema_version` and ship a migration that reads the old version.

## Changes

- 2026-11-26: `note` and `attachment` events can follow `session_end` (added later
  with `--session`, ADR 005). No field changed; `schema_version` stays `1`.
- 2026-12-04: new event type `assistant_command` (`bbx import`, ADR 009).
  Additive: `schema_version` stays `1`; bbx 0.1.0 skips it with its "written by
  a newer bbx" warning.
- 2026-12-27: optional `by` on `note` and `attachment` (the AI agent that added
  it). Additive: `schema_version` stays `1`; older readers ignore it, and an
  older recorder receiving it over its socket records the note without it.

## Possible additions

- ~~File changes~~: added as the optional `files` field on `command` (2026-10-20).
- **Inline output excerpt** on `command` (a capped copy of the output). Left out for
  now because `bbx show` can read the byte range from `output.raw`. Adding it would be additive.
