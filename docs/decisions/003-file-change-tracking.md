# 003 — Opt-in tracking of files a command changes

- **Status:** accepted (2026-10-20). Implemented the same day. Point 7 replaced the
  approved timestamp approach after measurement (see "Race with fast commands").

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

Details (approved 2026-10-20):

1. **Candidates.** When a command starts, bbx splits its command line into shell
   words: quotes, backslashes, `~/`, `;`, `&&`, `|`, `>`/`>>`/`2>` and here-documents
   are handled. It skips command names, options (`-x`, `--key=v`), `NAME=value`
   assignments, file descriptors (`2>&1`), and words that only the shell could
   expand (`$`, `` ` ``, `*`, `?`, `[`, `{`, `~user`). The rest is resolved against
   the command's folder. A word is kept if its folder exists, so `s/a/b/` or a URL
   drops out. At most 16 per command.
2. **Before.** For each candidate: `stat` (type, size, mtime, device, inode) and,
   for a readable regular text file up to 1 MiB, a copy of its content **in
   memory**.
3. **After.** When the command ends, the same again. Only paths that actually
   changed are recorded: a file saved without edits (same content, new mtime) is
   not. Folders count only when created or removed. bbx then forgets the copies.
4. **What is stored**:
   - always: path, `created` / `modified` / `deleted`, size before/after (files
     only), `+N −M` line counts when both versions were read;
   - for `created` and `modified` text files: a **unified diff**, one file per
     command, `diffs/<seq>.diff` (`seq` of the `command_start`). Paths are written
     as `a/<path from />` and `b/<path from />` (`/dev/null` for a new file), so
     `patch -d / -p1 < diffs/<seq>.diff` replays the edit. GNU patch refuses the
     plain absolute paths that `-p0` would need;
   - for `deleted` files: metadata and line counts only, never the old content.
5. **Never read, metadata only:** binary files (a NUL byte, or not UTF-8), files
   over 1 MiB, unreadable files, and sensitive files. Sensitive means anything in
   a folder named `.ssh`, `.gnupg`, `.password-store`, `.aws` or `.kube` (any
   user's, not only yours); names `.env*`, `.netrc`, `.pgpass`, `id_*`, `*_key`,
   `*.key`, `*.pem`, `*.p12`, `*.pfx` or `*.kdbx`; names containing `secret`,
   `password`, `passwd`, `token` or `credential` (case-insensitive); and
   `/etc/shadow`, `/etc/gshadow` and their `-` backups. The check covers both the
   name as typed and the file a symlink points to. False positives are accepted
   (`/etc/passwd`, `tokenizer.rs`), since they only cost a diff.
6. **Off the output path:** snapshots run on a worker thread. If one takes longer
   than 1 s (e.g. a stuck network mount), tracking switches off for the rest of the
   session with a warning at the end, rather than freezing the terminal.
7. **Race with fast commands.** A command can change a file before bbx has read
   its start marker. The approved fix, the shell's `$EPOCHREALTIME` in the marker
   plus an mtime comparison, was built and then **replaced**:
   - measured on 2026-10-20: `echo hi > f.txt` (a bash builtin, so no new process)
     beat bbx **20/20** times, so the diff was lost, while `sed -i` never did. This
     is the classic `echo … >> ~/.bashrc` setup step;
   - the mtime comparison also flagged files changed by the *previous* command a
     few milliseconds earlier (pasted command sequences) as changed by this one;
   - **instead, a handshake:** with `--track-files`, bbx creates a private pipe
     (`bbx-<nonce>.ack`, mode 0600, next to the rcfile, removed at the end). After
     sending the `C` marker the hook waits (`read -t 2`) until bbx answers that its
     "before" copy is taken; answers left over from a timed-out wait are drained
     first. bbx answers every start marker, and every unparsable marker, even when
     there is nothing to check. Result: 20/20 diffs for both cases. The extra cost
     is 0.14 ms per command, or about 0.6 ms with a file (see testing.md). Without
     `--track-files` nothing changes: no pipe, no waiting.
   - The `C` marker keeps its two fields; ADR 002's format is unchanged.
8. **Diff library:** `similar` (already in the build through `insta`, same
   author), with a 300 ms limit after which the diff gets coarser, never wrong.

Recorded as an optional field on the `command` event (additive, so schema v1
readers ignore it), omitted when nothing changed:

```json
"files":[{"path":"/home/user/project/CLAUDE.md","change":"modified",
          "size_before":5120,"size_after":5390,"lines_added":6,"lines_removed":1,
          "diff":"diffs/18.diff","skipped":null}]
```

`skipped` says why there is no diff (`binary`, `too_large`, `unreadable`,
`sensitive`, `deleted`, `not_a_file`), so a report can say so instead of being
silently incomplete.

New on disk: an optional `diffs/` folder in the session directory, and
`"track_files": true` in `meta.json`. The flag lets a reader tell "nothing
changed" apart from "not tracked".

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
- Not tracked: lines bash runs without a `DEBUG` trap (function definitions,
  `( … )` subshells; see ADR 002), since their start marker comes only after they ran.
- `similar` moves from a dev-dependency (via `insta`) to a normal dependency.
