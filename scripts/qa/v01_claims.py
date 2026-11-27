#!/usr/bin/env python3
"""Claims check (2026-11-27): each documented behaviour, run in a real PTY.

Prints one `PASS`/`FAIL` line per claim. Run from the repo root:
    BBX=target/debug/bbx python3 scripts/qa/v01_claims.py
"""
import os, sys, json, re, subprocess
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ptydrv import Env, Sess, BBX

BINDIR = os.path.dirname(os.path.abspath(BBX))
INSIDE = {"PATH": f"{BINDIR}:/usr/local/bin:/usr/bin:/bin"}
results = []


def check(name, ok, detail=""):
    results.append((name, bool(ok)))
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + (f"   [{detail}]" if detail and not ok else ""))


def cmds(ev):
    return [(x.get("cmd"), x.get("exit_code")) for x in ev if x.get("type") == "command"]


env = Env()
work = env.work
open(os.path.join(work, "scope.png"), "wb").write(b"\x89PNG fake")
open(os.path.join(work, ".env"), "w").write("X=1\n")
os.makedirs(os.path.join(work, "folder"))
with open(os.path.join(work, "big.bin"), "wb") as f:
    f.truncate(2 * 1024 * 1024)

# --- A recorded session with commands, notes and attachments ----------------
s = Sess(env, "Claims main", extra_env=INSIDE)
s.wait_prompt()
s.run("echo hello")
s.run("false")
s.run("ls /nonexistent")
out = s.run("bbx note restarted the db, now tests pass")
check("note prints nothing on success", re.sub(rb"\x1b\[\?2004[hl]|\r", b"", out.split(b"\n", 1)[-1]).strip() == b"QAPROMPT>", out)
s.run("echo 'dmesg line' | bbx note -")
s.run("bbx note -- -v made no difference")
s.run("bbx attach ./scope.png")
s.run("bbx attach ./scope.png")
r_dir = s.run("bbx attach ./folder; echo rc=$?")
r_env = s.run("bbx attach ./.env; echo rc=$?")
r_envf = s.run("bbx attach --force ./.env; echo rc=$?")
r_big = s.run("bbx attach --max-size 1M ./big.bin; echo rc=$?")
r_dev = s.run("bbx attach /dev/null; echo rc=$?")
r_nest = s.run("bbx start nested; echo rc=$?")
r_rmself = s.run("bbx rm -y $BBX_SESSION_ID; echo rc=$?")
sid = s.run("echo ID=$BBX_SESSION_ID SOCK=$BBX_SESSION_SOCKET")
r_late_live = s.run("bbx note --session last hello; echo rc=$?")
s.send("sleep 30\n")
import time; time.sleep(0.5)
s.send("\x03")
s.wait_prompt()
s.run("echo 'é ✓ 漢字'")
s.run("cat <<EOF\nline one\nline two\nEOF")
rc = s.close()
ev = env.events()
cl = cmds(ev)
d = env.sessions()[-1]
sidline = sid.decode(errors="replace")
check("BBX_SESSION_ID and BBX_SESSION_SOCKET set inside", "ID=2" in sidline and "SOCK=/" in sidline, sidline[-120:])
check("command recorded with exit codes", ("echo hello", 0) in cl and ("false", 1) in cl and ("ls /nonexistent", 2) in cl, str(cl))
check("Ctrl-C on running command -> 130", ("sleep 30", 130) in cl, str(cl))
check("heredoc kept verbatim", any(c and "line two" in c and "EOF" in c for c, _ in cl))
check("unicode kept", any(c and "漢字" in c for c, _ in cl))
notes = [x.get("text") for x in ev if x["type"] == "note"]
check("note from args", "restarted the db, now tests pass" in notes, str(notes))
check("note from stdin", any(n and "dmesg line" in n for n in notes), str(notes))
check("note after --", "-v made no difference" in notes, str(notes))
att = os.listdir(os.path.join(d, "attachments"))
check("attach copies file, second copy gets -2", "scope.png" in att and "scope-2.png" in att, str(att))
check("attach refuses folder", b"rc=1" in r_dir or b"rc=2" in r_dir, r_dir[-200:])
check("attach refuses .env without --force", b"rc=0" not in r_env, r_env[-200:])
check("attach --force accepts .env (saved as `env`)", b"rc=0" in r_envf and "env" in att, str(att))
check("attach refuses file over --max-size", b"rc=0" not in r_big, r_big[-200:])
check("attach refuses device", b"rc=0" not in r_dev, r_dev[-200:])
check("nested start refused", b"rc=1" in r_nest and b"nested" in r_nest, r_nest[-200:])
check("rm refuses own running session", b"rc=0" not in r_rmself and os.path.isdir(d), r_rmself[-200:])
check("note --session last refuses a recording session (inside)", b"rc=0" not in r_late_live, r_late_live[-300:])
check("socket removed after exit", not os.path.exists(re.search(r"SOCK=(\S+)", sidline).group(1)))
check("session_end written", ev[-1]["type"] == "session_end")
print("   info: bbx exit code", rc, "| attach outputs:", r_dir[-90:], r_env[-90:])

