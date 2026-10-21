# Use cases

Real situations where `bbx` would have helped. They guide what gets recorded and
what the report highlights.

## 1. Undocumented dependencies on a new machine (2026-10-19)

**What happened.** At work, software had to be set up on a new machine. It needed
dependencies that had been installed by hand on the old machine at some point and were
never written down anywhere. Finding them meant trial and error: run, read the error,
guess the missing package, install, and repeat.

**How `bbx` helps.**

- If the original setup had been recorded, the report would list every install
  command (`dnf install …`, `pip install …`, `make install`, edited config files) in
  order, with whether each one succeeded.
- When setting up the new machine, recording the trial-and-error session gives
  you the missing documentation for free: the reproduction steps in the report
  *are* the install guide.

**What this asks of the tool.**

- M1: record `sudo` commands and their exit codes like any other command (failed
  attempts matter: they show what *didn't* work).
- M3 (done 2026-10-21, ADR 004): a **"Files changed"** section from
  `--track-files`, and **"How to reproduce"**, the successful commands in order.
- Still proposed: a deterministic **"System changes"** section in the report that
  picks out commands that change the machine: package managers (`dnf`, `apt`,
  `pip`, `cargo install`, `npm -g`, …), `make install`, `systemctl enable`, and
  writes under `/etc`. Successful ones become a ready-to-run checklist.
- Later: combining several sessions into one report, since a setup is often
  spread over several days and terminals.
