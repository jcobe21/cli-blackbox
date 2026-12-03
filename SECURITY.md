# Security policy

`bbx` records terminal sessions, so it handles sensitive material by nature.
Security reports are welcome and taken seriously.

## Supported versions

Only the latest released version receives fixes while the project is pre-1.0.

## Reporting a vulnerability

Please **do not open a public issue**. Use GitHub's private vulnerability
reporting instead: on the repository page go to **Security**, then
**Report a vulnerability** (a GitHub Security Advisory draft only the
maintainers can see).

Please include the `bbx --version`, your distribution and shell, what you did,
what you expected and what happened. A minimal reproduction helps most.

You can expect an acknowledgement within a few days. Once a fix is released the
advisory is published and you are credited, unless you prefer otherwise.

## What is in scope

- Secrets leaking into a report despite redaction (the raw session data on disk
  is deliberately unredacted, see the README's privacy section).
- Session files written with unsafe permissions or paths (traversal, symlinks).
- A recording that can be made to run commands, or to forge events, from
  crafted terminal output.
- Anything sent over the network without an explicit opt-in.
