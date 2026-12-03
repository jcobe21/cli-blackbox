# Contributing to cli-blackbox

Thanks for your interest. `bbx` is a small, carefully maintained project; the
codebase is meant to be easy to pick up after a week away, and contributions
should keep it that way.

## Principles

Changes are judged against these:

1. **Local-first.** Everything works offline; an LLM is optional.
2. **Never lose data.** The event log is append-only and flushed per event.
3. **Zero friction.** Recording must not change how the shell feels.
4. **Privacy by default.** Secrets are redacted before anything leaves the machine.
5. **Single static binary.** No root, no extra runtime dependencies.
6. **Quality over speed.** Small, well-tested increments.

Also: no `unwrap()`/`expect()` outside tests and truly impossible cases, public
functions get a short doc comment explaining *why*, and terminal state must be
restored on every exit path. The event schema and on-disk layout are public
contracts: changes are additive or come with a migration. For adding a
dependency, changing the schema or the layout, open an issue first; for design
decisions write a short ADR in `docs/decisions/`.

## Building and testing

You need a stable Rust toolchain (MSRV is in `Cargo.toml`, `rust-version`), bash
and zsh.

```bash
cargo build
scripts/check.sh              # fmt check, clippy (-D warnings), tests
scripts/check.sh --release    # also builds the static musl binary
```

`scripts/check.sh` is exactly what CI runs and must pass before you open a pull
request. The musl build needs `rustup target add x86_64-unknown-linux-musl`
and `musl-tools`.

### End-to-end tests

`tests/record.rs` starts `bbx` and a real bash or zsh in a pseudo-terminal,
types commands and checks the recorded session; most tests run once per shell.
They use a temporary `HOME` and `BBX_DATA_DIR`, so your own `~/.bashrc`,
`~/.zshrc` and sessions are never touched. A shell that isn't installed is
skipped with a note (CI installs both); run just them with
`cargo test --test record`.

### Snapshot tests

Reports, parser output and help texts are tested with
[insta](https://insta.rs). When a snapshot legitimately changes:

```bash
cargo install cargo-insta     # once
cargo insta review            # inspect each diff, accept or reject
```

Never accept a snapshot you have not read, and commit the `.snap` files with
the change that caused them. Stray `*.snap.new` files must not be committed.

## Commits and pull requests

- [Conventional Commits](https://www.conventionalcommits.org/): `feat:`, `fix:`,
  `refactor:`, `test:`, `docs:`, `ci:`, `build:`, `chore:`; optional scope, e.g.
  `feat(report): ...`.
- One concern per commit; write tests alongside the code.
- Update `CHANGELOG.md` (under `Unreleased`) for user-visible changes, and
  `docs/features.md` / `docs/testing.md` when behaviour or tests change.
- Fill in the pull request template.

## License

By contributing you agree that your work is dual licensed under MIT OR
Apache-2.0, as described in the [README](README.md#license), without any
additional terms or conditions.

New dependencies must use a license listed in [`deny.toml`](deny.toml); CI runs
`cargo deny check` (licenses, RustSec advisories, sources). Keep
[`about.toml`](about.toml) in sync: it generates the `THIRD-PARTY-LICENSES.md`
shipped in every release archive.

## Code of conduct

This project follows the
[Contributor Covenant 2.1](https://www.contributor-covenant.org/version/2/1/code_of_conduct/).
Be respectful; report unacceptable behaviour privately through a GitHub
Security Advisory draft or by contacting the maintainer through their GitHub profile.
