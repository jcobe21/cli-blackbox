# Validation of `bbx` as a user, 2026-11-27

Does bbx do what README.md, docs/features.md, CHANGELOG.md "Unreleased" and the
`--help` texts promise? Checked on `main` at `5a453a1` (M4 redaction merged), debug
build, Fedora 44, bash 5.3. Every run used a fresh `BBX_DATA_DIR` and a throwaway
`HOME`. All secrets were fake and made up at run time.

Drivers in `scripts/qa/` (shared harness `ptydrv.py`), run from the repo root:

```bash
BBX=target/debug/bbx python3 scripts/qa/v01_claims.py      # claims, 77 checks
BBX=target/debug/bbx python3 scripts/qa/v02_redaction.py   # redaction FP/FN, 66 values
BBX=target/debug/bbx python3 scripts/qa/v03_robust.py      # robustness, 22 checks
```

**Result:** 95 of 99 claim and robustness checks pass. The 4 failures are 2 open
bugs: QA-01 (Ctrl-D, counted twice) and QA-07 (damaged log, counted for `show`
and `report`). Redaction kept 22 of 26 harmless values and caught 36 of 40
secrets after this run's fixes (33 before). Fixed on the branch: 3 redaction
misses, the stderr panic (QA-04) and the docs.

## Claims

| Area | Claim (where) | Result |
|---|---|---|
| start | Records each command with folder, times, exit code, output (`false` 1, `ls /missing` 2) | pass |
| start | Heredocs and Unicode kept verbatim | pass |
| start | `BBX_SESSION_ID` and `BBX_SESSION_SOCKET` set inside; socket removed on exit | pass |
| start | `exit 3` makes bbx exit 3; Ctrl-D ends the session with 0 | pass |
| start | Ctrl-D: "session ends" (features.md) without a phantom command | **fail**: QA-01, still open (V-01) |
| start | Nested `bbx start` refused | pass |
| start | Ctrl-C at the prompt or on a half-typed line: nothing recorded; on `sleep` or a pipeline: 130, recording goes on | pass |
| note | From args, from stdin (`-`), after `--`; prints nothing on success | pass |
| note | `-` over 64 KiB refused with a hint to attach | pass |
| note | Outside a session: refused with a hint | pass |
| note/attach | `--session <id>` adds to a finished or killed session | pass |
| note/attach | `--session` refuses a session still recording (inside, and from another terminal) | pass |
| attach | Copy into `attachments/`, second copy `scope-2.png` | pass |
| attach | Refuses folders, devices, files over `--max-size`, `.env` without `--force` | pass |
| attach | `--force` takes `.env`; saved as `env` (the leading dot is dropped) | pass, see V-12 |
| list | Columns ID STARTED DURATION CMDS TITLE; closing `exit` not counted; `unfinished` after `kill -9` | pass |
| list | `--json` fields `id, path, title, host, started_at, ended_at, duration_secs, commands` | pass |
| list | A damaged session is listed with `?` | pass |
| show | ✓, ✗ N, ⚡ statuses; 📝 notes and 📎 attachments in order; `+MM:SS`; late note shown | pass |
| show | `-o`, `--failed`, `--cmd N` (prints the full output, 400 000 lines), `--color always/never`, no colour when piped | pass |
| show | `last`, unique prefix, ambiguous prefix lists matches, unknown id exit 1 | pass |
| show | "Works on unfinished and damaged sessions" (features.md) | unfinished: pass. Bad line mid-file: **fail** (QA-07). Doc fixed |
| report | Writes `report.md` with summary, timeline, what failed, how to reproduce, open questions; notes and attachments in it; `exit` left out | pass |
| report | `last`, prefix; `--llm` says not implemented; `--no-redact` says so at the top | pass |
| report | Files changed section with `--track-files`; vi change replayed with `patch` | pass |
| report | Full-screen programs noted, not dumped; long output trimmed, error line kept | pass |
| report | Works after `kill -9`; the running command shown as never finished | pass |
| report | Works on a damaged session | **fail**: QA-07, still open (V-09) |
| rm | `-y last` deletes; no TTY and no `-y`: refused; on a TTY asks, `n` keeps it; `../../etc` refused; own session refused | pass |
| rm | features.md: "Refuses the session being recorded" | **mismatch**: a session recording in another terminal is deleted after a warning (as `rm --help` says). Doc fixed, see V-06 |
| completions | bash, zsh, fish, elvish, powershell; the bash script loads | pass |
| --track-files | created / modified / deleted, diffs saved, `meta.json` `track_files: true` | pass |
| help | `-h` short, `--help` with quick start and environment; `bbx help report` equals `bbx report --help` | pass |
| README | ADR list, `--redact-pii` in the commands table | **mismatch**: ADR 005 and 006 missing, `--redact-pii` missing. Fixed |
| features.md | "The report is not redacted (M4)"; diffs "redaction (M4) will cover them"; no redaction section; overhead 3.7 ms | **mismatch**: stale. Fixed (overhead from the 2026-11-26 measurement) |
| CHANGELOG | Unreleased lists redaction | **mismatch**: no redaction entry. Fixed |

