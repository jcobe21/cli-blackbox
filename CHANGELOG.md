# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## Unreleased

## [0.2.1] - 2026-12-27

### Added

- `bbx context [<id|last|live>]` prints a short, redacted account of a session
  for an AI coding agent to read (or to pipe or paste into one): header, notes,
  and commands with their output, trimmed failures-first to `--max-chars`
  (12 000 by default). `--failures`, `--last N` and `--cmd N` narrow it down.
  Without an id it reads the session being recorded, else the last one. It is
  always redacted, never includes diffs, and frames the text as data between
  randomly named tags (ADR 011, guide in `docs/agents.md`).
- `bbx share [<id>] [--days N]`, `bbx unshare [<id>]` and `bbx start --share`:
  `bbx context` reads only sessions you shared, for 7 days by default. Only you
  can share: it refuses without a terminal or in an AI agent's shell. The share
  is a new file in the session folder, `shared.json`. `bbx list` shows a
  SHARED UNTIL column once a session is shared, and `bbx list --json` a
  `shared_until` field.
- Notes and attachments say who added them. When `bbx note` or `bbx attach`
  is run by an AI agent (detected from `AI_AGENT`, `CLAUDECODE`, `GEMINI_CLI`
  or `CODEX_SANDBOX`), the event gets an optional `by` field (`claude-code`),
  and `bbx show`, the report and the LLM prompt mark it **AI** with the agent's
  name, so an agent's note never reads as yours. It is a label for honest
  agents, not proof: an agent can unset the variables.

### Fixed

- `bbx report --llm`: trimming a long session to the size limit no longer
  leaves out the failures' output while most of the room is unused. Each
  dropped command was counted as 80 characters, though a run of them takes one
  line, so a 114-command session trimmed to 12 000 characters came out at
  2 800. Now a run counts once, and the room left after trimming is given back,
  failures first (ADR 007).
- `bbx show`, `bbx report` and `bbx report --llm` no longer warn that a session
  "didn't finish normally (crash, kill or lost connection)" while it is still
  being recorded, nor that its last line was cut off.

### Security

