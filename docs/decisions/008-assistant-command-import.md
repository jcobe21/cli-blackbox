# 008 — Importing the commands an AI assistant ran

- **Status:** proposed (2026-12-04). Implemented on a branch for v0.2; needs
  the owner's approval because it adds an event type.

## Context

More and more of a debugging session is done by an AI coding assistant working
next to the user: it runs builds, tests and greps in its own shell, not in the
recorded one. A bbx report then misses half the story. The roadmap item is to
read Claude Code's transcripts (`~/.claude/projects/<folder>/<session>.jsonl`)
so one report covers what both ran.

What the transcripts give (checked on real files of the current Claude Code on
2026-12-04, structure only): each line is a JSON object with a `type`. On
`assistant` lines, `message.content` holds `tool_use` blocks; a block named
`Bash` has `input.command`, often `input.description`, sometimes
`input.run_in_background`, and the line has `timestamp`, `cwd` and
`sessionId`. The answer is a `tool_result` block on a later `user` line, by
`tool_use_id`, with `content` (text or text blocks) and `is_error`. A command
that ran and failed is answered `Exit code N` + output; one that was refused
(permission rule, the user, Claude Code's own guards) is `is_error` without
that line. `toolUseResult.interrupted` and `toolUseResult.backgroundTaskId`
mark interrupted and backgrounded commands (a command that times out is moved
to the background). Subagents have their own files in
`<session>/subagents/*.jsonl`. Other line types (`api-request-blob`, …) repeat
the same blocks and must be ignored. The format is **not documented** and
changes between versions.

## Options considered

**How the commands get into a session**

| Option | Pros | Cons |
|---|---|---|
| A. `bbx report --claude-code <file>`: read the transcript at report time | No schema change | The report then depends on a file outside the session that may move, be cleaned up or change format; `show` and the LLM write-up would each need the flag; the session folder stops being the whole record |
| B. **`bbx import claude-code`: copy the commands into the session as new events** | The session stays self-contained; `show`, `report` and `--llm` read it like any event; works with `--session` like `note` | A new event type (additive); output is copied |
| C. Write them as `command_start` / `command` events | No new type | Their output is not in `output.raw`; fake byte ranges or a second raw file would break ADR 002's contract and confuse `bbx list` |

**Where the output goes**

| Option | Pros | Cons |
|---|---|---|
| A. **Inline in the event (`output_text`), capped at 64 KiB** | One file; the transcript already holds text, not terminal bytes | `events.jsonl` grows (Claude Code already shortens what it keeps, so typically a few KiB per command) |
| B. A second raw file (`assistant.raw`) with byte ranges | Mirrors `output.raw` | New layout file, more code, for no gain |

**When**: only to a finished session (like `note --session`): the recorder is
the only writer of a live session (ADR 005), and the transcript is complete
afterwards anyway.

## Decision

1. New command `bbx import claude-code <TRANSCRIPT> | --latest
   [--session <id|last>] [--all]`. `--latest` takes the most recently changed
   `*.jsonl` in `$CLAUDE_CONFIG_DIR/projects` or `~/.claude/projects`. The
   transcript's subagent files are read too.
2. New, additive event type **`assistant_command`** (schema stays v1; older bbx
   skip it with their "written by a newer bbx" warning). Fields: `source`
   (`claude-code`), `source_session`, `source_id` (the tool-use id), `cmd`,
   `description`, `cwd`, `started_at` (when the assistant asked), `ended_at`
   (when the result came back; `null` without one), `exit_code` (`0` when not an
   error, `N` from `Exit code N`, `null` when unknown), `background`,
   `output_text`. Appended after `session_end` under the same lock as
   `note --session`.
3. Only calls asked for between the session's start and end are imported
   (`--all` lifts this); refused calls are left out (they never ran) and
   counted; a call whose `source_id` is already in the session is skipped, so
   importing again is safe.
4. Output is stored as the assistant got it, capped at 64 KiB (first 16 KiB,
   last 48 KiB, cut at line breaks) and, like `output.raw`, **redacted only when
   a report is made** (ADR 006): `report.md` and the LLM prompt redact
   `cmd`, `description` and output like everything else.
5. The report merges them into the timeline by start time, numbered with the
   user's commands, marked **AI** and "run by Claude Code: <description>";
   "How to reproduce" says who ran each run of lines; `show` marks them `AI`;
   the LLM prompt says "run by the AI assistant". A command left in the
   background is "in background", not a failure.
6. Parsing is defensive: a line that isn't a JSON object, or a `Bash` call or
   result without the fields it needs, is skipped and counted in one warning;
   anything else unknown is ignored. Property-tested for panics.

## Consequences

- Importing renumbers the user's commands in `show --cmd N` and the report
  (numbering follows time). Said in the help.
- Times are when the assistant asked and when the answer came back, so they
  include any time the user took to approve the command.
- Commands run by the assistant's other tools (file edits through `Edit` /
  `Write`) are not commands and are not imported; their effect shows only
  if a later recorded command reveals it.
- If Claude Code changes its format, the import may find fewer commands or
  warn about lines; it can't damage a session (only whole, valid events are
  appended).
- Other assistants can be added as `bbx import <name>` with their own
  `source`.