## Robustness

| Situation | Result |
|---|---|
| Ctrl-C at the prompt, on a half-typed line, on `sleep 20`, on `yes \| head \| cat; sleep 20` | pass |
| Ctrl-D after commands | ends with 0, but the last command is logged again as "never finished": report says "4 commands: 1 ok, 2 stopped with Ctrl-C, 1 never finished" for 3 commands (QA-01) |
| `vi` edit with `--track-files`, `less` with paging, resize while in `less` (`stty size` 40 120 afterwards) | pass |
| `seq 1 400000` plus an error line: 3.1 MB `output.raw` | recorded; 1.8 KB report keeps `error: disk almost full`; report in 1.5 s (debug build) |
| `kill -9` of bbx during `sleep 30` | log readable to that point, no `session_end`, `list` says unfinished, `report` and `show` work, `note --session last` works, socket tidied |
| Two sessions at once in two PTYs | notes, stdin notes and attachments each go to their own session |
| `bbx rm -y` of session B while B records in another PTY | deleted after a warning (V-06) |
| bbx's stderr on `/dev/full` (QA-04) | was exit 101; now records and exits with the shell's status (fixed) |
| `PROMPT_COMMAND` overwrite or append, `trap … DEBUG` inside the session (QA-02, `t05_hooks.py`) | still 0 of 3 commands recorded, no warning |

## Redaction

One session with real tools (`git`, `uuidgen`, `base64`, `hexdump`, `od`, `sha256sum`,
`ssh-keygen`, `openssl genpkey`) and `cat` of realistic files. Each value was looked
up in `bbx report --no-redact` (it reached the report) and in `bbx report`.

**Kept (false positives)**: 22 of 26 kept.

| Value | Where | Result |
|---|---|---|
| git SHA (`git rev-parse`, `git log` `commit %H`) | real git | kept |
| UUIDs (`uuidgen`, `/proc/.../uuid`, `UUID=…`, `x-request-id:`, k8s `uid:`) | real, files | kept |
| base64 of 48 random bytes, `integrity sha512-…`, CSP `'sha256-…'` | real, npm log | kept |
| `hexdump -C`, `od -t x1z` (no `xxd` on this machine) | real | kept |
| `0x08000000`, `0x20001ff0` (OpenOCD, gdb `x/4xw`, `st-flash write`) | STM32 logs | kept |
| `sha256sum`, `md5sum`, `sha1sum`; pip `--hash=sha256:…` | real, CI log | kept |
| `Digest: sha256:…`, `docker images --digests`, `"Id": "sha256:…"` | docker log | kept |
| Bazel, Nix store, `target/debug/deps/…-<hash>.rlib`, `…/token_refresh_handler.rs` | paths | kept |
| `Cache restored from key: Linux-cargo-<64 hex>`, Gerrit `Change-Id: I<40 hex>` | CI log | kept |
| `ssh-keygen` fingerprint `SHA256:…`, WireGuard `PublicKey = …` (config file) | real, wg0.conf | kept |
| `PASS_MAX_DAYS 99999` (`grep ^PASS /etc/login.defs`) | real | kept |
| **`Loaded X.509 cert 'Fedora kernel signing key: <40 hex>'`** | dmesg | **FP** `high-entropy` |
| **`public key: <base64>`** (`wg show`) | wg.txt | **FP** `high-entropy` |
| **`new session id: <uuid>`** | app log | **FP** `high-entropy` (by design in ADR 006, but `report --help` says UUIDs are kept) |
| **`password = getpass.getpass()`** | Python source | **FP** `password-assignment` |

