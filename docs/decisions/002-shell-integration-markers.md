# 002 — Shell integration with private, per-session OSC markers

- **Status:** proposed (2026-10-19)

## Context

To turn a raw terminal stream into `command_start` / `command` events, `bbx` must
know exactly where each command begins and ends *in the byte stream*, plus the
command line, working directory and exit code.

The shell can tell us this by printing invisible escape sequences ("markers").
The usual standard is OSC 133 (FinalTerm), used by many terminals. But your own
terminal may already rely on OSC 133 (e.g. GNOME's VTE, VS Code, WezTerm). If `bbx`
consumed those, it would break that integration, so markers must be distinguishable
from anything else in the stream.

A side channel (pipe or socket) for markers was rejected: it races with the
terminal output, so byte offsets into `output.raw` would be approximate.

## Decision

The bash hooks print markers **in-band** using a private OSC number and a random
per-session token (the *nonce*):

```
ESC ] 6973 ; <nonce> ; <kind> [; <field>]* BEL
```

| Kind | Sent when                          | Fields              |
|------|------------------------------------|---------------------|
| `C`  | a command line is about to run     | `cmd`, `cwd`        |
| `D`  | it finished (next prompt or exit)  | `exit_code` (decimal) |

- Fields escape `\`, `;` and control characters as `\xNN`, so a field can never end
  the marker early.
- `bbx` strips only markers carrying *this* session's nonce. Everything else, including
  OSC 133 and markers from other sessions (e.g. `cat` of an old `output.raw`), passes
  through untouched. The nonce is a shell variable, not exported, so child programs
  don't inherit it. The startup files are named with a separate random value, so
  the nonce isn't in the shell's command line (`bash --rcfile …`) or `ZDOTDIR`,
  which other processes can read in `/proc` (until 0.2.0 it was). The file
  that sets the nonce (the rcfile, or zsh's `.zshrc`) removes itself as its
  first line, once the shell has it open (2026-12-27).
- Timestamps are taken by `bbx` when a marker arrives, not by the shell.
- `output.raw` holds the stream as the user saw it (markers removed). Event offsets
  point into that.
- A marker with our nonce that can't be parsed becomes a `marker_error` event.

### How the bash hooks find the command line

- "Command start" uses bash's `DEBUG` trap, armed only after the prompt is drawn so
  `PROMPT_COMMAND` internals are ignored. Existing `DEBUG`/`EXIT` traps and
  `PROMPT_COMMAND` (string or array) are kept and chained.
- The command text comes from `history 1`, trusted only if its number equals
  `$HISTCMD` as seen when the prompt was drawn (the number the next saved line
  gets). Otherwise the line wasn't saved (e.g. `HISTCONTROL=ignorespace`) and the
  text falls back to `$BASH_COMMAND`, which may show only the first part of a pipeline.
- An empty line or Ctrl-C at the prompt reruns `PROMPT_COMMAND` without a command;
  the hook recognises this (the first trapped command is our own `__bbx_precmd`)
  and records nothing.
- Some lines never trigger the `DEBUG` trap: function definitions and subshells
  like `( cd x && make )`. They are detected at the next prompt as a new history
  entry and recorded then, with the correct exit status but an empty output range
  (their output is in `output.raw`, just before the event). If such a line is also
  hidden from history, it is not recorded.
- "Command done" is sent from `PROMPT_COMMAND` (first in the chain, so it sees the
  real `$?`) and from an `EXIT` trap, so `exit 3` is recorded with its code. The
  `EXIT` trap only does so when the running command *is* `exit`/`logout`: if a
  signal (SSH drop, `kill`) ends the shell during another command, bash reports a
  meaningless `$?`, so that command is left as "never finished" (ADR 001).

### Addition: answer pipe for file tracking (2026-10-20)

With `bbx start --track-files` only, the rcfile also sets `__bbx_ack` to a private
pipe. After each `C` marker the hook waits, at most 2 s, for one line from bbx on
that pipe, so bbx can copy the files the command names before it runs. See
[ADR 003](003-file-change-tracking.md), point 7. The marker format itself is
unchanged.

### Addition: a `PS0` flag tells a typed line from Ctrl-D (2026-12-03)

Bash also runs the `DEBUG` trap for the commands of traps that fire at the
prompt: the `EXIT` trap after Ctrl-D (end of input) or a hangup, and others
such as `CHLD`. The hook was still armed there, and `$BASH_COMMAND` still named
the previous command, so it logged a phantom `command_start` that never
finished (QA-01; a fresh session logged the rcfile's last line). Nothing the
trap can see tells the two apart: `BASH_TRAPSIG`, `$LINENO`, `BASH_LINENO`,
`caller` and `$_` are the same.

What does differ: bash expands `PS0` after it has read a command line and
before running it, and never at end of input. So the hooks append a part to
`PS0` that sets a flag as a side effect and prints nothing:

```bash
${__bbx_none[__bbx_read=1]-}   # the subscript sets the flag; `-` for `set -u`
```

- `__bbx_arm` (end of `PROMPT_COMMAND`) clears the flag and re-appends our part
  if the user's `PS0` no longer has it, so a `PS0` set in `~/.bashrc` or later
  in the session is kept and extended, not replaced.
- In the `DEBUG` trap, flag clear and `$BASH_COMMAND` not `__bbx_precmd` means a
  trap is running at the prompt: the hook records nothing and stays armed.
  `__bbx_precmd` coming round again (empty line, Ctrl-C, function definition)
  keeps the rules above.
- Ctrl-D therefore ends the session like `exit` but without a closing command:
  the log has the user's commands and `session_end` with the shell's status.
  A hangup at the prompt leaves nothing "never finished"; a hangup *during* a
  command still leaves that command as "never finished" (ADR 001).
- Fallback, the old behaviour (Ctrl-D may log a phantom): bash before 4.4 (no
  `PS0`), and `shopt -u promptvars`, where bash would print `PS0` literally, so
  the hook takes its part out of `PS0` until `promptvars` is back on.
- Visible to the user only as an extra text in `echo "$PS0"`. The marker
  format and the event schema are unchanged.

### Addition: zsh (2026-12-03)

zsh sends the same `C` and `D` markers, from `preexec`, `precmd` and `zshexit`
hooks instead of a `DEBUG` trap and `PROMPT_COMMAND`. How zsh loads them and the
zsh-specific details are in [ADR 008](008-zsh-support.md). The marker format is
unchanged.

## Consequences

- The user's terminal integrations keep working; `bbx` is invisible.
- A program can't fake our markers without reading the nonce out of the shell's
  memory. Its private (`0600`) startup file is gone by the time the first
  command runs.
- Escaping costs well under 1 ms per command (pure bash, no subprocess); reading
  `history 1` costs one small subshell per command line.
- Commands run in nested shells (`ssh`, `sudo -i`, `docker exec`) aren't split into
  separate commands; their output lands in the outer command's output range.
