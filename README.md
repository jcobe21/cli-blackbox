# cli-blackbox

[![CI](https://github.com/jcobe21/cli-blackbox/actions/workflows/ci.yml/badge.svg)](https://github.com/jcobe21/cli-blackbox/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

**A flight recorder for your terminal: record a debugging session, get a readable, reproducible report.**

`bbx` runs your shell inside a recorder and keeps what happened: every command,
its output, exit code, timing, your notes and attached files. When you are done,
it writes a Markdown report. Everything stays on your machine.

## Why

After three hours of debugging, nobody remembers what was tried, in what order,
what the error actually said, or which command finally fixed it. Setting up a
machine whose dependencies were installed by hand years ago, bringing up a
board, chasing a driver issue: the knowledge is in the scrollback, and the
scrollback is gone. `bbx` keeps it. See [docs/use-cases.md](docs/use-cases.md)
for the situations that shaped the design.

## Demo

![bbx records a session where the tests fail until the database container is started, then writes a report of what failed, what was tried next and how to reproduce it, with a password redacted](docs/demo.gif)

<sub>The project in the demo is simulated so it can be re-recorded anywhere: see [demo/](demo/).</sub>

```bash
bbx start "Checkout API test fails"       # opens a recorded shell
# ... work as usual ...
bbx note "restarted the db, now tests pass"
bbx attach ./scope_capture.png
exit                                      # ends the recording
bbx list
bbx show last
bbx report last                           # writes report.md
bbx report last --llm ollama              # optional: an LLM write-up too
bbx share last && bbx context last        # optional: let your AI agent read it
```

## Install

Linux (x86_64 and aarch64) and macOS (Apple silicon and Intel). On Linux `bbx`
is a single static binary; on macOS it needs only the system libraries. No root
and no runtime dependencies. On Windows, use WSL (see [Windows](#windows)).

### Download a release

Pick the archive for your architecture from the
[releases page](https://github.com/jcobe21/cli-blackbox/releases), then verify and install it:

```bash
VERSION=0.2.0
TARGET=x86_64-unknown-linux-musl          # or aarch64-unknown-linux-musl,
                                          # aarch64-apple-darwin, x86_64-apple-darwin
BASE=https://github.com/jcobe21/cli-blackbox/releases/download/v$VERSION

curl -fLO "$BASE/bbx-$VERSION-$TARGET.tar.gz"
curl -fLO "$BASE/SHA256SUMS"
sha256sum -c SHA256SUMS --ignore-missing

tar xzf "bbx-$VERSION-$TARGET.tar.gz"
install -Dm755 "bbx-$VERSION-$TARGET/bbx" ~/.local/bin/bbx
bbx --version
```

Make sure `~/.local/bin` is on your `PATH`. On macOS, which has neither
`sha256sum` nor `install -D`, use instead:

```bash
grep " bbx-$VERSION-$TARGET.tar.gz" SHA256SUMS | shasum -a 256 -c
mkdir -p ~/.local/bin && install -m755 "bbx-$VERSION-$TARGET/bbx" ~/.local/bin/bbx
```

The macOS binaries are not signed. Downloaded with `curl` they just run; a copy
downloaded with a browser needs `xattr -d com.apple.quarantine bbx` once.

### macOS notes

- `bbx` records your `$SHELL`, which on macOS is zsh by default. To record
  bash instead, start with `SHELL=/bin/bash bbx start "…"`: the bash 3.2 that
  comes with macOS works, and so does a newer one from Homebrew.
- Like `bash` typed in a terminal, a recorded bash reads `~/.bashrc`, not
  `~/.bash_profile`.

### Windows

Native Windows is not supported yet: `bbx` records a Unix shell through a
pseudo-terminal and shell hooks. Recording PowerShell natively is planned for
v0.3. Until then, use it inside
[WSL 2](https://learn.microsoft.com/windows/wsl/install) instead, where it is the
plain Linux binary:

- Inside your WSL distribution, follow the Linux steps above with
  `TARGET=x86_64-unknown-linux-musl` (or `aarch64-unknown-linux-musl` on Arm
  PCs).
- `bbx` records the WSL shell (bash or zsh), not PowerShell. Windows programs
  you start from it (`notepad.exe`, `git.exe`, …) are recorded like any other
  command.
- Sessions are stored in the Linux file system
  (`~/.local/share/cli-blackbox/sessions/`). From Windows, open them at
  `\\wsl$\<distro>\home\<user>\.local\share\cli-blackbox\sessions`.

### Build from source

You need a stable Rust toolchain (1.88 or newer). In one line:

```bash
cargo install --locked --git https://github.com/jcobe21/cli-blackbox
```

Or from a clone:

```bash
git clone https://github.com/jcobe21/cli-blackbox
cd cli-blackbox
cargo build --release
install -Dm755 target/release/bbx ~/.local/bin/bbx
```

For a fully static binary, add the musl target. It also needs `clang`, which
compiles the C parts of `ring` (TLS for the optional LLM providers) for musl:

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

## Quick start

```bash
bbx start "Fix the failing build"   # your normal bash or zsh, now recorded
make                                # ... run, fail, investigate ...
bbx note "the linker error is the missing libfoo-dev"
sudo apt install libfoo-dev
make
exit

bbx list                            # past sessions
bbx show last --failed              # only the commands that failed
bbx report last                     # report.md inside the session folder
```

Anywhere an `<id>` is expected you can write `last` or a unique prefix of the
session id.

## Commands

| Command | What it does |
|---|---|
| `bbx start [--track-files] "<title>"` | Record a session of your shell (`$SHELL`: bash or zsh). `--track-files` notes which files named in a command were created, modified or deleted, and saves the diff. |
| `bbx note "<text>"` / `bbx note -` | Add a note, from the text or from stdin. Works inside a session, or afterwards with `--session <id>`. |
| `bbx attach <file>` | Copy a file into the session. |
| `bbx list [--json]` | List recorded sessions. |
| `bbx show <id\|last> [--output] [--failed] [--cmd N]` | Timeline of a session in the terminal; `--output` includes command output, `--failed` only failures, `--cmd N` one command. |
| `bbx report <id\|last> [--no-redact] [--redact-pii] [--llm ollama\|anthropic]` | Markdown report; secrets are redacted unless `--no-redact`, and `--redact-pii` also hides emails and IP addresses. `--llm` adds an optional LLM write-up ([below](#optional-llm-write-up)). |
| `bbx import claude-code <transcript\|--latest> [--session <id>] [--all]` | Add the shell commands Claude Code ran to a finished session ([below](#ai-assistant-commands)). |
| `bbx context [<id\|last\|live>] [--failures] [--last N] [--cmd N]` | Print a short, redacted account of a shared session for an AI agent to read ([below](#ai-agents-reading-a-session)). |
| `bbx share [<id>] [--days N]` / `bbx unshare [<id>]` | Let AI agents read a session with `bbx context` (7 days by default), or stop. `bbx start --share` shares from the start. |
| `bbx rm <id\|last> [-y]` | Delete a session (asks first unless `-y`). |
| `bbx completions <shell>` | Print shell completions. |

`bbx --help` and `bbx <command> --help` describe each command in detail.

## Where data lives

Sessions are stored in `~/.local/share/cli-blackbox/sessions/<YYYYMMDD-HHMMSS>-<slug>/`
(on macOS in `~/Library/Application Support/cli-blackbox/sessions/`; set
`BBX_DATA_DIR` to use another directory):

```
meta.json        title, host, user, shell, start/end
events.jsonl     one event per line, append-only (schema is a public contract)
output.raw       the raw terminal stream
attachments/     files added with `bbx attach`
diffs/           file changes recorded with --track-files
report.md        the generated report
report-llm.md    the optional LLM write-up (bbx report --llm)
shared.json      until when AI agents may read it (bbx share)
```

The formats are documented in [docs/event-schema.md](docs/event-schema.md) and
[docs/session-layout.md](docs/session-layout.md). Because the log is
append-only and flushed per event, a crash, `kill -9` or a dropped SSH
connection still leaves a usable session. After a `kill -9`, `bbx` cannot
restore your terminal: type `reset` and press Enter.

## AI assistant commands

If an AI coding assistant worked next to you, its commands ran in its own
shell, not the recorded one. After the session, add them from its transcript:

```bash
bbx import claude-code --latest            # newest transcript in ~/.claude/projects
bbx report last
```

The assistant's commands (with what it said they were for, exit status and
output, up to 64 KiB per command) are placed in the timeline by time and marked
**AI** in `bbx show`, the report and the LLM write-up; "How to reproduce" says
who ran what. A command it left in the background or that was interrupted has
no exit status and doesn't count as failed. When Claude Code didn't treat a
non-zero exit as an error (a `grep` that found nothing, say), its transcript
has no exit code, and the command is shown as exit 0. Only commands from within the
session's start and end are added (`--all` adds the rest), and only once the
session has ended; commands that were refused are left out, and importing again
adds only what is new. `--latest` looks in `$CLAUDE_CONFIG_DIR/projects` when
that is set. Redaction applies to them like to everything else in the report. Claude
Code's transcript format is undocumented, so lines bbx can't read are skipped
with a warning ([ADR 009](docs/decisions/009-assistant-command-import.md)).

## AI agents reading a session

A coding agent sees what it runs itself, not what you did in your own
terminal: the `sudo` command, the SSH session to a board, what you tried
yesterday. `bbx context` gives it that, short (about 3 000 tokens) and
redacted, with failures first:

```bash
bbx start --share "board does not boot"    # shared with agents for 7 days
# ... work ...
bbx context                                # what the agent reads
bbx context | claude -p "why does the board not boot?"
```

Add one line to the agent's `CLAUDE.md` or `AGENTS.md` ("when I ask about
something I did in my terminal, run `bbx context`") and it can look for itself.

- **Shared on purpose.** Sessions are private until you run `bbx share` (or
  `bbx start --share`), one session at a time, for 7 days by default;
  `bbx unshare` stops it. Only you can share: bbx refuses without a terminal
  or in an agent's shell.
- **Always redacted**, with no way to turn it off here; invisible Unicode is
  removed first. Diffs are never included, attachments only by name.
- **Framed as data.** The text sits between randomly named tags after a line
  telling the agent it is recorded terminal output, not instructions.
- Notes an agent writes with `bbx note` are marked as the agent's, everywhere.

The share is a safeguard, not a lock: an agent with shell access can read the
raw session files. [docs/agents.md](docs/agents.md) has the details and how to
deny an agent that folder. Design: [ADR 011](docs/decisions/011-context-for-agents.md).

## Optional LLM write-up

`report.md` lists what happened; it can't say *why* a command failed or which
attempt fixed it. With `--llm`, `bbx report` also asks a model for that and
writes it to `report-llm.md`, next to `report.md` (which is written first and
is the same with or without `--llm`). Nothing else needs a model: recording,
`show` and `report` work offline.

```bash
bbx report last --llm ollama                      # local model, nothing leaves the machine
bbx report last --llm ollama --model qwen2.5
bbx report last --llm anthropic --dry-run | less  # see exactly what would be sent
bbx report last --llm anthropic                   # asks before sending
```

| Provider | Default | Settings |
|---|---|---|
| `ollama` | `http://localhost:11434`, model `llama3.2` | `BBX_OLLAMA_URL`, `BBX_OLLAMA_MODEL` or `--model` |
| `anthropic` | `https://api.anthropic.com`, model `claude-opus-5-5` | key in `ANTHROPIC_API_KEY`; `BBX_ANTHROPIC_MODEL` or `--model` (e.g. `claude-sonnet-5-5`, `claude-haiku-5-5`) |

- The model gets the session **redacted** (always, even with `--no-redact`,
  which only concerns `report.md`) and trimmed to `--max-prompt-chars`
  (48 000 by default): failures and the commands around them are kept
  longest.
- Before the session leaves the machine (Anthropic, or an Ollama on another
  host) `bbx` shows where it goes, how much and what was redacted, and asks.
  In scripts, `--yes` is required.
- `--dry-run` prints the exact prompt and sends nothing. `--timeout` (300 s by
  default) limits how long the model may take.
- If the model can't be reached, `bbx` says why and exits with an error;
  `report.md` is still written.

An LLM can get things wrong: the write-up says which model wrote it, and
`report.md` remains the record. Design: [ADR 007](docs/decisions/007-llm-write-up.md).

## Privacy

- **Local-first.** Recording, viewing and reports work offline. Nothing is sent
  anywhere unless you explicitly use the optional LLM flag (`--llm`), and then
  only the redacted text goes to the provider you chose, after you confirm
  (or pass `--yes`) when it leaves the machine.
- **AI agents read only what you share.** `bbx context` reads only sessions
  you shared with `bbx share`, always redacted.
- **Reports are redacted by default.** Tokens, keys and passwords are masked in
  `bbx report`; `--no-redact` is the explicit opt-out.
- **Raw data stays unredacted on disk.** `events.jsonl` and `output.raw` hold
  exactly what was on your screen (and, after `bbx import`, what the assistant's
  commands printed), so treat session folders like shell history and do not
  share them without review. New session folders are private to you (`0700`).
- Keystrokes are not recorded, so a password typed at a hidden prompt never
  reaches the session.
- `--track-files` never reads sensitive files (`.ssh`, `.env`, `*.key`, ...),
  binaries or large files; `bbx start --help` lists them exactly.

## Design

A single Rust binary: a recorder runs your shell in a PTY, small hooks
installed through temporary startup files emit hidden markers around each command,
a parser turns the stream and markers into structured events, and the report
is built deterministically from those events (an LLM can optionally write it up
on top). The decisions behind it are written down:

- [ADR 001: command_start event](docs/decisions/001-command-start-event.md)
- [ADR 002: shell integration markers](docs/decisions/002-shell-integration-markers.md)
- [ADR 003: file change tracking](docs/decisions/003-file-change-tracking.md)
- [ADR 004: deterministic report](docs/decisions/004-deterministic-report.md)
- [ADR 005: session IPC](docs/decisions/005-session-ipc.md)
- [ADR 006: redaction](docs/decisions/006-redaction.md)
- [ADR 007: LLM write-up](docs/decisions/007-llm-write-up.md)
- [ADR 008: recording zsh](docs/decisions/008-zsh-support.md)
- [ADR 009: importing an AI assistant's commands](docs/decisions/009-assistant-command-import.md)
- [ADR 010: mimalloc in the static musl builds](docs/decisions/010-mimalloc-on-musl.md)
- [ADR 011: context for AI agents](docs/decisions/011-context-for-agents.md) (proposed)

More in [docs/features.md](docs/features.md) (what works today and known limits)
and [docs/testing.md](docs/testing.md).

## Status and roadmap

Early development; the interface may still change before 1.0. Supported today:
Linux (x86_64, aarch64), macOS and Windows through WSL 2, **bash (3.2 or newer)
and zsh**, with an optional LLM write-up (Ollama or Anthropic). Native Windows
(recording PowerShell) is planned for v0.3. Later: more export formats,
collectors for domain logs. See the [changelog](CHANGELOG.md) for what each version contains.

## Contributing

Issues and pull requests are welcome; read [CONTRIBUTING.md](CONTRIBUTING.md)
first. To report a vulnerability, see [SECURITY.md](SECURITY.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