# exit code passthrough
s2 = Sess(env, "exit three"); s2.wait_prompt(); s2.send("exit 3\n")
check("exit 3 -> bbx exits 3", s2.wait() == 3)
s3 = Sess(env, "ctrl d"); s3.wait_prompt(); s3.run("echo ok"); s3.send("\x04"); rc3 = s3.wait()
ctrl_d_dir = [p for p in env.sessions() if p.endswith("-ctrl-d")][0]
cd = [(x["type"], x.get("cmd")) for x in map(json.loads, open(os.path.join(ctrl_d_dir, "events.jsonl")))]
check("Ctrl-D ends session, rc 0", rc3 == 0)
check("Ctrl-D: no phantom command_start (QA-01)", sum(1 for t, c in cd if t == "command_start") == 1, str(cd))

# --- After the session -------------------------------------------------------
main_id = os.path.basename(d)
r = env.bbx("note", "--session", main_id, "root cause: loose cable")
check("note --session <id> on finished session", r.returncode == 0 and r.stdout == "")
r = env.bbx("attach", "--session", main_id, os.path.join(work, "scope.png"))
check("attach --session <id> on finished session", r.returncode == 0, r.stderr)
r = env.bbx("note", "outside")
check("note outside a session refused with hint", r.returncode != 0 and "session" in r.stderr, r.stderr)

r = env.bbx("list")
print("   list:\n" + "\n".join("     " + l for l in r.stdout.splitlines()))
row = [l for l in r.stdout.splitlines() if main_id in l]
check("list header ID STARTED DURATION CMDS TITLE", all(w in r.stdout.splitlines()[0] for w in ["ID", "STARTED", "DURATION", "CMDS", "TITLE"]))
ncmd = len(cl)  # last command is 'exit'
check("list CMDS excludes exit", row and re.search(rf"\s{ncmd - 1 if cl and cl[-1][0] == 'exit' else ncmd}\s+Claims main", row[0]), f"{row} cmds={len(cl)}")
r = env.bbx("list", "--json")
j = json.loads(r.stdout)
keys = {"id", "path", "title", "host", "started_at", "ended_at", "duration_secs", "commands"}
check("list --json stable fields", all(keys <= set(x) for x in j), str(j[0].keys()))

r = env.bbx("show", "last", "--color", "never")
check("show last works", r.returncode == 0 and "exit 3" not in r.stdout)
r = env.bbx("show", main_id, "--color", "never")
t = r.stdout
print("   show:\n" + "\n".join("     " + l for l in t.splitlines()[:30]))
check("show: ✓ ✗ N ⚡ statuses", "✓" in t and "✗ 1" in t and "✗ 2" in t and "⚡" in t, t[:300])
check("show: notes 📝 and attachments 📎", "📝" in t and "📎" in t)
check("show: late note shown", "loose cable" in t)
check("show: relative time +MM:SS", re.search(r"\+\d\d:\d\d", t))
r = env.bbx("show", main_id, "-o", "--color", "never")
check("show -o includes output", "hello" in r.stdout and "No such file" in r.stdout)
r = env.bbx("show", main_id, "--failed", "--color", "never")
check("show --failed only failures", "false" in r.stdout and "echo hello" not in r.stdout, r.stdout[:400])
r = env.bbx("show", main_id, "--cmd", "1", "--color", "never")
check("show --cmd 1 prints only that output", r.stdout.strip() == "hello", repr(r.stdout[:200]))
r = env.bbx("show", main_id, "--color", "always")
check("show --color always emits ANSI", "\x1b[" in r.stdout)
r = env.bbx("show", main_id)
check("show auto: no colour when piped", "\x1b[" not in r.stdout)
r = env.bbx("show", main_id[:15])
check("show unique prefix", r.returncode == 0, r.stderr)
r = env.bbx("show", main_id[:9])
check("show ambiguous prefix lists matches", r.returncode != 0 and main_id in r.stderr, r.stderr[:300])
r = env.bbx("show", "nope")
check("show unknown id: clear error, exit 1", r.returncode == 1, r.stderr)

r = env.bbx("report", main_id)
rep = open(os.path.join(d, "report.md")).read()
check("report writes report.md", r.returncode == 0 and rep.startswith("# "), r.stderr)
for sec in ["Summary", "Timeline", "What failed", "How to reproduce", "Open questions"]:
    check(f"report section {sec}", re.search(rf"^##+ .*{sec}", rep, re.M | re.I), "")
check("report has notes and attachments", "loose cable" in rep and "scope" in rep)
check("report: exit left out of How to reproduce", "\nexit\n" not in rep.split("How to reproduce")[-1])
r = env.bbx("report", "last")
check("report last", r.returncode == 0)
r = env.bbx("report", main_id[:15])
check("report prefix", r.returncode == 0, r.stderr)
r = env.bbx("report", "--llm", "ollama", main_id)
check("report --llm: not implemented yet", r.returncode != 0 and "not implemented" in r.stderr, r.stderr)
r = env.bbx("report", "--no-redact", main_id)
rep2 = open(os.path.join(d, "report.md")).read()
check("report --no-redact says so at the top", "not redacted" in rep2[:600].lower(), rep2[:400])

