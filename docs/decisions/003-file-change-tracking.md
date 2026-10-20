# 003 — Note which files a command changed, without storing their contents

- **Status:** proposed (2026-10-20)

## Context

The first manual test (2026-10-20) recorded `nano CLAUDE.md` as a command that ran
for 5 seconds. The log can't tell whether the file was saved or by how much it
changed. For a flight recorder this is a real gap: "edited the config, then it
worked" is often the key step of a fix, and the reproduction steps need it.

The owner's requirement: show that files changed **while respecting privacy:
bbx must never store anything from the files themselves**.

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
| 4. + actual diff | the changed lines | rejected for now: stores file content. Could become an explicit opt-in later. |

## Decision (proposed)

**Option A with level 2.**

1. When a command starts, bbx splits its command line into words (quotes and
   backslashes handled; options starting with `-`, and words with `$`, `*`, `?` or
   `` ` ``, are skipped, since bbx doesn't expand them), resolves them against the command's folder, and keeps
   those that exist or whose parent folder exists. There are at most 32 per command.
2. For each one it takes a **snapshot**: `stat` (type, size, mtime, inode) and, for
   a regular file up to 8 MiB that the user can read, one **in-memory hash per
   line** (std `DefaultHasher`, randomly keyed per process, never written anywhere).
   The snapshot does not contain the line text.
3. When the command ends it takes the same snapshot again and compares. Only paths
   that actually changed are recorded. Line counts come from comparing the two
   sets of line hashes, like `git diff --numstat` for ordinary edits; a line that
   was only moved counts as unchanged.
4. Snapshots are taken on a worker thread, so terminal output never waits for disk.
5. **Race with fast commands:** `sed -i` can finish before bbx reads the start
   marker. To catch this, the bash hook adds the shell's own start time
   (`$EPOCHREALTIME`) to the `C` marker as an extra field (an additive change to ADR 002).
   A file whose mtime is later than that time counts as `modified`, even if the
   first snapshot was already too late. The line counts are then unknown (`null`).

Recorded as an optional field on the `command` event (additive, so schema v1
readers ignore it):

```json
"files":[{"path":"/home/user/project/CLAUDE.md","change":"modified",
          "size_before":5120,"size_after":5390,"lines_added":6,"lines_removed":1}]
```

`change` is `created`, `modified` or `deleted`. Line counts are `null` when not
computed (binary file, over 8 MiB, unreadable, a directory, or the race above).

On by default (nothing from the files is stored); `bbx start --no-file-tracking`
turns it off for a session.

## Consequences

- `bbx show` and the report can say "edited CLAUDE.md (+6 −1 lines)". This also
  feeds the "System changes" section suggested by the setup use case.
- File **paths** are stored. They already appear in the command line, so nothing
  new is revealed, and M4 redaction covers both the same way.
- Files changed without being named in the command are not tracked; option B
  (inotify through `rustix`, no new dependency) remains a later extension.
- Reading a large file twice per command costs a few milliseconds of disk and CPU
  on a background thread. The 8 MiB cap bounds it.
- No new dependencies.
