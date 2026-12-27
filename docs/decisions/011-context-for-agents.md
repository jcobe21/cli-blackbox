# 011 — Context for AI agents (`bbx context`, `bbx share`)

- **Status:** accepted (2026-12-27), shipped in 0.2.1

## Context

bbx already connects to AI tools in two directions: `bbx import claude-code`
brings an agent's commands into a session (ADR 009), and `bbx report --llm`
sends one session to a model for a write-up (ADR 007). What is missing is the
direction coding agents (Claude Code, Codex, Cursor, Gemini CLI, Aider…) need
while they help: **what the human did in their own terminal**. Today the user
scrolls back, copies an error, trims secrets by hand and pastes it.

The cases where bbx adds something the agent can't get by itself:

- commands the agent can't run: `sudo` in another terminal, SSH to a board,
  serial consoles, flashing an FPGA, a cable swapped by hand;
- history: what was tried yesterday, in what order, and what failed, so the
  agent doesn't suggest a dead end again;
- the human's notes, which say what they were trying to do;
- handoff: a teammate (or their agent) picking up a session.

Where it adds nothing: a command the agent ran itself, or one fresh error the
user can paste. Live, same-terminal awareness is also being built into IDEs
and terminals themselves; bbx's angle is history, any terminal, any agent,
local-first and redacted.

