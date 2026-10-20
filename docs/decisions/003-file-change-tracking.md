# 003 — Opt-in tracking of files a command changes

- **Status:** proposed (2026-10-20). Scope, default and level agreed with the owner;
  the details below await approval.

## Context

The first manual test (2026-10-20) recorded `nano CLAUDE.md` as a command that ran
for 5 seconds. The log can't tell whether the file was saved or by how much it
changed. For a flight recorder this is a real gap: "edited the config, then it
worked" is often the key step of a fix, and the reproduction steps need it.

The owner's first idea was to show that files changed **without storing anything
from them**. On reflection, they would rather have the changes themselves
documented, if that can be done safely.

`output.raw` doesn't help. An editor draws the file on screen, so fragments of
it are already in `output.raw`, but only the parts that were visible. A file
changed by `sed -i` never appears there at all.

## Options considered

**Which files to look at**

| Option | Catches | Cost / risk |
|---|---|---|
| A. Files **named in the command** (`nano x`, `sed -i … x`, `cp a b`, `> out.txt`) | Editors, in-place edits, copies, redirections | Cheap (a few `stat` calls). Misses files a command changes without naming them (`make`, `git checkout`, `dnf`). |
| B. **Watch the working folder** with inotify during each command | Everything under that folder | Noisy (build output, `.git`), costly on big trees, still misses `/etc`. |
| C. Both | Most | Most complex. |

**How much to record per file**

| Level | Recorded | What bbx sees |
|---|---|---|
| 1. Metadata | path, `created` / `modified` / `deleted`, size before and after | `stat` only; contents are never opened |
| 2. + line counts | level 1 + "+12 −3 lines" | reads the file **in memory only** to count lines; nothing from it is written to disk |
| 3. + content hash | level 2 + SHA-256 before/after | rejected: the hash of a small or guessable file (a single password, a PIN) can be reversed by trying guesses, so it leaks content |
| 4. + actual diff | the changed lines | stores file content, so only acceptable as an explicit opt-in |

## Decision

Agreed with the owner on 2026-10-20:

- **Option A:** only files named in the command.
- **Off by default.** Turned on per session with `bbx start --track-files`.
- **With the actual changes (level 4)**, since the owner wants edits documented.
  Privacy rests on the opt-in, a list of sensitive files that are never read, and
  M4 redaction applied before anything leaves the machine.

Details (proposed, awaiting approval):

1. **Candidates.** When a command starts, bbx splits its command line into words
   (quotes and backslashes handled; options starting with `-`, and words with `$`,
   `*`, `?` or `` ` ``, are skipped, since bbx doesn't expand them). It resolves
   them against the command's folder and keeps those that exist or whose parent
   folder exists, at most 16 per command.
2. **Before.** For each candidate: `stat` (type, size, mtime, inode) and, for a
   readable regular text file up to 1 MiB, a copy of its content **in memory**.
3. **After.** When the command ends, the same again. Only paths that actually
   changed are recorded. bbx then forgets the in-memory copies.
4. **What is stored**:
   - always: path, `created` / `modified` / `deleted`, size before/after,
     `+N −M` line counts (when both versions were read);
   - for `created` and `modified` text files: a **unified diff** in
     `diffs/<seq>.diff`. It uses the standard `diff -u` format with real paths,
     so `patch -p0 < diffs/<seq>.diff` replays the edit, which helps the
     reproduction steps;
   - for `deleted` files: metadata and line counts only, never the old content.
5. **Never read, metadata only:** binary files (contain a NUL byte), files over
   1 MiB, unreadable files, and sensitive files: anything under `~/.ssh`,
   `~/.gnupg`, `~/.password-store`, `~/.aws`, `~/.kube`; names `.env*`,
   `.netrc`, `.pgpass`, `id_*`, `*.key`, `*.pem`, `*.p12`, `*.pfx`,
   `*.kdbx`, and names containing `secret`, `password`, `passwd`,
   `token` or `credential`; `/etc/shadow`, `/etc/gshadow`.
6. **Off the output path:** snapshots run on a worker thread, so terminal output
   never waits for disk.
7. **Race with fast commands:** `sed -i` can finish before bbx reads the start
   marker. To catch this, the bash hook adds the shell's own start time
   (`$EPOCHREALTIME`) to the `C` marker as an extra field (an additive change to
   ADR 002). A file whose mtime is later than that time counts as `modified`. Its
   line counts and diff are then unknown (`null`), because the "before" copy was
   already too late.
8. **Diff library:** `similar` (already in the build through `insta`, same author).

Recorded as an optional field on the `command` event (additive, so schema v1
readers ignore it):

```json
"files":[{"path":"/home/user/project/CLAUDE.md","change":"modified",
          "size_before":5120,"size_after":5390,"lines_added":6,"lines_removed":1,
          "diff":"diffs/18.diff","skipped":null}]
```

`skipped` says why there is no diff (`binary`, `too_large`, `unreadable`,
`sensitive`, `deleted`, `missed_start`), so a report can say so instead of being
silently incomplete.

New on disk: an optional `diffs/` folder in the session directory.

## Consequences

- `bbx show` and the report can say "edited CLAUDE.md (+6 −1 lines)" and show
  the edit. This also feeds the "System changes" section from the setup use case.
- With `--track-files`, **file content is stored on disk** (the changed lines and
  some context around them), just as `output.raw` already holds what was on
  screen. M4 redaction must cover `diffs/` before any report or export.
- File paths are stored; they already appear in the command line.
- Files changed without being named in the command aren't tracked; option B
  (inotify through `rustix`, no new dependency) remains a later extension.
- Memory: at most 16 × 1 MiB of "before" copies while a command runs.
- `similar` moves from a dev-dependency (via `insta`) to a normal dependency.
