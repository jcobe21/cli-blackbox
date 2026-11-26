# Releasing

How to cut a release (example: `v0.1.0`). The `release` workflow
(`.github/workflows/release.yml`) builds static musl binaries for x86_64 and
aarch64, writes `SHA256SUMS` and creates the GitHub release with the matching
`CHANGELOG.md` section as its body. It only runs on a pushed `v*` tag.

## Checklist

1. Start from an up-to-date, green `main`:
   ```bash
   git switch main && git pull
   scripts/check.sh --release
   ```
2. Bump `version` in `Cargo.toml` (it must equal the tag without the `v`; the
   workflow fails otherwise) and refresh the lock file: `cargo check`.
3. In `CHANGELOG.md` rename `## Unreleased` to `## [0.1.0] - YYYY-MM-DD`, add a
   fresh empty `## Unreleased` above it, and update the compare links at the
   bottom of the file:
   ```markdown
   [Unreleased]: https://github.com/jcobe21/cli-blackbox/compare/v0.1.0...HEAD
   [0.1.0]: https://github.com/jcobe21/cli-blackbox/releases/tag/v0.1.0
   ```
   For later versions use `compare/vPREVIOUS...vNEW`. The release notes are the
   text between the `## [0.1.0]` heading and the next heading or link line.
4. Check that the README and `docs/features.md` describe what this version does.
5. Commit and open a pull request, or commit on `main`:
   ```bash
   git commit -am "chore: release v0.1.0"
   ```
6. Tag and push the tag (an annotated tag, after the commit is on `origin/main`
   and CI is green):
   ```bash
   git tag -a v0.1.0 -m "v0.1.0"
   git push origin v0.1.0
   ```
7. Watch the `Release` workflow. When it finishes, download an asset and verify:
   ```bash
   sha256sum -c SHA256SUMS --ignore-missing
   tar xzf bbx-0.1.0-x86_64-unknown-linux-musl.tar.gz
   ./bbx-0.1.0-x86_64-unknown-linux-musl/bbx --version
   ```

## If a release fails

Fix the problem on `main`, then move the tag only if no release was created:
`git push --delete origin v0.1.0`, re-tag, push. If a release exists, delete it
in GitHub first, or publish a patch version instead.

## Notes

- The aarch64 binary is cross-compiled with [`cross`](https://github.com/cross-rs/cross)
  (Docker images carry a matching musl toolchain, which also keeps working if a
  dependency with C code, such as `ring`, is added later) and is not run in CI.
- `publish = false` in `Cargo.toml`: nothing is published to crates.io.