**Caught (false negatives)**: 36 of 40 caught; 33 before this run's fixes.

| Secret | Result |
|---|---|
| AWS access key id and secret (`export`, `~/.aws/credentials`), STS `SecretAccessKey` and `SessionToken` | caught |
| OpenSSH key from `ssh-keygen`, PKCS#8 from `openssl genpkey`, PGP private key block | caught |
| `curl -H "Authorization: Bearer …"`, `curl -v` log `> Authorization:` and `X-Auth-Token:`, `curl -u admin:…` | caught |
| `mysql -p…`, `sshpass -p`, `redis-cli -a` | caught |
| `https://deploy:<token>@…` (git clone), `postgresql://app:<pw>@…` (psql, `.env`) | caught |
| `export GITHUB_TOKEN= CI_JOB_TOKEN= VAULT_TOKEN= HF_TOKEN=`, and the same in `env \| grep` output | caught |
| GitHub `ghp_`, `github_pat_`, GitLab `glpat-`, Slack `xoxb-` and webhook, Stripe `sk_live_`, Google `AIza`, OpenAI `sk-proj-`, Anthropic `sk-ant-`, npm `npm_` | caught |
| JWT on its own and as `token=<jwt>` in a log | caught |
| k8s Secret `password: <base64>`, kubeconfig `token:`, docker `config.json` `"auth"` | caught |
| A token in a `bbx note`, and in the session title (report heading) | caught |
| A token written to a file with `--track-files`: kept in `diffs/`, redacted in the report | caught |
| `~/.netrc` random password (24 chars) | caught (`high-entropy`) |
| `~/.netrc` human-style password (`password correcthorse…`) | **was FN, fixed** (`netrc-password`) |
| WireGuard `PresharedKey = …` | **was FN, fixed** (`secret-assignment`) |
| kubeconfig `client-key-data: <base64 private key>` | **was FN, fixed** (`secret-assignment`) |
| **Vault `hvs.…`, Hugging Face `hf_…` on their own** (`echo`) | **FN**: format not known (caught when next to `VAULT_TOKEN=`) |
| **`~/.pgpass` line `host:5432:db:user:<pw>`** | **FN** |
| **`cat wg.key`: a bare base64 private key** | **FN**: ADR 006 known limit |

`--redact-pii`: email and `10.20.30.40` removed; `127.0.0.1`, `0.0.0.0` and host
names kept. Without it all are kept. pass.

