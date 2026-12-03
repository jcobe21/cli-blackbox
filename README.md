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

<!-- TODO: record an asciinema cast or GIF of a short session and save it as docs/demo.gif, then embed it here:
![bbx demo](docs/demo.gif) -->

```bash
bbx start "Checkout API test fails"       # opens a recorded shell
# ... work as usual ...
bbx note "restarted the db, now tests pass"
bbx attach ./scope_capture.png
exit                                      # ends the recording
bbx list
bbx show last
bbx report last                           # writes report.md
```

## Install

Linux only for now (x86_64 and aarch64). `bbx` is a single static binary: no root
and no runtime dependencies.

### Download a release

Pick the archive for your architecture from the
[releases page](https://github.com/jcobe21/cli-blackbox/releases), then verify and install it:

```bash
VERSION=0.1.0
TARGET=x86_64-unknown-linux-musl          # or aarch64-unknown-linux-musl
BASE=https://github.com/jcobe21/cli-blackbox/releases/download/v$VERSION

curl -fLO "$BASE/bbx-$VERSION-$TARGET.tar.gz"
curl -fLO "$BASE/SHA256SUMS"
sha256sum -c SHA256SUMS --ignore-missing

tar xzf "bbx-$VERSION-$TARGET.tar.gz"
install -Dm755 "bbx-$VERSION-$TARGET/bbx" ~/.local/bin/bbx
bbx --version
```

Make sure `~/.local/bin` is on your `PATH`.

### Build from source

You need a stable Rust toolchain (1.85 or newer).

```bash
git clone https://github.com/jcobe21/cli-blackbox
cd cli-blackbox
cargo build --release
install -Dm755 target/release/bbx ~/.local/bin/bbx
```

For a fully static binary, add the musl target:

```bash
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

## Quick start

```bash
bbx start "Fix the failing build"   # a normal bash, now recorded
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
| `bbx start [--track-files] "<title>"` | Record a bash session. `--track-files` notes which files named in a command were created, modified or deleted, and saves the diff. |
| `bbx note "<text>"` / `bbx note -` | Add a note, from the text or from stdin. Works inside a session, or afterwards with `--session <id>`. |
| `bbx attach <file>` | Copy a file into the session. |
| `bbx list [--json]` | List recorded sessions. |
| `bbx show <id\|last> [--output] [--failed] [--cmd N]` | Timeline of a session in the terminal; `--output` includes command output, `--failed` only failures, `--cmd N` one command. |
| `bbx report <id\|last> [--no-redact] [--redact-pii]` | Markdown report; secrets are redacted unless `--no-redact`, and `--redact-pii` also hides emails and IP addresses. `--llm ollama\|anthropic` for an optional LLM write-up (planned). |
| `bbx rm <id\|last> [-y]` | Delete a session (asks first unless `-y`). |
| `bbx completions <shell>` | Print shell completions. |

`bbx --help` and `bbx <command> --help` describe each command in detail.

## Where data lives

Sessions are stored in `~/.local/share/cli-blackbox/sessions/<YYYYMMDD-HHMMSS>-<slug>/`
(set `BBX_DATA_DIR` to use another directory):

```
meta.json        title, host, user, shell, start/end
events.jsonl     one event per line, append-only (schema is a public contract)
output.raw       the raw terminal stream
attachments/     files added with `bbx attach`
diffs/           file changes recorded with --track-files
report.md        the generated report
```

The formats are documented in [docs/event-schema.md](docs/event-schema.md) and
[docs/session-layout.md](docs/session-layout.md). Because the log is
append-only and flushed per event, a crash, `kill -9` or a dropped SSH
connection still leaves a usable session. After a `kill -9`, `bbx` cannot
restore your terminal: type `reset` and press Enter.

## Privacy

- **Local-first.** Recording, viewing and reports work offline. Nothing is sent
  anywhere unless you explicitly use the optional LLM flag (`--llm`), and then
  only the redacted text goes to the provider you chose.
- **Reports are redacted by default.** Tokens, keys and passwords are masked in
  `bbx report`; `--no-redact` is the explicit opt-out.
- **Raw data stays unredacted on disk.** `events.jsonl` and `output.raw` hold
  exactly what was on your screen, so treat session folders like shell history
  and do not share them without review.
- Keystrokes are not recorded, so a password typed at a hidden prompt never
  reaches the session.
- `--track-files` never reads sensitive files (`.ssh`, `.env`, `*.key`, ...),
  binaries or large files; `bbx start --help` lists them exactly.

## Design

A single Rust binary: a recorder runs your shell in a PTY, small hooks
installed through a temporary rcfile emit hidden markers around each command,
a parser turns the stream and markers into structured events, and the report
is built deterministically from those events (an LLM can optionally write it up
on top). The decisions behind it are written down:

- [ADR 001: command_start event](docs/decisions/001-command-start-event.md)
- [ADR 002: shell integration markers](docs/decisions/002-shell-integration-markers.md)
- [ADR 003: file change tracking](docs/decisions/003-file-change-tracking.md)
- [ADR 004: deterministic report](docs/decisions/004-deterministic-report.md)
- [ADR 005: session IPC](docs/decisions/005-session-ipc.md)
- [ADR 006: redaction](docs/decisions/006-redaction.md)

More in [docs/features.md](docs/features.md) (what works today and known limits)
and [docs/testing.md](docs/testing.md).

## Status and roadmap

Early development; the interface may still change before 1.0. Supported today:
Linux (x86_64, aarch64) and **bash only**. Planned: zsh, an optional LLM
write-up (Ollama and Anthropic), more export formats, collectors for domain
logs. See the [changelog](CHANGELOG.md) for what each version contains.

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
