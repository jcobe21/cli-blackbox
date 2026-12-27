# 007 — LLM write-up: a separate file, always redacted, opt-in to leave the machine

- **Status:** accepted (2026-12-03)

## Context

M5 adds what the deterministic report (ADR 004) can't do: say *why* something
failed, which attempt fixed it and what a reader should do next. That needs a
model, and a model is either local (Ollama) or remote (Anthropic). The principles
(CONTRIBUTING.md) ask for the LLM to be optional (principle 1), for secrets to be redacted
before anything leaves the machine and for nothing to go to a remote API
without an explicit flag (principle 4), and proposed `reqwest` for HTTP.

## Decision

**Usage.** `bbx report <id|last> --llm ollama|anthropic` writes `report.md`
first, exactly as without `--llm`, then `report-llm.md` next to it. Options,
all requiring `--llm`: `--model`, `--dry-run` (print the exact prompt, send
nothing, needs no key), `--yes`, `--max-prompt-chars` (default 48 000) and
`--timeout` (default 300 s).

| | Ollama | Anthropic |
|---|---|---|
| Where | `http://localhost:11434` (`BBX_OLLAMA_URL`) | `https://api.anthropic.com` (`BBX_ANTHROPIC_URL`) |
| Model | `llama3.2` (`BBX_OLLAMA_MODEL`, `--model`) | `claude-opus-5-5` (`BBX_ANTHROPIC_MODEL`, `--model`; also `claude-sonnet-5-5`, `claude-haiku-5-5`) |
| Key | none | `ANTHROPIC_API_KEY`, checked before anything is asked or sent |
| Request | `POST /api/chat`, `stream: false`, `num_ctx` sized from the prompt (8 K–32 K tokens) | `POST /v1/messages`, `anthropic-version: 2026-10-21`, `max_tokens` 16 000, no `temperature`; `fallbacks: "default"` for the Opus and Sonnet 5.5 models |

**ureq instead of reqwest.** `reqwest`'s blocking client runs a Tokio runtime
under the hood: it pulls in tokio, hyper, h2 and their dependencies for one
request per run, and makes the static musl binary noticeably bigger. `ureq` 3
is blocking by design, has no async runtime, and with `rustls` and `json` (no
default features) adds rustls, ring and webpki-roots. `ring` needs a C compiler
for the musl target; `.cargo/config.toml` points it at clang. Licences (ISC,
Apache-2.0, MIT, CDLA-Permissive-2.0) are on the `deny.toml` list.

**A separate file.** `report.md` stays deterministic and snapshot-tested (ADR
004): the same session gives the same bytes, with or without an LLM. The
write-up is a model's reading of it, can be wrong, and changes from run to
run, so it goes into `report-llm.md`, headed as an LLM text that names the
model and points back to `report.md`. A failed request (Ollama not running, a
missing key, a timeout, a refusal) exits non-zero and says `report.md was
written`; an earlier `report-llm.md` is only replaced when a new one is
complete (atomic write).

**Privacy.**

1. **The prompt is always redacted**, with the same rules as the report
   (ADR 006, through `Redactor`'s public API): title, folders, shell,
   recorder warnings, commands, whole outputs (before trimming, so a key
   spread over lines is one match), notes, attachment and file paths, diffs.
   `--no-redact` only concerns `report.md`; with `--llm` bbx says so on
   stderr. Refusing the combination was the alternative; it makes a user
   who wants an unredacted local report run bbx twice and gains nothing,
   because there is no case where an unredacted prompt is needed.
   `--redact-pii` applies to the prompt as well.
2. **Leaving the machine needs a yes.** For Anthropic, or an Ollama URL that
   isn't loopback, bbx prints where the prompt goes, how big it is and what
   was redacted, and asks `[y/N]`. Without a terminal it refuses unless
   `--yes` is given. `--llm anthropic` alone never sends anything from a
   script.
3. **The key** is read from the environment only, never printed (`Debug`
   hides it), sent only over https (plain http is refused unless the URL is
   loopback, for tests and local proxies), and never to another host:
   redirects are not followed. An `HTTPS_PROXY` from the environment is used
   for remote hosts but not for loopback.
4. The model gets session text between `<session>` tags and is told it is
   data, not instructions; `</session` inside the text is escaped, in any
   letter case.

**Budget and trimming.** The prompt is cut to `--max-prompt-chars`
(characters, closer to tokens than bytes; 48 000 ≈ 12 000 tokens, which a
small local model can take). Each command's output is first trimmed by the
report's own rules (compact.rs). If the prompt is still too big, commands are
ranked: tier 3 failed, interrupted or never finished; tier 2 the one before
and the two after a failure, or one that changed files; tier 1 the rest.
Then, biggest first within each step:

1. shorten tier 1, then tier 2 output to its first 5 problem lines and last 10;
2. leave out tier 1, then tier 2 output (a line says how many lines);
3. shorten the failures;
4. drop tier 1, then tier 2 commands from the timeline (`[… N commands
   omitted …: #3–#9]`);
5. leave out the failures' output; failures themselves are never dropped;
6. last resort, cut the end off.

Notes and attachments are always kept. A notice before the session tells the
model what was shortened or left out, and not to guess at it.

A run of dropped commands costs one line, whatever its length. Since the step
that makes the prompt fit can free far more room than was needed, the room
left is then given back in the reverse order (failures' output first) while
it fits (2026-12-27; before, each dropped command was counted as 80
characters, and long sessions lost their failures' output with most of the
budget unused).

## Consequences

- New dependency `ureq` (added on 2026-11-26, in place of the proposed `reqwest`). No change to the
  event schema. One new generated file in the session folder,
  `report-llm.md`, like `report.md`.
- Tests never touch a network or a real key: request/response shapes are
  pure functions, and the HTTP path runs against a fake server on 127.0.0.1
  (std `TcpListener`), including a check that no planted secret reaches any
  request body for either provider.
- Known limits: redaction misses what its rules don't know (ADR 006), and the
  consent message says so. The 3-characters-a-token estimate for Ollama's
  context is rough. Anthropic requests are not streamed; a very slow answer
  hits `--timeout`. The write-up is in whatever language the model picks from
  the title and notes.