`bbx show -o` printed every one of the 36 caught secrets in clear. That is by design
(ADR 006: terminal views on this machine aren't redacted), and `bbx list --json`
shows the title unredacted too. The stderr summary and the report header line
(`> **Redacted:** 65 secrets (12 secret-assignment, …)`) match.

## Issues

| ID | Severity | Summary | Status |
|---|---|---|---|
| V-01 | major | Ctrl-D records a phantom "never finished" copy of the last command (QA-01) | fixed 2026-12-03 as proposed below (ADR 002); tests in `tests/record.rs` |
| V-02 | minor | `.netrc` human-style passwords not redacted | fixed `fbc3fe3` |
| V-03 | minor | WireGuard `PresharedKey` not redacted | fixed `fbc3fe3` |
| V-04 | minor | kubeconfig `client-key-data` (a base64 private key) not redacted | fixed `fbc3fe3` |
| V-05 | minor | Unwritable stderr: `bbx start`, `report`, `rm` panic with exit 101 (QA-04) | fixed `58272ca` |
| V-06 | minor | `bbx rm -y` deletes a session that is recording in another terminal, with only a warning | fixed on main by the verification branch (`4cf3268`): now refused |
| V-07 | minor | Redaction FPs: `public key:` / `signing key:` + hash, UUID after `session id`, `password = getpass()` | open, design |
| V-08 | minor | Redaction FNs: `hvs.`, `hf_` on their own, `~/.pgpass`, bare key files | open, rule gaps |
| V-09 | minor | A bad line in the middle of `events.jsonl` stops `show` and `report` (QA-07) | fixed 2026-12-03: skipped, one warning on stderr and in the report |
| V-10 | major | `PROMPT_COMMAND` / `DEBUG` trap changed inside the session breaks recording silently (QA-02) | open, unchanged |
| V-11 | cosmetic | A token in the title stays in the session id (lowercased, cut at 40 characters) | open, ADR 006 known limit |
| V-12 | cosmetic | `bbx attach .env --force` saves it as `attachments/env`; the dot is gone | open |
| V-13 | minor | Docs out of date: features.md (no redaction, "not redacted", `rm`, `show` on damaged sessions, overhead), CHANGELOG (no redaction), README (ADR 005/006, `--redact-pii`) | fixed (docs commit) |

### V-01: Ctrl-D phantom command, a possible fix

Repro: `v01_claims.py` and `v03_robust.py` (`Ctrl-D: no phantom ...`), or
`t12_ctrld.py`. Unchanged since 2026-11-26.

In the DEBUG trap that bash runs for the EXIT trap on Ctrl-D, nothing tells it
apart from a typed command. `$BASH_COMMAND` is stale (the last command, or the
rcfile's last line). `BASH_TRAPSIG` is 65 (DEBUG) in both cases, and
`$LINENO`, `BASH_LINENO`, `caller` and `$_` are the same. bash expands `PS0` only
after it has read a line, so a side effect in `PS0` works as a flag. Probe
in plain bash 5.3:

```bash
PS0='${__p0[__line=1]}'      # expands to nothing, sets __line=1
PROMPT_COMMAND='__line=0'
# DEBUG trap: typed `echo ok` sees __line=1; the EXIT trap after Ctrl-D sees __line=0
```

So `__bbx_preexec` could return early when the flag is 0 and `$BASH_COMMAND`
isn't `__bbx_precmd`. This also stops phantoms from other traps that run at the
prompt. Open points: append to the user's `PS0`, not replace it; use
`${…-}` for `set -u`; fall back to today's behaviour if the user replaces `PS0`
or turns off `promptvars`. This is a hook change (ADR 002), so it was left for a
decision.

### V-06: `rm` of a session recording elsewhere

`rm --help` says bbx "cannot tell" whether a session without an end record is
still recording. Since ADR 005 the recorder holds a flock on `events.jsonl`, and
`note --session` already uses it to refuse. `rm` could check the same lock and
refuse, or ask again, unless `--force`.

### V-07 and V-08: redaction rules

- `public key` is never a secret. The high-entropy rule could skip a keyword
  right after `public`/`pub`. `signing key: <hex>` in dmesg is a certificate
  id; skipping pure hex after `signing key` is a smaller change.
- `session id <uuid>` is redacted on purpose (unit test), but `report --help`
  says "UUIDs are kept". One of the two should change.
- `password = getpass.getpass()` and similar code: `is_value` could treat a
  call (`name(...)`) like `$(...)`.
- New formats would be cheap: `hv[sbr]\.[A-Za-z0-9_-]{24,}` (Vault),
  `hf_[A-Za-z0-9]{34}` (Hugging Face), and a 5-field `~/.pgpass` line whose
  second field is a port or `*`.

## Fixed in this run

- `fbc3fe3` fix(redact): `.netrc` passwords (new `netrc-password` rule),
  WireGuard `PresharedKey`, kubeconfig `client-key-data`. Unit test
  `credential_files`, which also checks that netrc-like prose is kept; help text
  and ADR 006 table updated.
- `58272ca` fix: unwritable stderr no longer panics. A `say!` macro replaces
  `eprintln!`. Tests: `an_unwritable_stderr_is_not_a_panic` (cli) and
  `an_unwritable_stderr_does_not_stop_the_recording` (PTY). `t13_stderr_full.py`
  now expects the shell's status.
- Docs: features.md, CHANGELOG.md, README.md, testing.md.

`ccargo fmt --all -- --check`, `ccargo clippy --all-targets -- -D warnings` and
`ccargo test` (172 unit, 28 CLI, 23 end-to-end) are green.
