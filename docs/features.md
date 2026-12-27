# Features: what works today

> Last verified: **2026-10-22** (milestone M1, file tracking, M3 report), on Fedora 44,
> bash 5.3.9, Rust 1.99.1. How each item was checked is in [testing.md](testing.md).
> Commands, notes, attachments and redaction re-checked as a user on **2026-11-27**
> ([validation run](qa/2026-11-27-validation.md)).
> zsh support added and checked on **2026-12-03** with zsh 5.9 (ADR 008).

Legend: ✅ works and has an automated test · 🔎 checked by hand (scripted) only ·
⏳ planned.

## Commands

| Command | Status | Notes |
|---|---|---|
| `bbx start "<title>"` | ✅ | Records your `$SHELL`, bash or zsh, until you type `exit` or press Ctrl-D. |
| `bbx start --track-files "<title>"` | ✅ | Also saves the changes commands make to the files they name (see below). Off by default. |
| `-h` / `--help` | ✅ | `-h` is a summary; `--help` adds a quick start, where sessions are kept and the environment variables. `bbx <command> --help` (or `bbx help <command>`) explains each command; `bbx start --help` lists exactly which files are never read. Unimplemented commands are marked as such. |
| `bbx list` | ✅ | One row per session: id, start time, duration, number of commands (the closing `exit` isn't counted), title. |
| `bbx show <id\|last\|prefix>` | ✅ | Timeline in the terminal: relative time, duration, ✓/✗ exit code, cwd changes, notes, attachments, file changes. `-o/--output` adds cleaned and trimmed output, `--failed` shows only failures, `--cmd N` shows one command's full output (same numbering as `report`). Colour only on a TTY, honours `NO_COLOR`, `--color auto\|always\|never`. Works on unfinished sessions, on a cut-off last line and on damaged lines in the middle of `events.jsonl` (skipped, with a warning on stderr; QA-07, fixed 2026-12-03). Not redacted. |
| `bbx rm <id\|last>…` | ✅ | Deletes sessions. Asks on a TTY unless `-y`. Refuses a session that is being recorded, in this terminal or another one (since 2026-11-27), and anything outside the sessions folder (`..`, absolute paths, symlinks). |
| `bbx completions <shell>` | ✅ | Prints shell completions (bash, zsh, fish, …). |
| `bbx list --json` | ✅ | Machine-readable list with stable fields: `id, path, title, host, started_at, ended_at, duration_secs, commands, shared_until` (`null` unless shared with AI agents, added 2026-12-27). `bbx list` shows a SHARED UNTIL column once a session is shared. |
| Session ids | ✅ | `report`, `show` and `rm` accept a full id, `last`, or a unique prefix. An ambiguous prefix lists the matches. `last` is the session that started last, by `started_at` in `meta.json` (before 2026-12-03 ids were compared as text, so `-10` lost to `-9`). |
| `bbx note <text>` | ✅ | From inside a session: adds a note, logged in order between the commands around it. `-` reads it from stdin (up to 64 KiB). Prints nothing on success. Run by an AI agent (`AI_AGENT`, `CLAUDECODE`, … set), the note records which one (`by`) and is marked **AI** in `show`, the report and the LLM prompt; `bbx attach` likewise. |
| `bbx attach <path>` | ✅ | From inside a session: copies a file into `attachments/` under a safe, unique name (`scope-2.png`). Refuses folders, devices, files over `--max-size` (default 50M) and, unless `--force`, files that look like secrets (same rules as `--track-files`). |
| `--session <id\|last>` on `note`/`attach` | ✅ | Adds a note or file to a finished or killed session after the fact. Refuses a session that is still recording. |
| `BBX_SESSION_SOCKET` | ✅ | Private Unix socket of the recorder (`$XDG_RUNTIME_DIR/bbx/`), removed on exit, SIGTERM and panic; a socket left by `kill -9` is tidied up (ADR 005). |
| `bbx report <id>` | ✅ | Writes `report.md` in the session folder: a readable account, made on this machine without an LLM (see below). `bbx report last` for the most recent session. Secrets are redacted (see below). |
| `bbx report --no-redact` / `--redact-pii` | ✅ | No redaction, said at the top of the report; or also redact emails and IPv4 addresses (`127.*` and `0.0.0.0` kept). |
| `bbx import claude-code <transcript\|--latest>` | ✅ | Adds the shell commands Claude Code ran to a finished session (`--session`, default `last`); see below. |
| `bbx report --llm ollama\|anthropic` | ✅ (fake server) | Also writes `report-llm.md`, an LLM write-up of the redacted session (see below). `report.md` is written first and is unchanged. Not yet run against a real Ollama or the real Anthropic API. |

## Recording (`bbx start`)

### What gets recorded

| Feature | Status |
|---|---|
| Every command line, with the folder it ran in, start/end time and exit code | ✅ |
| The exact output of each command (byte range in `output.raw`, colors included) | ✅ |
| Commands that fail (`false` → 1, `ls /missing` → 2, functions returning 7…) | ✅ |
| Ctrl-C on a running command: recorded with exit code 130, recording continues | ✅ |
| `exit 3` / Ctrl-D: session ends, `bbx` exits with the shell's code; Ctrl-D adds no command (QA-01, fixed 2026-12-03) | ✅ |
| Your own `PS0` keeps working (bbx appends an invisible part to it, ADR 002) | ✅ |
| Multi-line commands (heredocs) and Unicode, kept verbatim | ✅ |
| Compound lines: `a && b; c`, pipelines, aliases | ✅ / 🔎 |
| Function definitions and subshells `( … )`, with their exit code (output not attributed, see limits) | ✅ |
| Commands hidden from history (`HISTCONTROL=ignorespace`) | ✅ |
| Empty lines, cancelled lines, tab completion: **not** recorded as commands | ✅ |
| Large output (5.4 MB from `seq 1 700000`, 4.4 MB from a real `sudo dnf upgrade`) and binary output (`/dev/urandom`) | 🔎 |
| Session metadata: host, user, shell, folder, start/end time (`meta.json`) | ✅ |

### Your shell keeps working as usual ("zero friction")

| Feature | Status |
|---|---|
| Your `~/.bashrc` is loaded (prompt, aliases, functions) | ✅ (test rc) / 🔎 (real Fedora rc) |
| Your own `PROMPT_COMMAND` (string or array) and `DEBUG`/`EXIT` traps keep working | ✅ |
| zsh: your `.zshenv` and `.zshrc` are loaded from your `ZDOTDIR` (or one your `.zshenv` sets, or `$HOME`); `ZDOTDIR` is given back as it was (exported or not), so `compinit` and plugins use your folder | ✅ |
| zsh: your `precmd`/`preexec`/`zshexit` hooks see the real `$?`; `PROMPT_SUBST`, multi-line prompts, `RPROMPT` and instant-prompt frameworks (stdout redirected while loading) keep working | ✅ (simulated framework) |
| zsh: the `PROMPT_SP` mark (`%` after output without a final newline) is not counted as the command's output | ✅ |
| Your prompt still sees the right `$?` | ✅ |
| Full-screen programs: `less`, `vi`, `nano` | 🔎 (`nano` by hand) |
| Window resize reaches the shell (`stty size` 30×100 → 40×120) | 🔎 |
| Other terminal integrations (OSC 133, etc.) pass through untouched | ✅ |
| `bbx`'s markers never appear on screen or in `output.raw` | ✅ |
| Overhead per command: ~1.0 ms vs 0.08 ms for plain bash (Enter → next prompt, release build, 2026-11-26) | 🔎 |

### Never lose data

| Situation | Result | Status |
|---|---|---|
| `kill` (SIGTERM) or SSH drop (SIGHUP) | Session closed cleanly (`session_end`, `ended_at`), terminal restored to normal | ✅ / 🔎 |
| The command running at that moment | Kept as "started, never finished" (not a made-up exit code) | ✅ |
| `kill -9` of `bbx` | Everything up to that moment is readable; `bbx list` shows "unfinished" | ✅ |
| A background job still running after `exit` | Session still ends promptly | ✅ |
| Disk error while recording | Shell keeps working; a warning is printed at the end | not tested yet |

### Safety checks

| Situation | Result | Status |
|---|---|---|
| Not in a terminal (e.g. `bbx start x < /dev/null`) | Refused, nothing created | ✅ |
| `$SHELL` is neither bash nor zsh | Refused with a hint, nothing created | ✅ |
| `bbx start` inside a recording | Refused, nothing created | ✅ |
| Title with `/`, `..`, `;` | Turned into a safe folder name (`etc-passwd-rm-rf`) | ✅ |
| Fake markers in output (e.g. `cat` of an old recording) | Ignored: markers carry a per-session secret | ✅ |

## File changes (`bbx start --track-files`)

Off unless asked for. Design and reasons: [ADR 003](decisions/003-file-change-tracking.md).

| Feature | Status |
|---|---|
| Files named in a command (`nano x`, `sed -i … x`, `cp a b`, `echo … >> x`, `2> err.log`) are compared before and after it | ✅ |
| Event notes `created` / `modified` / `deleted`, sizes and `+N −M` lines | ✅ |
| The change itself saved as a diff in `diffs/<seq>.diff` | ✅ |
| Saved diffs replay with `patch -d / -p1 < diffs/<seq>.diff` (recreates the file from scratch) | ✅ |
| Instant changes by bash itself (`echo x > f`, `>> ~/.bashrc`) are caught, via a short handshake with the hook | ✅ (20/20 🔎) |
| Real editors: `vi` edit recorded with its diff | 🔎 |
| Never read, only noted by name: sensitive files (`.ssh/`, `.env`, `*.key`, `*token*`…, full list in `bbx start --help`), binary, over 1 MiB, unreadable | ✅ |
| Old content of a deleted file never saved | ✅ |
| Saved without edits (only the timestamp changed): not recorded | ✅ |
| Folders: only creation / removal | ✅ |
| `~/…`, quotes, escapes, here-documents; `$VAR`, globs, `~user` skipped | ✅ |
| Slow or stuck filesystem: tracking switches itself off after 1 s, with a warning at the end | not tested yet |
| Cost: +0.14 ms per command, ≈ +0.6 ms when a file is involved | 🔎 |
| Without the flag: no pipe, no waiting, no file is looked at | ✅ |

## Report (`bbx report <id>`)

Made without an LLM, the same every time. Design and reasons:
[ADR 004](decisions/004-deterministic-report.md).

| Feature | Status |
|---|---|
| Sections: summary, timeline, each command with its output, what failed, files changed (with `--track-files`), how to reproduce, open questions | ✅ (snapshot) |
| Output cleaned: colours, window titles and Fedora's `OSC 3008` removed; progress bars (`\r` and cursor-up redraws) reduced to their final state | ✅ |
| Full-screen programs (`nano`, `vi`, `less`): noted, their screen drawing left out | ✅ |
| Long output trimmed: first 5 lines, lines that look like problems (`error`, `warning`, `denied`, …) with 1 line around them, last 20 (50 if the command failed) | ✅ |
| Runs of similar lines (`ping`, build progress, git's `Submodule path '…'` lines) collapsed to first and last; problem lines only when they differ in numbers | ✅ |
| "What failed": what was tried next (same program within 5 commands) and whether it worked, or "not run again". A fact, not a claim that it was the fix | ✅ (snapshot) |
| "Files touched" (tracking off): commands that removed, moved or copied files (`rm`, `mv`, `cp`, `rsync`, `ln`, `dd`…), any part of `a && b` | ✅ (snapshot) |
| "How to reproduce": successful commands in order with `cd`; viewers (`ls`, `cat`…) and failed attempts left out, but not lines that also do something (`cd x && rm y`); editor changes replayed with `patch` | ✅ (snapshot) |
| The `exit` that closed the session is left out | ✅ |
| Real sessions: 4.4 MB `dnf upgrade` → 157-line report in 0.04 s, keeping its one download error | 🔎 |
| Output over 8 MiB: only its first 1 MiB and last 7 MiB are read, so memory stays bounded | not tested yet |

## Redaction (`bbx report`)

Only `report.md` is redacted; `events.jsonl`, `output.raw`, `diffs/`, `bbx show`
and `bbx list` keep everything. Design and reasons: [ADR 006](decisions/006-redaction.md).

| Feature | Status |
|---|---|
| Known token formats: GitHub, GitLab, Slack, Stripe, Google, AWS, OpenAI, Anthropic, npm, Vault (`hvs.`/`hvb.`/`hvr.`), Hugging Face (`hf_`), JWTs | ✅ / 🔎 |
| Private key blocks (OpenSSH, PKCS#8, RSA, PGP), also cut ones; key bodies without their BEGIN line; a file that is only a 32-byte base64 key (`cat wg.key`) | ✅ / 🔎 |
| Passwords in URLs, `mysql -p…`, `sshpass -p`, `curl -u`, `--password`, `Authorization:` headers, `~/.netrc`, `~/.pgpass` | ✅ / 🔎 |
| Values of `password=`, `*_TOKEN=`, `secret:`, `api_key=`, WireGuard `PrivateKey`/`PresharedKey`, kubeconfig `client-key-data` | ✅ / 🔎 |
| Random-looking strings right after `key`, `token`, `session id`, … | ✅ |
| Title, command lines, output, notes, attachment paths and diffs, before trimming | ✅ |
| A token in the title is left out of the session id and folder name | ✅ |
| Kept: git SHAs, UUIDs, checksums, image digests, base64 in build logs, hex dumps, addresses like `0x08000000`, long paths | ✅ / 🔎 |
| Kept: `public key: …`, `kernel signing key: <hex>`, a UUID after `session id`, `password = getpass()` and other calls in code | ✅ |
| `bbx: redacted N secrets (…)` on stderr and in the report's header | ✅ |

## LLM write-up (`bbx report --llm`)

Optional; nothing else needs it. Design and reasons:
[ADR 007](decisions/007-llm-write-up.md). Every item below is tested against a
fake HTTP server on 127.0.0.1: no test uses a network or a real API key.

| Feature | Status |
|---|---|
| `report-llm.md` next to `report.md`: summary, what was tried, root cause and fix, reproduction steps, open questions, citing commands as `(#N)`; headed as an LLM text naming the model | ✅ |
| Ollama (`POST /api/chat`), default `http://localhost:11434`, model `llama3.2`; `BBX_OLLAMA_URL`, `BBX_OLLAMA_MODEL`, `--model`; context window sized from the prompt | ✅ |
| Anthropic Messages API, key from `ANTHROPIC_API_KEY`, default model `claude-opus-5-5`; `BBX_ANTHROPIC_URL`, `BBX_ANTHROPIC_MODEL`, `--model` | ✅ |
| The prompt is always redacted, also with `--no-redact` (which only concerns `report.md`); `--redact-pii` applies to it too. No planted secret reaches a request body, for either provider | ✅ |
| Before anything leaves the machine (Anthropic, or Ollama on another host): where, how much, what was redacted, then `[y/N]`; without a terminal, refused unless `--yes` | ✅ |
| `--dry-run` prints the exact prompt and sends nothing (no key needed) | ✅ |
| Prompt limited to `--max-prompt-chars` (48 000): quiet commands' output goes first, failures and their neighbours are kept longest, and the model is told what was left out | ✅ |
| Clear errors: Ollama not running, model not pulled, missing or refused key, unknown model, rate limit, overload, refusal, timeout (`--timeout`, 300 s); `report.md` is kept and the exit status is 1 | ✅ |
| The API key is never printed, sent only over https (or to loopback), and never to another host (no redirects) | ✅ |
| Output limit reached: the write-up says it may be cut off | ✅ |

## AI assistant commands (`bbx import claude-code`)

Added 2026-12-04, not released yet. Design and reasons:
[ADR 009](decisions/009-assistant-command-import.md).

| Feature | Status |
|---|---|
| Reads the `Bash` calls of a Claude Code transcript and their results: command, description, folder, time asked, time answered, exit status (`0`, `Exit code N`, or unknown) and output | ✅ |
| `--latest`: newest transcript in `$CLAUDE_CONFIG_DIR/projects` or `~/.claude/projects`; the subagents' transcripts (`<id>/subagents/*.jsonl`) are read too | ✅ |
| Only commands asked for during the session (`--all` adds the rest); refused ones (permission denied, rejected, blocked) left out and counted | ✅ |
| Importing the same transcript again adds only new commands (by tool-use id) | ✅ |
| Only into a finished session, under the same lock as `note --session` | ✅ |
| Output capped at 64 KiB (head and tail, cut at line breaks) | ✅ |
| Unreadable lines (not JSON, a call without its command or time) skipped with one warning; never a panic on any input | ✅ (property test) |
| `show`, `report` and the LLM prompt: in time order, numbered with the user's commands, marked **AI** / `AI` / "run by the AI assistant", with what the assistant said they were for | ✅ (snapshot) |
| "How to reproduce" says who ran each run of lines; a command left in the background is "in background" and an interrupted one "interrupted", neither a failure; the summary counts both | ✅ (snapshot) |
| Into a session that is still recording: refused, with the advice to end it first | ✅ (end to end) |
| A killed session (no end time) ends at its last recorded event, not at an earlier import | ✅ |
| A result line with half an emoji (a lone UTF-16 surrogate escape, from output cut by Claude Code) is still read | ✅ |
| Redaction covers their command lines, descriptions and output | ✅ |
| Real transcripts (6 files on the dev machine, up to 453 commands): no unreadable lines, under 1 s, re-import adds nothing | 🔎 |
| Pre-release pass 2026-12-10: real transcripts up to 26 MB and 466 calls with 8 subagent files, debug build: import ≤ 0.4 s, report ≤ 1.2 s, ≤ 20 MB; balanced fences in every report | 🔎 |

## AI agents (`bbx context`, `bbx share`)

Added 2026-12-27, not released yet. Design and reasons:
[ADR 011](decisions/011-context-for-agents.md); guide: [agents.md](agents.md).

| Feature | Status |
|---|---|
| `bbx context [<id\|last\|live>]`: short account of a session on stdout (header, notes with their author, commands numbered like `show`), which session and what was redacted on stderr | ✅ |
| Without an id: the session being recorded (`BBX_SESSION_ID` inside it; elsewhere the live one whose log changed last, found by the recorder's lock), else the last one | ✅ |
| Trimmed to `--max-chars` (12 000, at least 2 000) by ADR 007's failures-first budget, shared with the `--llm` prompt; what was left out is said | ✅ |
| `--failures`, `--last N`, `--cmd N` (one command in full, at most 64 KiB, head and tail) | ✅ |
| Always redacted (`--redact-pii` optional, no `--no-redact`); invisible Unicode removed before redaction (also in the `--llm` prompt, a redacted `report.md` and the session id); control characters written out | ✅ |
| Framed as data: random `<bbx-data-…>` tags, a preamble outside them, closing tags in the text escaped in any letter case | ✅ |
| Diffs never included; attachments by name only; AI assistant commands marked | ✅ |
| Only shared sessions; a refusal prints nothing of the session and says what to run | ✅ (end to end) |
| `bbx share [<id>] [--days N]` (7, 1–365), `bbx start --share`: `shared.json` (`0600`); refused without a terminal or in an agent's shell | ✅ (end to end) |
| `bbx unshare [<id>]`; an expired or unreadable share counts as not shared | ✅ |

## Listing (`bbx list`)

| Feature | Status |
|---|---|
| Sessions oldest first (by start time), aligned columns, local start time | ✅ |
| Unfinished sessions marked `unfinished` | ✅ |
| Damaged sessions still listed, with `?` where `meta.json` or the log can't be read | ✅ |
| Friendly message when there are no sessions | ✅ |
| Control characters in titles, notes, names and commands are written out (`\e`, `\x07`) in `list`, `show` and `report.md`, so they can't drive the terminal | ✅ |

## Installation

| Feature | Status |
|---|---|
| Single static binary (`x86_64-unknown-linux-musl`, 1.3 MB, no dependencies) | 🔎 |
| macOS (Apple silicon, Intel): builds and passes clippy for both; tests and release binaries on the CI macOS runner | 🔎 |
| bash 3.2 to 5.x (macOS ships 3.2): recording tests pass on 3.2, 4.0, 4.1, 4.2, 4.4, 5.0, 5.1, 5.2 | ✅ |
| Sessions in `~/.local/share/cli-blackbox/sessions/` (macOS: `~/Library/Application Support/cli-blackbox/sessions/`), or `$BBX_DATA_DIR` | ✅ |

## Known limitations

- **bash and zsh only.** fish, PowerShell and others are refused.
- **zsh:** a `precmd` *function* (not a hook added with `add-zsh-hook`) runs before
  bbx's hook, so what it prints is counted as the previous command's output;
  hooks removed later in the session (`precmd_functions=()`) stop the recording
  of commands; `exec zsh` starts a shell without hooks. Real oh-my-zsh and
  powerlevel10k setups are simulated in the tests, not yet tried by hand (ADR 008).
- **Old bash does less, with or without bbx:** before 4.0 a here-document is
  recorded by its first line only (bash keeps no more in history); before 5.1
  only the first element of an array `PROMPT_COMMAND` runs.
- **Hidden pipelines (bash):** a command hidden from history (starts with a space) is
  recorded from `$BASH_COMMAND`, which may show only its first part. zsh records
  the whole line.
- **Function definitions and subshells (bash)** get the right exit code, but their output
  isn't linked to them (it is in `output.raw`, just before the event). Recorded only
  if saved to history. zsh reports them like any other line.
- **Nested shells** (`ssh`, `sudo -i`, `docker exec`): their commands are recorded
  as one big command, not one by one.
- **bash-preexec on bash before 5.3** (atuin, iTerm2 and WezTerm shell
  integration): bbx records every line, but bash-preexec's own `preexec`
  functions miss the first command of each recorded session.
- **`bind -x` key bindings on bash 3.2** run code at the prompt that bash 3.2
  doesn't mark as such: it is recorded as a command, and the next line typed
  isn't. bash 4.0 and newer are not affected.
- **`kill -9` of `bbx`** can't restore the terminal: type `reset` and press Enter.
- **Ctrl-C pressed while `bbx` is starting** stops `bbx` itself, like any program.
- **File tracking only sees files named in the command.** `make`, `git checkout`,
  package managers and scripts change files without naming them; those changes
  are not tracked. Neither are names only the shell can work out (`$VAR`, `*.txt`).
- **File tracking skips function definitions and `( … )` subshells**: bash reports
  them only after they ran.
- **Imported AI commands:** times are when the assistant asked and when the
  answer came back, so they include time spent waiting for your approval. Edits
  made through the assistant's own file tools aren't commands and aren't
  imported. An import renumbers the commands after it. `bbx list` counts only
  your own commands. Claude Code's format is undocumented and may change.
- **Diffs contain file content** (the changed lines and 3 lines of context). That
  is the point of `--track-files`; the report redacts them, the files in `diffs/`
  are kept as recorded.
- **Progress bars make output large:** a 12-minute `dnf upgrade` stored 4.4 MB
  in `output.raw`. The report trims it (ADR 004); `output.raw` itself has no cap
  yet (open question).
- **Redaction misses secrets with no known format or name**, such as a
  password printed on its own line. It also replaces some harmless values:
  `wg pubkey` output (a public key alone looks like `cat wg.key`), a value
  after `password:` at the end of a line. Check the report before sharing.
- **Ctrl-D at the prompt** still records a phantom "never finished" copy of the
  last command after `shopt -u promptvars`, or on bash 4.3: the fix (QA-01)
  relies on `PS0` being expanded (ADR 002), and before 4.4 on what
  `$BASH_COMMAND` holds in a trap, which works up to bash 4.2 only.
- **A damaged line in the middle of `events.jsonl`** is skipped with a warning
  by `show` and `report` (QA-07); what it held (a command, a note) is missing
  from the timeline.
- **The report's cleaner is not a full terminal:** no line wrapping, wide
  characters count as one column, and absolute cursor moves outside full-screen
  programs are approximate.
- **A line cancelled with Ctrl-C while still being typed** (e.g. at bash's `>`
  continuation prompt) is recorded as a command stopped with Ctrl-C (130), though
  it never ran. From inside bash it looks the same as `( sleep 100 )` stopped with
  Ctrl-C (found 2026-10-21).
- **LLM write-up:** redaction can only hide what its rules know, so the model
  may get a secret with no known format (the consent message says so). Not
  yet tried against a real Ollama or the real Anthropic API; Anthropic answers
  are not streamed, so a very slow one hits `--timeout`.
- **Partly tested by a person:** the first manual run (2026-10-20) passed; the
  rest of the manual checklist in [testing.md](testing.md) closes M1.

- **Imported AI commands can show exit 0 after a failure:** when Claude Code
  doesn't treat a non-zero exit as an error (a `grep` with no match), its
  transcript holds no exit code, so `bbx import` records 0.