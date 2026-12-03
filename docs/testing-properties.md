# Property tests

Besides the example-based tests described in [testing.md](testing.md), the
parsing, storage and cleaning layers have property-based tests
([`proptest`](https://docs.rs/proptest), a dev-dependency only). They live in a
`#[cfg(test)] mod prop_tests` at the bottom of each module.

## Running

```bash
cargo test                                   # default: 256 cases per property (fewer for slow ones)
cargo test prop_tests                        # only the property tests
PROPTEST_CASES=10000 cargo test prop_tests   # deep pass; run it before releases
```

Notes:

- Properties set their case count in code (`ProptestConfig::with_cases`), and
  an explicit `PROPTEST_CASES` overrides it, so the deep pass also covers the
  slow ones (store truncation rewrites a file for every cut; the bash-vs-Rust
  escape check starts a process per case). Expect minutes, not seconds.
- A failing case is minimised and saved in `proptest-regressions/`. Do not
  just commit that file: turn the shrunk input into a plain unit test next to
  the others (the convention here), then fix the code.

## What is checked

| Module | Properties |
|---|---|
| `parser` (scanner) | Any split of the stream into chunks gives the same pieces as one chunk. Our nonce's marker never appears in the visible output (except broken or unterminated markers, which are given back with an `Error`). Streams without our prefix pass through unchanged, including other sessions' markers and OSC 133. Random bytes never panic. |
| `parser` (escape) | `__bbx_escape` output round-trips through `unescape` for arbitrary bytes (`;`, `\`, controls, invalid UTF-8). The real bash function from `assets/hooks/bash.sh` agrees byte for byte with the Rust twin (skipped if `bash` is missing). |
| `parser` (tracker) | Any sequence of start/end/error markers and output never panics; `seq` is 0, 1, 2…; command output ranges stay inside the stream and never overlap. |
| `store` | Events round-trip through serde with microsecond timestamps. `events.jsonl` cut at every byte offset reads without error and returns every complete line before the cut. Unknown event types and unknown fields are skipped/ignored. Session ids: `last` is the newest, every full id names itself (even when it starts a `-2` id), any other prefix resolves only when unique, else the error says how many matched. |
| `redact` | Redacting is idempotent, on text with planted secrets and on arbitrary text, in both scopes. A generated secret for every rule (each token format, AWS keys, key blocks, URL passwords, `Authorization`, command-line flags, assignments, high-entropy values), embedded in random text, alone or several at once, followed by punctuation, never survives (its random part is looked for). Text without secrets (words, numbers, SHAs, UUIDs, paths, IPs, emails) comes out unchanged with no findings. |
| `report` (whole pipeline) | Any session folder, damaged on purpose (event lines with wrong types, removed fields, huge numbers, dates at the calendar's edges, lines cut short, junk lines; missing or broken `meta.json`; random `output.raw`; diff paths that don't exist), goes through `read_events`, `bbx list`, `bbx show` (all modes), `bbx show --cmd` and `bbx report` (redacted and not, any time zone) without a panic. |
| `report::template` | Splitting a command line on unquoted separators keeps every byte; anything inside single quotes is never a command. |
| `report::clean` | Never panics (random bytes and CSI-heavy input with huge parameters). Output lines contain no ESC, CR, LF, BEL or BS and no trailing blanks. Plain text keeps its lines. Idempotence is **not** a contract (the doc comments do not promise it), so it is not tested. |
| `report::compact` | Output stays within the head + tail + problem-line budget plus marker lines. First and last lines are always kept. Output up to 40 lines is unchanged. Problem lines (up to `MAX_PROBLEMS`) are kept; past that, the first `MAX_PROBLEMS` are. Problem lines of any shape among any noise are kept, or a line similar to them is (a run of 4+ look-alikes keeps its first and last, ADR 004). |
| `files` | Paths under `.ssh`/`.gnupg`/… and names like `*.pem`, `id_*`, `.env*` are sensitive however spelled (`./`, `//`, `x/..`). `/etc/shadow` is sensitive through `..` spellings. The command scanner never panics and returns at most `MAX_CANDIDATES` unique absolute paths. |
