#!/usr/bin/env bash
# Everything that must pass before a change is considered done.
# Usage: scripts/check.sh            (fmt check, clippy, tests)
#        scripts/check.sh --release  (also builds the static musl binary)
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test

if [[ "${1:-}" == "--release" ]]; then
    cargo build --release --target x86_64-unknown-linux-musl
fi
