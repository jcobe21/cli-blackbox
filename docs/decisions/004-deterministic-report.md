# 004 — Deterministic report: readable output, smart trimming, sections

- **Status:** accepted (2026-10-21)

## Context

After the manual tests of 2026-10-20/21 the owner found the recorded session "not
really explicative": `events.jsonl` is machine data, and `output.raw` is the screen
stream exactly as the terminal received it. Measured on real sessions:

- `ls` output is wrapped in colour codes (`ESC[01;34m`…).
- `nano`, `vi` and `less` each leave 6–11 KB of screen drawing (cursor jumps,
  colours) that means nothing as text. All three switch to the terminal's
  alternate screen (`ESC[?1049h` … `ESC[?1049l`).
- `sudo dnf upgrade` left 4.4 MB: its progress bars are redrawn in place by moving
  the cursor up and erasing (`ESC[4A`, `ESC[0J`), 22 000 carriage returns in all.
  Fedora's `OSC 3008` context sequences (machine id, boot id) appear inside it.

The owner asked for the "automatic documentation" now, ahead of M2. M3 (the report
without an LLM) is its base: the M5 LLM pass reads the same cleaned material.

## Options considered

**Turning the raw stream into text**

| Option | For | Against |
|---|---|---|
| A. Own small cleaner: drop escape sequences, keep a simple line model (carriage return, backspace, cursor up/down, erase line/below), skip the alternate screen | No dependency; ~200 lines; exactly the cases measured; easy to test | Not a full terminal: absolute cursor moves outside full-screen programs are approximate |
| B. `vt100` crate (a terminal emulator) | Closer to what was on screen in odd cases | New dependency; built around a fixed-size screen, awkward for thousands of lines of scrollback |

**How much output per command**: a fixed cap (40 or 100 lines, or everything)
versus rule-based "smart" trimming that keeps the lines that matter.

## Decision

Agreed with the owner on 2026-10-21:

- **Option A**, our own cleaner (`src/report/clean.rs`).
- **Smart trimming** by fixed rules (`src/report/compact.rs`), no LLM.
- A **"Files changed"** section from `--track-files` data (the question left open
  in ADR 003 and `docs/use-cases.md`).

Details:

1. **Cleaning.** Each command's bytes are decoded as UTF-8 (invalid bytes become
   `�`) and run through a line model with an unbounded number of lines:
   - text overwrites at the cursor; `\r`, `\n`, backspace and tab move it;
   - cursor up/down/left/right/column (`A B C D E F G`), erase in line (`K`) and
     erase in display (`J`) are applied; `ESC[H` positions are taken relative to
     the first line of that command's output (so `clear` ends up empty);
   - every other sequence is dropped: colours, modes, window titles, OSC (this
     removes Fedora's `OSC 3008` from the report), DCS and charset switches;
   - while the alternate screen is on, everything is ignored and the command is
     marked as a **full-screen program**. The report says "full-screen program;
     its screen is not shown" instead of printing the drawing.
   - Trailing spaces are trimmed and trailing empty lines removed.

2. **Trimming** (each marker line is clearly bbx's, e.g. `[… 1234 lines skipped …]`):
   - runs of 4 or more *similar* lines (equal once every run of digits is
     replaced) keep their first and last line, with
     `[… N similar lines …]` between them;
   - up to **40 lines** after that: shown in full;
   - longer: keep the **first 5** lines, every **problem line** with **1 line**
     before and after (at most the first 15 problem lines; the root cause is
     usually the first error), and the **last 20** lines, or the **last 50** for
     a command that failed. Gaps are marked with how many lines were skipped;
   - a problem line contains, ignoring case: `error`, `fail`, `fatal`, `warning`,
     `denied`, `not found`, `no such file`, `cannot`, `can't`, `unable`,
     `traceback`, `panic`, `exception`, `segmentation fault`, `abort`,
     `timed out`, `refused`;
   - diffs in the report are capped at 60 lines and then point to the diff file.

   The full output always stays in `output.raw`; trimming only affects the report.

3. **Sections** of `report.md`, written into the session folder (overwritten on
   every run, atomically):
   - **Header**: title, local date and time span, duration, `user@host`, shell,
     starting folder, and a line saying the report is **not redacted** yet (M4).
   - **Summary**: counts (commands, failed, interrupted, files changed) and
     warnings (recording didn't finish, damaged lines, marker errors).
   - **Timeline**: one table row per command (and note, when M2 adds them):
     time, duration, result, command.
   - **Commands**: per command, its folder when it changed, the cleaned and
     trimmed output, and its file changes with diffs.
   - **What failed**: failed commands (exit code other than 0) and interrupted
     ones (130 = Ctrl-C), with their last output lines. *How* each was fixed
     needs understanding, so that is left to the M5 LLM pass.
   - **Files changed** (only with `--track-files`): every file, change type,
     `+N −M`, diff file or why there is none.
   - **How to reproduce**: commands that succeeded, in order, with `cd` when the
     folder changes. Left out: the closing `exit`, `clear`, `history`, and
     read-only viewers (`ls`, `ll`, `pwd`, `cat`, `less`, `more`, `head`,
     `tail`, `man`) when they don't redirect output. An editor command whose
     changes were recorded is replaced by the `patch` command that replays them.
   - **Open questions**: commands that never finished and anything the summary
     warned about.

4. **Deterministic**: the same session and time zone always give the same file,
   byte for byte, so it is snapshot-tested with `insta`.

## Consequences

- No new dependency, no change to the event schema or the session layout
  (`report.md` was already part of it).
- The report contains whatever was on screen, unredacted, until M4. It stays on
  the machine; the M5 LLM pass will refuse to run without redaction.
- Known limits of the cleaner: no line wrapping (a line is as long as the program
  printed it), wide characters count as one column, and absolute cursor moves
  outside full-screen programs are approximate. Tuning numbers (40, 5, 20, 50, 15,
  60) are constants in one place and can change without a schema change.