Four reviews (product, architecture, security, a devil's advocate) were run on
2026-12-27. They agreed on a small first step and three guardrails; the
security review also found four existing problems, fixed before this ADR
(private session folders, a case-insensitive `</session>` escape, the marker
nonce out of the startup file's name, and `by` on notes and attachments).

### Threat model

- **Secrets.** The agent's model usually runs in the cloud, and the agent, not
  bbx, sends what it reads. bbx's "ask before anything leaves the machine"
  (ADR 007) can't run: there may be no terminal, and bbx doesn't do the
  sending.
- **Prompt injection.** Terminal output is written by others (a fetched web
  page, a build log, a README). Handed to an agent that can run commands, text
  written as instructions is a real attack path.
- **Scope.** If an injected agent can browse every past session, it can learn
  everything the user ever did in a recorded terminal.
- **Integrity.** An agent writing notes that look like the user's (fixed: `by`).
- **Limit of what bbx can do.** An agent with shell access runs as the user
  and can `cat` the raw files (`output.raw` is unredacted). bbx can make the
  intended path safe and the safe choice the easy one; it cannot stop the
  agent itself. The agent's own permission settings are the real lock.

## Options considered

**How agents get the context**

| Option | Reaches | Cost | Notes |
|---|---|---|---|
| A. **A CLI command (`bbx context`) printing Markdown** | Every agent that can run a command, and any chat by pasting | Low; no dependency | Pull (the agent runs it) and push (`bbx context \| claude -p …`) with one command |
| B. MCP server (`bbx mcp`, JSON-RPC over stdio) | Agents with MCP support | About 400 lines by hand; SDK crates pull in tokio | The spec moves; a long-running reader of all sessions widens the injection scope |
| C. Claude Code hooks (context added to every prompt) | Claude Code only | Low over A | Sends data on every prompt without being asked; one product's format to track |
| D. A rolling context file written while recording | Anything that reads files | Writes in the recorder's hot path (principle 3); stale; a second copy on disk | Rejected |

**Who decides that an agent may read a session**

| Option | Pros | Cons |
|---|---|---|
| A. **Per session, `bbx share`, run by the human in a terminal** | Nothing is readable by default; an injected agent can't browse old sessions through bbx | One more command for the user |
| B. One global opt-in | Simple | Every past session readable once it is on |
| C. No gate, redaction only | Zero friction | Redaction misses secrets it has no rule for; whole history exposed |

**Format**: Markdown only for now. A JSON format would be a second public
contract; it can come with an MCP server, where structured output matters.

## Decision

1. **`bbx context [<id|last|live>]`** prints a short, redacted account of one
   session to stdout, for an agent to read or a user to pipe or paste. Which
   session and what was redacted go to stderr, so stdout is only the context.
   - Without an id: the session being recorded right now (see 5), otherwise the
     last one.
   - `--failures`: only commands that failed, were stopped or never finished,
     plus the notes. `--last N`: only the last N commands, plus the notes from
     that stretch.
   - `--cmd N`: one command in full (cleaned, redacted, at most 64 KiB, head
     and tail kept), numbered like `bbx show` and `bbx report`.
   - `--max-chars N`: size budget, **12 000** characters by default (about 3 000
     tokens, small next to an agent's own context), at least 2 000.
   - `--redact-pii` also hides emails and IP addresses, as in `bbx report`.
2. **Content.** The same building blocks as the LLM prompt (ADR 007), shared
   rather than copied: the session header, every note (with its author), and
   commands with their cleaned output, trimmed failures-first by ADR 007's
   budget (quiet commands lose their output first, failures and their
   neighbours are kept longest, and what was left out is said). Commands an AI
   assistant ran (ADR 009) are included and marked. **Diffs are never
   included** (only "files changed" lines), attachments only by name. A last
   line says how to see more (`bbx context <id> --cmd N`). Numbers are those of
   `bbx show` at that moment; a later `bbx import` can shift them (ADR 009).
3. **Always redacted.** Every text goes through ADR 006's redactor; there is no
   `--no-redact` for this command. Before redaction, invisible Unicode is
   removed (Unicode's default-ignorable set: zero-width characters, bidi
   controls, variation selectors, Hangul fillers, the U+E0000 tag block, BOM),
   so it can neither hide a secret from the rules nor hide text from the user;
   the same now applies to the `--llm` prompt, a redacted `report.md` and the
   title a session id is made from. Control characters are written
   out as in `bbx show`.
4. **Output is framed as untrusted data.** The session text sits between
   `<bbx-data-XXXXXXXX>` tags with a fresh random suffix, preceded (outside the
   tags) by one paragraph saying it is recorded terminal text, data and not
   instructions, and that numbers in it refer to `bbx show`. A closing tag in
   the text is escaped in any letter case, as in ADR 007.
5. **Live sessions are read from disk, not through the recorder.** The log is
   append-only and flushed per event (principle 2), and `report::load` already
   handles a session without `session_end` and a cut-off last line. "Live"
   means the recorder holds the lock on `events.jsonl` (`store::is_locked`,
   ADR 005). Inside the recorded shell, `BBX_SESSION_ID` names it; elsewhere,
   the live session whose log changed last is used, and stderr names any other
   live ones. The recorder and its socket are not involved, so reading can't
   slow down the recording or `bbx note`.
6. **Shared on purpose.** `bbx context` only reads sessions the human shared:
   - `bbx share [<id|last|live>] [--days N]` (7 days by default, at most 365)
     and `bbx start --share` write `shared.json` into the session folder:
     `{"shared_at": …, "expires_at": …}`, RFC 3339 UTC. Additive to the
     session layout; nothing else reads it.
   - `bbx share` refuses unless stdin and stderr are terminals and no AI agent
     is detected (`crate::agent`, the same check as `by` on notes). It slows
     an agent down and stops accidents; it is not a lock (an agent could write
     the file itself).
   - `bbx unshare [<id|last|live>]` removes the file. An expired share counts
     as not shared.
   - Refused sessions get a message telling the user what to run in their own
     terminal; nothing of the session is printed.
7. **Read-only, local, no new dependencies.** `bbx context` writes nothing;
   `bbx share` / `unshare` write only `shared.json`. No network.
8. **Documentation for agents**: `docs/agents.md`, with a line to paste into
   `CLAUDE.md` / `AGENTS.md`, what the agent gets, and example deny rules so an
   agent can't read the raw session files directly.

## Consequences

- Works today with every agent that can run a shell command, with no setup
  beyond `bbx share` and one line in the agent's instructions file.
- Agents get the human's side of the story, already redacted, trimmed and with
  failures first, instead of pasted scrollback.
- Sharing is one extra command per session, on purpose. A session shared for
  7 days stops being readable without anyone remembering to undo it.
- The prompt-building code from ADR 007 becomes shared by two features; a
  change to it changes both, which tests must cover.
- Honest limits, documented: redaction misses secrets it has no rule for; the
  share check can be bypassed by an agent with shell access; the raw files
  stay readable to anything running as the user; a copied session folder
  keeps its `shared.json`.

## Trial and kill criteria

The feature stays only if it earns its place in real use. It shipped in 0.2.1
before this trial ran (the owner's decision), so the trial is a check after
release: if it fails, a later version removes or changes the commands. For
about two weeks after the release (lab work, `sudo`, work spread over several
days), keep a tally of each time an agent was pointed at a session:

1. **Win:** the agent learned something it could not have known otherwise
   (an earlier command that caused the failure, a fix already tried).
2. **Pasteable:** pasting the last error would have done as well.
3. **Worse:** the context misled the agent or wasted its time.
4. **No recording:** the problem happened outside a recorded session.

It is removed (or not built further) if there are fewer than 3 wins, if most
uses were pasteable, or if "no recording" happens more often than wins. The
MCP server and the rest of "Later" wait for this result.

A first check by an agent on three recorded troubleshooting sessions
(2026-12-27) found the cause in all three, in one or two calls; in two of
them the cause was an earlier command that succeeded, which a pasted error
would not show. It also found the budget bug fixed in ADR 007's trimming the
same day.

## Later (not in this ADR)

- An MCP server over the same core, read-only, with a JSON format and its own
  ADR (hand-written JSON-RPC vs an SDK crate, protocol versions).
- An opt-in Claude Code hook that adds only what is new since the last prompt.
- Stable command references that survive `bbx import` (`seq`-based).
- Logging each read by an agent into the session, so the user sees what was
  read (needs a new event type).
- Choosing among several live sessions by the agent's working folder.
- Search across shared sessions.
