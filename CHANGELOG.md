# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## Unreleased

### Added

- `bbx start "<title>"` records an interactive bash session: every command line
  with its working directory, start/end time, exit code and exact output.
- `bbx list` shows recorded sessions with start time, duration and command count;
  unfinished and damaged sessions are still listed.
- Session storage in `~/.local/share/cli-blackbox/sessions/` (or `$BBX_DATA_DIR`):
  `meta.json`, append-only `events.jsonl` (schema v1) and `output.raw`.
- bash shell integration that keeps the user's `~/.bashrc`, `PROMPT_COMMAND` and
  `DEBUG`/`EXIT` traps working.
- Clean shutdown on SIGTERM and SIGHUP; terminal settings restored on every exit
  path, including panics.
- `BBX_SESSION_ID` inside a recording; nested recordings are refused.
- Documentation: event schema, session layout, ADR 001, ADR 002 and ADR 003
  (proposed), features, testing guide, development log, use cases.
- `scripts/check.sh` and `scripts/measure-latency.py`.
- Command-line skeleton: `note`, `attach`, `show` and `report` are accepted but
  not implemented yet.

### Fixed

- `bbx list` no longer counts the `exit` that closed a session as a command.