- New session folders are private (`0700`, also `diffs/` and `attachments/`),
  and every file bbx writes in them is `0600`: the raw files (`events.jsonl`,
  `output.raw`, `meta.json`, diffs), the reports (a `--no-redact` one is not
  redacted) and attached copies (which kept the original's mode). Before, they
  followed the umask (often `0755`/`0644`) and were only private if your home
  folder was. A data folder that already exists keeps its mode; to make older
  sessions private, run
  `chmod -R go-rwx ~/.local/share/cli-blackbox/sessions` (on macOS,
  `~/Library/Application\ Support/cli-blackbox/sessions`).
- Invisible Unicode characters (Unicode's default-ignorable set: zero-width
  characters, bidi controls, variation selectors, Hangul fillers, tag
  characters) are removed before redaction, so they can't split a secret past
  the rules or hide text from you: in the `bbx report --llm` prompt, in
  `report.md` when it is redacted, and in the title a session id is made from.
- `bbx report --llm`: text in the session can no longer close the prompt's
  `<session>` block by writing the tag in capitals (`</SESSION>`); only
  `</session>` was escaped before.
- The per-session secret in bbx's shell markers is no longer part of the
  startup file's name, which showed in the recorded shell's command line
  (`bash --rcfile …`) and `ZDOTDIR` (ADR 002). The startup file that holds it
  now removes itself as soon as the shell has read it: left on disk for the
  whole recording, a program run in it could read the secret and print a
  fake command into the session.

## [0.2.0] - 2026-12-10

### Added

- Install notes for Windows: `bbx` runs inside WSL 2 (native PowerShell
  recording is planned for v0.3).
- zsh support: `bbx start` records zsh when it is your `$SHELL`, with the same
  events as bash (command line, folder, times, exit code, exact output, file
  tracking, notes). It loads your own `.zshenv` and `.zshrc` from your `ZDOTDIR`
  (or one your `.zshenv` sets) through a private, temporary `ZDOTDIR`, and gives
  `ZDOTDIR` back as it was; your `precmd`/`preexec`/`zshexit` hooks, prompt
  (`PROMPT_SUBST`, `RPROMPT`) and instant-prompt frameworks keep working. zsh's
  `PROMPT_SP` mark is left out of command output (ADR 008).
- macOS support (Apple silicon and Intel). Release archives for
  `aarch64-apple-darwin` and `x86_64-apple-darwin`; CI runs clippy and the
  tests on a macOS runner. Sessions are kept in
  `~/Library/Application Support/cli-blackbox/sessions/` there. Both the
  default zsh and `/bin/bash` 3.2 are recorded.
- `bbx import claude-code <transcript|--latest> [--session <id>] [--all]` adds
  the shell commands Claude Code ran to a finished session, read from its
  transcript in `~/.claude/projects/` (or `$CLAUDE_CONFIG_DIR/projects`;
  subagents included): command, what it was
  for, folder, times, exit status and output (up to 64 KiB). Only commands from
  the session's time are added unless `--all`; refused commands are left out;
  importing again adds only new ones. Unreadable transcript lines are skipped
  with a warning (ADR 009).
- `bbx show`, `bbx report` and the `--llm` prompt include the assistant's
  commands in time order, numbered with the user's and marked **AI** / "run by
  the AI assistant"; "How to reproduce" says who ran each part. One left in
  the background or interrupted has no exit status and is not counted as
  failed. Their command lines, descriptions and output are redacted like the
  rest of the report.
- Event schema: new additive event type `assistant_command`.

### Changed

- The static Linux (musl) binaries use mimalloc instead of musl's allocator:
  `bbx report` and `bbx show` are 35–55 % faster on large sessions. Recording
  speed is unchanged, and the binary is about 170 KB bigger (ADR 010).
- A `$SHELL` other than bash or zsh is refused with a hint to run
  `SHELL=$(command -v zsh) bbx start ...` (was: "only bash is supported").

### Fixed

- Recording works with bash 3.2 (the one macOS ships) up to 5.0, not only
  4.4 and newer: the command after a here-document, `exit 3` and the history
  check no longer depend on bash 5.1 behaviour, an array `PROMPT_COMMAND` no
  longer stops the recording before 5.1, and `--track-files` works without
  `{var}` redirections or `read -t 0`.
- Ctrl-D at the prompt no longer logs a phantom "never finished" command on
  bash 3.2 to 4.2, nor with `set -T` on any version.
- The session socket fits macOS's shorter limit for socket paths (104 bytes);
  without `XDG_RUNTIME_DIR` it goes in a private folder in the temp dir.
- A command line longer than about 64 KiB (a big pasted here-document) is
  recorded instead of being lost with two `marker_error` warnings; the limit
  is now 1 MiB.
- bash: a `DEBUG` trap from your `~/.bashrc` (starship without bash-preexec,
  VS Code's shell integration) keeps running in a recorded session; it was
  replaced by bbx's. It no longer runs for bbx's own prompt code, which tools
  that time commands took for the start of your next command.
- bash before 5.3 with bash-preexec (atuin, iTerm2 and WezTerm shell
  integration): the first command of each session, function definitions and
  `( ... )` lines are recorded; they were lost.
- The macOS release archives list the licenses of the crates only macOS
  builds use.

### Security

- serde_json 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650, RUSTSEC-2026-0659)
  and serde 1.0.230 (the previous serde release was yanked).

## [0.1.0] - 2026-12-03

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
- Documentation: event schema, session layout, ADR 001 to ADR 004,
  features, testing guide, development log, use cases.
- `scripts/check.sh` and `scripts/measure-latency.py`.
- `bbx start --track-files`: notes which files named in a command it created,
  modified or deleted (size, lines added/removed) and saves the change as a
  replayable diff in `diffs/<seq>.diff`. Sensitive, binary and large files are
  never read; a deleted file's content is never saved (ADR 003).
- Event schema: optional `files` field on `command`; `meta.json`: optional
  `track_files`.
- Help that guides the user: `bbx --help` has a quick start, where sessions are
  kept and the environment variables; `bbx start --help` explains what is
  recorded and exactly which files `--track-files` never reads; commands not
  implemented yet are marked in the list.
- `scripts/measure-latency.py` also measures `--track-files`.
- `bbx report <id>` writes `report.md`, a readable account of a session made
  without an LLM: summary, timeline, each command with cleaned and trimmed output,
  what failed, files changed, how to reproduce, open questions (ADR 004).
- Report: each failure says what was tried next (the next command with the same
  program, within 5 commands) and whether it worked, or that it wasn't run again.
- Report without `--track-files`: a "Files touched" section lists the commands
  that removed, moved or copied files (`rm`, `mv`, `cp`, …), whose effect
  nothing recorded.
- `bbx report last` reports on the most recent session.
- `bbx show <id|last>`: session timeline in the terminal, with `--output`,
  `--failed`, `--cmd N` and `--color auto|always|never` (honours `NO_COLOR`).
- `bbx rm <id|last>…` deletes sessions, with confirmation unless `-y`.
- `bbx completions <shell>` prints shell completions.
- `bbx list --json` with stable field names.
- Sessions can be named by full id, `last` or a unique prefix in `report`,
  `show` and `rm`.
- `bbx note <text>` adds a note to the running session (`-` reads it from
  stdin, up to 64 KiB); prints nothing on success.
- `bbx attach <path>` copies a file into the session's `attachments/` (unique
  safe names like `scope-2.png`); refuses folders, devices, files over
  `--max-size` (default 50M) and, unless `--force`, files that look like secrets.
