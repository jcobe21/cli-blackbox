# 010 — mimalloc as the allocator of the static musl builds

- **Status:** accepted (2026-12-09)

## Context

The Linux release binaries are static musl builds (principle 5: one binary, no
dependencies). musl's `malloc` is known to be slow with many small
allocations. Someone on Reddit pointed out that mimalloc or jemalloc would do
better. We measured before changing anything.

Release builds of the same commit, best of 3 to 5 runs on an x86_64 laptop:

| | musl | glibc | musl + mimalloc |
|---|---|---|---|
| Record `seq 1 2000000` | 1.50 s | 1.49 s | 1.62 s |
| Record 30 MB of base64 | 0.243 s | 0.241 s | 0.245 s |
| `report`, real 4.3 MB session | 0.093 s | 0.066 s | 0.058 s |
| `report`, 29 MB session | 0.479 s | 0.380 s | 0.314 s |
| `show`, 29 MB session | 0.160 s | 0.113 s | 0.070 s |

Recording is bound by terminal I/O: the three builds are within noise.
`report` and `show` parse and clean the whole output, and there mimalloc is
35–55 % faster than musl's allocator, and faster than glibc too.

## Decision

Use `mimalloc` (MIT) as the global allocator when `target_env = "musl"`, as a
target-specific dependency with default features off. glibc builds and macOS
keep the system allocator, which is already good.

jemalloc was not tried: `tikv-jemallocator` is larger, slower to build, and
less well suited to static musl cross-builds.

## Consequences

- Still one static binary with no runtime dependencies. mimalloc is C code
  compiled at build time, like `ring` already is (`clang` locally, `cross` in
  the release workflow).
- The musl binary is about 170 KB bigger (+3 %). Peak memory for `report` on the
  29 MB session goes from 68 MB to 82 MB.
- Undo: remove the dependency and the `#[global_allocator]` in `src/main.rs`.
