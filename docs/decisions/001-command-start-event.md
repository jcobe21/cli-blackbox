# 001 — Log a `command_start` event as well as `command`

- **Status:** accepted (2026-10-16)

## Context

A `command` event can only be written once the command finishes (its exit code and
end time aren't known before). If the session dies mid-command (crash, `kill -9`,
SSH drop), the output is in `output.raw`, but no event points to it, so the most
interesting command, the one running when things went wrong, would vanish from
the timeline.

## Decision

When a command starts, write a `command_start` event with the command line, cwd,
start time and the offset in `output.raw` where its output begins. When it ends, write
the `command` event as before, with `start_seq` pointing back to its `command_start`.

A `command_start` with no matching `command` means "started, never finished". Its
output runs from `output_offset` to the end of `output.raw` (or to the next
`command_start`).

## Consequences

- No command is ever lost from the timeline. This follows the "never lose data" principle.
- Roughly twice as many lines in `events.jsonl` for commands. That's negligible.
- Readers have to pair events. Viewers that only care about finished commands can
  ignore `command_start`.