- `--session <id|last>` on both adds a note or file to a finished session.
- Recorded shells get `BBX_SESSION_SOCKET`, the recorder's private Unix socket
  (ADR 005).
- `bbx report` redacts secrets by default: known token formats, private key
  blocks, passwords in URLs, command lines and `~/.netrc`, `password=`/`token=`
  style values and random-looking strings after a word like `key`. Each becomes
  `[REDACTED:<rule>]`; the report and stderr say how many per rule. Raw session
  files stay unredacted (ADR 006).
- `bbx report --no-redact` turns redaction off (said at the top of the report);
  `--redact-pii` also redacts email and IPv4 addresses.
- Redaction of HashiCorp Vault tokens (`hvs.`, `hvb.`, `hvr.`), Hugging Face
  tokens (`hf_…`), `~/.pgpass` passwords, private key bodies without their
  BEGIN line, and a file that is only a base64 WireGuard key (`cat wg.key`).
- `bbx report --llm ollama|anthropic`: an optional LLM write-up of the session
  in `report-llm.md`; `report.md` is written first and never changes. Options
  `--model`, `--dry-run`, `--yes`, `--max-prompt-chars`, `--timeout`; settings
  `BBX_OLLAMA_URL`, `BBX_OLLAMA_MODEL`, `BBX_ANTHROPIC_URL`,
  `BBX_ANTHROPIC_MODEL`, `ANTHROPIC_API_KEY` (ADR 007).
- The LLM prompt is always redacted, also with `--no-redact`; bbx asks before
  sending a session off the machine (`--yes` in scripts), and `--dry-run`
  prints the exact prompt without sending anything.

### Fixed

- Pressing Ctrl-D at the prompt no longer records a phantom "never finished"
  copy of the previous command; the same applies when the session is stopped
  while idle at the prompt.
- `bbx show` and `bbx report` skip a damaged line in the middle of
  `events.jsonl` with one warning that gives the line numbers, instead of
  failing.
- `last` (in `show`, `report`, `rm` and `note --session`) is the session that
  started last; ids are no longer compared as text. `bbx list` is ordered by
  start time.
- `bbx show`, `bbx list` and `report.md` print control characters in titles,
  notes, attachment names and commands as escapes (`\e`, `\x07`) instead of
  sending them to the terminal.
- Redaction no longer replaces `public key:` values, `kernel signing key:`
  certificate ids, UUIDs after `session id`, or calls in code such as
  `password = getpass.getpass()`.
- A secret typed in the session title no longer ends up in the session id and
  folder name.
- "How to reproduce" leaves out `bbx note` and `bbx attach`.

- bbx no longer panics (exit 101) when its stderr can't be written, e.g. when
  the terminal went away; it keeps recording and exits with the shell's status.

- `bbx list` no longer counts the `exit` that closed a session as a command.
- Report: "How to reproduce" dropped lines that start with `cd` or a viewer but
  do more (`cd BSP && rm -r old`); they are kept now, followed by a fresh `cd`.
- Report: lines that differ only in quoted text (git's `Submodule path '…':
  checked out '…'`) are collapsed as similar; problem lines keep their names.
- Redaction: attachment stored names are redacted (they come from the file's
  name); quoted option values with spaces (`mysql -p"a b"`, `--password 'a b'`,
  `curl -u 'user:a b'`) go whole; GitHub, GitLab and Slack tokens glued to a
  word (`\e[31mghp_…` typed in a command) are found; test results (`PASS: 3`,
  `PASS: tests/foo.test`) and parser errors (`Unexpected token: ')'`) are kept.
- Report: diffs are read only from the session's `diffs/` folder (no `..`,
  absolute paths, symlinks or pipes named in `events.jsonl`); `report.md.tmp`
  is never written through a symlink.
- `bbx attach --max-size 18446744073709551615` no longer overflows.
- `bbx rm` refuses a session recorded in another terminal (its `events.jsonl`
  is locked) instead of only warning; with `--yes` it deleted the recording.

[Unreleased]: https://github.com/jcobe21/cli-blackbox/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/jcobe21/cli-blackbox/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/jcobe21/cli-blackbox/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/jcobe21/cli-blackbox/releases/tag/v0.1.0
