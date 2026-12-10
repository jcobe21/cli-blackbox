# 008 — Recording zsh

- **Status:** proposed (2026-12-03)

## Context

Until v0.1.0 `bbx start` refused any `$SHELL` but bash. zsh is the default shell
on macOS and common on Linux desktops, so it was the first item on the roadmap
after the first release.

bash has `--rcfile`, which replaces `~/.bashrc` with a file of ours that loads the
user's one and then adds the hooks. zsh has no such option. It reads its startup
files from `$ZDOTDIR` (or `$HOME` when it isn't set): `.zshenv` always, `.zprofile`
and `.zlogin` for login shells, `.zshrc` for interactive ones. The user's own
`.zshenv` may set `ZDOTDIR` itself (a common way to keep the files in
`~/.config/zsh`), so where their `.zshrc` lives is only known after their
`.zshenv` has run.

The markers (format and nonce, [ADR 002](002-shell-integration-markers.md)) and
the file-tracking handshake ([ADR 003](003-file-change-tracking.md)) stay the same;
only the way zsh produces them is new.

## Decision

### Start-up: a private `ZDOTDIR`

bbx makes a private folder, `bbx-<nonce>.zsh` (mode 0700) in `$XDG_RUNTIME_DIR`
(or the temp dir), and starts `zsh -i` with `ZDOTDIR` pointing to it. It is an
interactive, non-login shell, as with bash: `.zprofile` and `.zlogin` are not read.
The folder holds two files, both 0600, and is removed with everything in it when
the recording ends.

1. **`.zshenv`** (`assets/hooks/zshenv.zsh`, after two lines bbx writes): puts back
   the `ZDOTDIR` the user had (exported, or unset), loads the user's `.zshenv` from
   where zsh would have, notes where it leaves `ZDOTDIR` and whether it is
   exported, then points `ZDOTDIR` at bbx's folder again (not exported) so zsh
   reads bbx's `.zshrc` next.
2. **`.zshrc`** (`__bbx_nonce`, the answer pipe if any, then
   `assets/hooks/zsh.sh`): gives `ZDOTDIR` back exactly as the user's `.zshenv`
   left it, defines the hook functions, loads the user's `.zshrc`, then installs
   the hooks.

So the user's `.zshrc`, plugins and `compinit` see their own `ZDOTDIR`, and
programs started in the session see the same environment as without bbx. The
system `zshrc` runs while `ZDOTDIR` is still bbx's folder; on macOS it sets
`HISTFILE=${ZDOTDIR:-$HOME}/.zsh_history`, which `zsh.sh` moves back to the user's
folder. Anything else a system file writes into bbx's folder (a `.zcompdump`) is
removed with it.

### Hooks

- **Start** (`C`): a `preexec` hook, added after the user's own, so it runs right
  before the command. `$1` is the line as typed (after history expansion, before
  aliases), also when it isn't saved to history (`HIST_IGNORE_SPACE`); with
  history off it is empty and `$3` (aliases expanded) is used. Unlike bash, zsh
  runs `preexec` for every line, including function definitions and `( … )`
  subshells, and never for an empty line, Ctrl-C at the prompt or Ctrl-D.
- **End** (`D`): a `precmd` hook placed first in `precmd_functions`, so the end is
  marked before the user's prompt code prints. zsh gives every `precmd` hook the
  command's `$?`, so the order changes nothing for the user's hooks.
- **`exit` inside a line** (`exit 3`, `false || exit 4`): no prompt follows, so a
  `zshexit` hook sends the end with the shell's status, but only if the line runs
  `exit`, `logout` or `bye` as a command (checked on the parsed words of the line as typed and with aliases expanded, so `alias q=exit` counts), and only
  in the shell itself: zsh also runs `zshexit` when a subshell exits
  (`(exit 3); …`, `exit 5 | cat`, a background `( … ) &`), and the line goes
  on, so a hook with `ZSH_SUBSHELL` above 0 sends nothing. A hangup
  during another command leaves that command "never finished" (ADR 001), as in
  bash.
- Markers are printed to `/dev/tty`, so they still reach bbx while a prompt
  framework (powerlevel10k's "instant prompt") has redirected the shell's stdout.
- The functions are defined before the user's `.zshrc` runs (its aliases can't
  change them) and each starts with `emulate -L zsh` (its options can't either).
  Escaping works on bytes in the C locale, like bash's and the Rust decoder.

### PROMPT_SP is left out of the command's output

With `PROMPT_SP` (on by default) zsh prints, after every command and *before* any
`precmd` hook: `PROMPT_EOL_MARK` (`%` in bold reverse), spaces up to the right
margin, `\r`, as many spaces as the mark is wide, `\r`. On a terminal that shows
the mark only after output that didn't end with a newline. Because it comes before
our end marker, it would land in every command's output range, and the report's
cleaner, which doesn't wrap lines, turned `printf abc` into ` bc%`.

The tracker of a zsh recording keeps the last 4 KiB of the running command's output
and, at the end marker, leaves out a trailing block of exactly that shape: the mark
(a few printable characters with colour sequences around them), at least one
space, `\r`, as many spaces as the mark is wide, `\r`. Anything else (PROMPT_SP
off, a job notice printed after it) leaves the range as it is. The bytes stay in
`output.raw`; only the event's range is exact, as it is with bash.

### Alternatives considered

- **Prefixing `PROMPT_EOL_MARK` with a marker**, so zsh itself tells where PROMPT_SP
  starts: exact, but it changes a variable the user can see and set, against "zero
  friction".
- **Turning `PROMPT_SP` off and printing it ourselves** from `precmd`: changes the
  shell's options and needs terminal details (`xn` margin) zsh knows better.
- **Fixing it in the report's cleaner only:** simpler, but every zsh command's
  range would hold prompt bytes, also for later consumers of `output.raw`.
- **`zsh -o …` or `-d` with `source` lines on stdin:** no clean way to run code
  after the user's `.zshrc` without the `ZDOTDIR` indirection.

## Consequences

- `$SHELL` may be bash or zsh, judged by the file name (`/bin/zsh`,
  `/opt/homebrew/bin/zsh`). Other shells are still refused with a hint.
- `meta.json` and `session_start` already carry the shell's path; no schema or
  layout change.
- Known limits:
  - A `precmd` *function* (not a hook in `precmd_functions`) runs before every
    hook, so what it prints counts as the previous command's output, and the
    PROMPT_SP block before it is then kept.
  - Hooks removed later in the session (`precmd_functions=()`, `add-zsh-hook -D`)
    stop the recording of commands, as with a rewritten `PROMPT_COMMAND` in bash.
  - `exec zsh` inside a recording starts a shell without hooks.