r = env.bbx("completions", "bash")
check("completions bash", r.returncode == 0 and "complete" in r.stdout)
p = subprocess.run(["bash", "-c", "source /dev/stdin; complete -p bbx"], input=r.stdout, capture_output=True, text=True)
check("bash completion script loads", p.returncode == 0, p.stderr)
for sh in ["zsh", "fish", "elvish", "powershell"]:
    check(f"completions {sh}", env.bbx("completions", sh).returncode == 0)

# rm
r = env.bbx("rm", "-y", "../../etc")
check("rm refuses path-like id", r.returncode != 0)
n = len(env.sessions())
r = env.bbx("rm", "-y", "last")
check("rm -y last deletes one", r.returncode == 0 and len(env.sessions()) == n - 1, r.stderr)
r = env.bbx("rm", "last", stdin=subprocess.DEVNULL)
check("rm without -y and without TTY refuses", r.returncode != 0 and len(env.sessions()) == n - 1, r.stderr)
# rm on a TTY asks
s4 = Sess(env, "", bbx_args=["rm", "last"])
q = s4.expect(re.compile(rb"\?.*"), timeout=5)
s4.send("n\n"); rc4 = s4.wait()
check("rm on TTY asks, 'n' keeps it", len(env.sessions()) == n - 1, q)
print("   rm prompt:", q[-120:], "rc", rc4)

# --track-files
s5 = Sess(env, "track", args=["--track-files"]); s5.wait_prompt()
s5.run("echo one > f.txt"); s5.run("echo two >> f.txt"); s5.run("sed -i s/one/uno/ f.txt"); s5.run("rm f.txt"); s5.close()
ev5 = env.events(); d5 = env.sessions()[-1]
fl = [x.get("files") for x in ev5 if x["type"] == "command"]
check("--track-files: created/modified/deleted", "created" in str(fl) and "modified" in str(fl) and "deleted" in str(fl), str(fl)[:400])
diffs = sorted(os.listdir(os.path.join(d5, "diffs"))) if os.path.isdir(os.path.join(d5, "diffs")) else []
check("--track-files: diffs saved", len(diffs) >= 3, str(diffs))
env.bbx("report", "last")
rep5 = open(os.path.join(d5, "report.md")).read()
check("report: Files changed section with tracking", re.search(r"^## .*Files changed", rep5, re.M))
meta = json.load(open(os.path.join(d5, "meta.json")))
check("meta.json track_files true", meta.get("track_files") is True)
check("meta.json host/user/shell/start/end", all(k in meta for k in ["host", "user", "shell"]), str(meta.keys()))

# -h / --help / help <cmd>
h, hl = env.bbx("-h").stdout, env.bbx("--help").stdout
check("-h is a summary, --help adds quick start and environment", "Quick start" not in h and "Quick start" in hl and "BBX_DATA_DIR" in hl)
check("bbx help report == bbx report --help", env.bbx("help", "report").stdout == env.bbx("report", "--help").stdout)

# note over 64 KiB from stdin; --session on a session recording elsewhere
s6 = Sess(env, "live elsewhere", extra_env=INSIDE); s6.wait_prompt()
live = [os.path.basename(p) for p in env.sessions() if p.endswith("-live-elsewhere")][0]
r = env.bbx("note", "--session", live, "from outside")
check("note --session refuses a session recording in another terminal", r.returncode != 0, r.stderr)
r = env.bbx("attach", "--session", live, os.path.join(work, "scope.png"))
check("attach --session refuses a session recording in another terminal", r.returncode != 0, r.stderr)
big = s6.run("head -c 70000 /dev/zero | tr '\\0' x | bbx note -; echo rc=$?")
check("note - over 64 KiB is refused with a message", b"rc=0" not in big, big[-200:])
s6.close()
print("   64 KiB note:", re.sub(rb"\x1b\[\?2004[hl]|\r", b"", big)[-160:])

# damaged session: garbage line in the middle (QA-07)
import shutil
src = [p for p in env.sessions() if p.endswith("-track")][0]
bad = os.path.join(env.data, "sessions", "20990101-000000-damaged")
shutil.copytree(src, bad)
lines = open(os.path.join(bad, "events.jsonl")).read().splitlines(True)
lines[2] = "garbage\n"
open(os.path.join(bad, "events.jsonl"), "w").writelines(lines)
r = env.bbx("show", "20990101", "--color", "never")
check("show works on a damaged session", r.returncode == 0, r.stderr.strip()[:200])
r = env.bbx("report", "20990101")
check("report works on a damaged session (QA-07)", r.returncode == 0, r.stderr.strip()[:200])
check("list marks the damaged session with ?", any("damaged" in l and "?" in l for l in env.bbx("list").stdout.splitlines()))

fails = [n for n, ok in results if not ok]
print(f"\n{len(results) - len(fails)}/{len(results)} passed")
for f in fails:
    print("  failed:", f)
env.cleanup()
