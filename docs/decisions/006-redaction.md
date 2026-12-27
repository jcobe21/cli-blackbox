# 006 — Redaction: secrets out of the report, raw data kept

- **Status:** accepted (2026-11-26)

## Context

Until now `report.md` held everything that was on screen: an `export
GITHUB_TOKEN=…`, a `mysql -pSECRET`, a `cat ~/.aws/credentials` or a `curl -v`
with its `Authorization:` header all went into a file that is made to be shared.
Principle 4 in CONTRIBUTING.md ("privacy by default") asks for secrets to be redacted
*before* anything leaves the machine, and M5 will send report material to an
LLM, possibly a remote one.

The recorder, on the other hand, must never lose data (principle 2), and a
debugging session is useless if half of it is `[REDACTED]`: engineers need host
names, IP addresses, git hashes and UUIDs.

## Options considered

**When to redact**

| Option | For | Against |
|---|---|---|
| A. At record time (events.jsonl, output.raw) | Secrets never reach the disk | Loses data for good: a false positive can't be undone, and rules improved later can't be applied to old sessions; slows the hot path of the recorder; output arrives in chunks, so a token can be split between two reads |
| B. When something is made from the session (report, later the LLM prompt) | Raw data stays complete; rules can improve and be re-run; whole texts are available | Secrets stay on disk in the session folder, under the user's home like their shell history |

**How to recognise a secret**: a fixed list of formats only; formats plus
names (`password=`, `--token`); or also any high-entropy string. Entropy alone
redacts every git SHA, UUID, checksum and base64 image in normal output.

## Decision

- **Option B.** Only what bbx *makes* from a session is redacted. events.jsonl,
  output.raw and diffs/ stay exactly as recorded, and the help says so.
- **On by default** for `bbx report`. `--no-redact` turns it off explicitly, and
  the report then says at the top that it is not redacted. `--redact-pii` also
  redacts email and IPv4 addresses (opt-in: debugging reports usually need them).
