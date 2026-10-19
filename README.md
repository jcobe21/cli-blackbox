# cli-blackbox

A flight recorder for technical terminal sessions.

Start a recording, work as usual, and `bbx` keeps track of what happened: commands,
their output, exit codes, timing, your notes and attached files. Afterwards it
produces a readable, reproducible report.

> **Status:** early development (milestone M1). `bbx start` records bash sessions and
> `bbx list` shows them; notes, viewing and reports come next. bash only for now.

```bash
bbx start "Checkout API test fails"   # opens a recorded shell
bbx note "restarted the db, now tests pass"
bbx attach ./scope_capture.png
exit
bbx list
bbx show <id>
bbx report <id>
```

## Principles

- **Local-first:** everything works offline; an LLM is optional.
- **Never lose data:** the event log is append-only and survives crashes.
- **Zero friction:** recording doesn't change how your shell feels.
- **Privacy by default:** secrets are redacted before anything leaves the machine.
- **Single static binary:** copy it to `~/bin`, no root or dependencies needed.

Sessions are stored in `~/.local/share/cli-blackbox/sessions/`; set `BBX_DATA_DIR`
to use another directory. If `bbx` is ever killed with `kill -9`, it can't restore
your terminal: type `reset` and press Enter.

## Building

```bash
cargo build --release --target x86_64-unknown-linux-musl
# binary: target/x86_64-unknown-linux-musl/release/bbx
```

Before submitting a change, run `scripts/check.sh` (formatting, lints, tests).

## Documentation

- [Features](docs/features.md): what works today, and known limitations.
- [Testing](docs/testing.md): how to run the tests, what they cover, manual checks.
- [Development log](docs/development-log.md) and [changelog](CHANGELOG.md).
- [Event schema](docs/event-schema.md) and [session layout](docs/session-layout.md):
  the on-disk session format (a public contract).
- [Use cases](docs/use-cases.md): real situations that guide the design.
- [Design decisions](docs/decisions/).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