- **Rules** in `src/redact.rs`, regular expressions compiled once (`LazyLock`),
  applied most specific first. Each has a stable id that appears in the
  placeholder `[REDACTED:<id>]`, in the report's header line and in the stderr
  summary (`bbx: redacted 3 secrets (2 github-token, 1 url-password)`):

  | Id | What |
  |---|---|
  | `private-key` | `-----BEGIN … PRIVATE KEY-----` blocks (RSA, EC, OpenSSH, PKCS#8, PGP), multi-line; without END, to the end of the text; an END without its BEGIN takes the key lines above it. Also, without any BEGIN/END line (2026-12-03): a key body whose base64 starts like a private key does (OpenSSH `b3BlbnNzaC1rZXktdjE`, PKCS#1/PKCS#8 RSA `MII…IBAAK`/`MII…IBADAN`, PKCS#8 EC and Ed25519, SEC1 EC) with the base64 lines after it, and a text that is only one 32-byte base64 key (`cat wg.key`, `wg genkey`) |
  | `aws-access-key` | `AKIA…`, `ASIA…` and the other key-id prefixes |
  | `aws-secret-key` | 40-character secrets next to `aws_secret_access_key` / `SecretAccessKey`, or after `aws configure`'s prompt |
  | `github-token` | `ghp_ gho_ ghs_ ghu_ ghr_`, `github_pat_` |
  | `gitlab-token` | `glpat- glptt- gldt- glrt-` |
  | `slack-token`, `slack-webhook` | `xox[abposre]-…`, `hooks.slack.com/services/…` |
  | `stripe-key` | `sk_live_ sk_test_ rk_live_ rk_test_ whsec_` (not the public `pk_`) |
  | `google-api-key` | `AIza…` |
  | `anthropic-key`, `openai-key` | `sk-ant-…`; `sk-…`, `sk-proj-…` |
  | `jwt` | `eyJ….eyJ….…` |
  | `npm-token` | `npm_…` |
  | `vault-token` | HashiCorp Vault `hvs.…`, `hvb.…`, `hvr.…` (added 2026-12-03) |
  | `huggingface-token` | `hf_` and 34 letters/digits, mixed case (added 2026-12-03) |
  | `url-password` | `scheme://user:PASS@host`: user and host are kept |
  | `auth-header` | `Authorization:` / `Proxy-Authorization:` values (`Bearer`, `Basic`, …), and `Bearer <token>` alone |
  | `cli-password` | `mysql -pX` (attached only: `-p db` prompts), `sshpass -p`, `docker/podman/helm login -p`, `redis-cli -a`, `curl -u user:X`, `--password X`, `--db-password=X`, `--token X`, `--api-key X`, `-passin pass:X` |
  | `password-assignment` | `password=`, `DB_PASSWORD=`, `passwd:`, `MYSQL_PASS=`, JSON/YAML `"password": "…"`; a bare `pass` only as `pass=x` (not a small number) or `"pass": "x"`, since test runners print `PASS: name` (2026-11-27) |
  | `netrc-password` | `password <value>` in `~/.netrc` after `machine <host>` or `default`, on one line or several (added 2026-11-27) |
  | `pgpass-password` | the last field of a `~/.pgpass` line `host:port:db:user:password`: port digits or `*`, database and user start with a letter or are `*`, the password ends the line (added 2026-12-03) |
  | `secret-assignment` | `token=`, `FOO_TOKEN=`, `secret=`, `client_secret:`, `api_key=`, `X-Auth-Token:`, `<password>…</password>`, WireGuard's `PrivateKey`/`PresharedKey`, kubeconfig's `client-key-data` |
  | `high-entropy` | a random-looking word (20+ characters, letters and digits, ≥ 3.5 bits/char, not made of words, not a path) right after `key`, `token`, `secret`, `session id`, `auth`, `cookie`, `salt`, …; not after `public key`/`publicKey`/`pub_key`, not hex after `signing key` (a certificate id in dmesg), not a UUID after `session id`/`sid` (2026-12-03) |
  | `email`, `ipv4` | only with `--redact-pii`; `127.*` and `0.0.0.0` are kept |

  Values that stand for a secret rather than being one are kept, because they
  show how the work was done: `$DB_PASS`, `${TOKEN}`, `$(cat f)`, `{{ x }}`,
  `<placeholder>`, `****`, `null`/`true`/`yes`, and calls in code
  (`password = getpass.getpass()`, `input(`, `read_password()?`; 2026-12-03).
  `password:` prompts with nothing
  after them and messages like `passwd: password updated successfully` are kept.

- **Where in the pipeline:** load → clean (escape codes removed) → **redact** →
  trim/shorten → render. The report redacts the loaded session as a whole:
  title, folders, every command line (so also "How to reproduce", which repeats
  them), each command's whole cleaned output as one text (so a key block
  spanning lines is one match), notes, attachment and file paths, and whole
  diffs. Escape codes are removed first so a colour code inside a token can't
  hide it; trimming comes after, so no cut can leave half a token that no rule
  recognises.
- **Huge outputs** (over 8 MiB, ADR 004) are read as a head and a tail. Both are
  now cut at line breaks, so a token can't be split at the gap either.
- **One API for M5:** `Redactor::new(Scope)`, `redact(&str) -> Redacted { text,
  findings }`, `redact_into(&str, &mut Findings) -> String`, `Findings`
  (`total`, `by_rule`, `merge`, `Display`). The LLM pass must run every piece of
  prompt text through it; redacting twice changes nothing.

## Consequences

- `regex` added (already on the approved list). Patterns use ASCII word
  boundaries: with Unicode ones the regex crate falls back to a slow engine on
  any non-ASCII text, and 8 MiB of output took about a minute.
- No change to the event schema or the session layout.
- Known limits:
  - A secret with no known format and no telling name next to it (a password
    printed on its own line, an encrypted key body without its BEGIN line) is
    not found. The report's header line says so; check before sharing.
  - The session id and folder name come from the title's slug, made from the
    title *after* redaction (2026-12-03): `bbx start "deploy ghp_…"` gives
    `…-deploy-redacted-github-token`. `meta.json` keeps the title as typed.
  - `wg pubkey` prints a public key alone, the same shape as `cat wg.key`: it
    is redacted too.
  - An unquoted value with spaces (`password=a b`) loses only its first word.
  - False positives are possible: `password: word` at the end of a line, or a
    random-looking value after `key`. They cost a placeholder, not data.
  - The counts are replacements in the session's texts, not occurrences in the
    report: a command shown in three sections counts once.
  - Terminal views on this machine (`bbx list`, `bbx show`) are not redacted;
    nothing leaves the machine there.
  - Session folders were created with the default umask (usually readable by
    other local users). Since the release after 0.2.0 they are `0700` and
    their raw files `0600` (see `docs/session-layout.md`, "Permissions").
